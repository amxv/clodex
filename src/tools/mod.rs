//! The tool engine: Claude Code style Bash, Read, Edit and TaskStop, plus
//! ReceiveFile, with per-conversation state.
//!
//! claude.ai's MCP traffic is stateless (no MCP session), but every tool call
//! carries `_meta["com.anthropic/session"]`, a value that stays the same for
//! all calls of one conversation. clodex keys each conversation's working
//! directory, read-before-edit tracking and background-task notices on it.
//! claude.ai calls without it share one `anon` conversation. Gemini sends no
//! conversation key, so all Gemini chats share one `gemo` conversation.

pub mod bash;
pub mod files;
pub mod receive;
pub mod service;
pub mod tasks;
pub mod text;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::activity::{Activity, ActivitySnapshot};
use crate::recorder::Recorder;
use crate::shell::Shell;
use tasks::TaskRegistry;

/// `_meta` key claude.ai sets to the same value for every call in one conversation.
pub const SESSION_META_KEY: &str = "com.anthropic/session";
/// Agent id for claude.ai calls without a session key. Uses `o`, which
/// hash-derived ids never contain, so it cannot collide with a real conversation.
pub const SHARED_CONVERSATION: &str = "anon";
/// Agent id shared by every Gemini chat (Gemini sends no conversation key).
/// Also contains `o`, so it cannot collide with a hash-derived id.
pub const GEMINI_CONVERSATION: &str = "gemo";

/// Hash of the full file content as last seen by Read or Edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadStamp {
    pub hash: [u8; 32],
    /// The read showed only part of the file (a `PARTIAL view`); it does not
    /// satisfy read-before-edit.
    pub partial: bool,
}

#[derive(Debug)]
struct Conversation {
    cwd: PathBuf,
    reads: HashMap<PathBuf, ReadStamp>,
    notices: Vec<String>,
}

/// See [`Engine::on_first_call`].
pub type FirstCallHook = Box<dyn Fn(&str) + Send + Sync>;

pub struct Engine {
    pub recorder: Recorder,
    /// Liveboard preferences (aliases); SetAgentAlias writes here.
    pub prefs: crate::prefs::PreferencesStore,
    pub start_dir: PathBuf,
    pub shell: Result<Shell, String>,
    pub tasks_dir: PathBuf,
    pub tasks: TaskRegistry,
    /// ReceiveFile links waiting for their file.
    pub uploads: receive::Uploads,
    /// Tool calls and commands in progress, for automatic updates.
    pub activity: Arc<Activity>,
    /// CLAUDE.md and skills for each conversation (`None`: send none).
    pub context: Option<crate::context::ContextProvider>,
    /// Called once on each conversation's first tool call ever (the runtime
    /// copies its focused Liveboard link). Needs `context` for the bookkeeping.
    pub on_first_call: std::sync::OnceLock<FirstCallHook>,
    conversations: Mutex<HashMap<String, Conversation>>,
}

impl Engine {
    pub fn new(
        recorder: Recorder,
        start_dir: PathBuf,
        shell: Result<Shell, String>,
        tasks_dir: PathBuf,
        prefs: crate::prefs::PreferencesStore,
        context: Option<crate::context::ContextProvider>,
    ) -> Arc<Self> {
        let activity = Arc::new(Activity::default());
        Arc::new(Self {
            recorder,
            prefs,
            start_dir,
            shell,
            tasks_dir,
            tasks: TaskRegistry::new(activity.clone()),
            uploads: receive::Uploads::default(),
            activity,
            context,
            on_first_call: std::sync::OnceLock::new(),
            conversations: Mutex::new(HashMap::new()),
        })
    }

    fn with_conversation<T>(&self, key: &str, f: impl FnOnce(&mut Conversation) -> T) -> T {
        let mut map = self.conversations.lock().unwrap_or_else(|p| p.into_inner());
        let conv = map.entry(key.to_owned()).or_insert_with(|| Conversation {
            cwd: self.start_dir.clone(),
            reads: HashMap::new(),
            notices: Vec::new(),
        });
        f(conv)
    }

    pub fn cwd(&self, conversation: &str) -> PathBuf {
        let cwd = self.with_conversation(conversation, |c| c.cwd.clone());
        if cwd.is_dir() {
            cwd
        } else {
            self.start_dir.clone()
        }
    }

    pub fn set_cwd(&self, conversation: &str, cwd: PathBuf) {
        self.with_conversation(conversation, |c| c.cwd = cwd);
    }

    pub fn read_stamp(&self, conversation: &str, path: &Path) -> Option<ReadStamp> {
        self.with_conversation(conversation, |c| c.reads.get(path).cloned())
    }

    pub fn record_read(&self, conversation: &str, path: &Path, stamp: ReadStamp) {
        self.with_conversation(conversation, |c| {
            c.reads.insert(path.to_path_buf(), stamp);
        });
    }

    pub fn push_notice(&self, conversation: &str, notice: String) {
        self.with_conversation(conversation, |c| c.notices.push(notice));
    }

    pub fn take_notices(&self, conversation: &str) -> Vec<String> {
        self.with_conversation(conversation, |c| std::mem::take(&mut c.notices))
    }

    /// Resolve a tool path: `~` expands to home, relative paths are taken
    /// from the conversation's working directory.
    pub fn resolve_path(&self, conversation: &str, raw: &str) -> PathBuf {
        let raw = raw.trim();
        let expanded = if raw == "~" {
            crate::paths::home_dir().unwrap_or_else(|| PathBuf::from(raw))
        } else if let Some(rest) = raw.strip_prefix("~/") {
            crate::paths::home_dir()
                .map(|h| h.join(rest))
                .unwrap_or_else(|| PathBuf::from(raw))
        } else {
            PathBuf::from(raw)
        };
        if expanded.is_absolute() {
            expanded
        } else {
            self.cwd(conversation).join(expanded)
        }
    }

    pub fn activity_snapshot(&self) -> ActivitySnapshot {
        self.activity.snapshot(self.tasks.running_count())
    }

    /// Stop every running command and drop waiting uploads (used when clodex
    /// stops).
    pub async fn shutdown(&self) {
        self.uploads.close();
        self.tasks.kill_all().await;
    }
}

/// Conversation label for a tool call: 4 characters derived from claude.ai's
/// session key, so the raw key is never stored or shown.
pub fn conversation_label(
    meta: &serde_json::Map<String, serde_json::Value>,
    app: crate::client::ChatApp,
) -> String {
    if app == crate::client::ChatApp::Gemini {
        return GEMINI_CONVERSATION.to_owned();
    }
    match meta.get(SESSION_META_KEY).and_then(|v| v.as_str()) {
        Some(session) if !session.is_empty() => label_for(session),
        _ => SHARED_CONVERSATION.to_owned(),
    }
}

pub fn label_for(session: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let digest = Sha256::digest(session.as_bytes());
    digest
        .iter()
        .take(4)
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

pub fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::client::ChatApp;

    #[test]
    fn labels_are_stable_and_distinct() {
        let a = json!({"com.anthropic/session": "v1.aaa"});
        let b = json!({"com.anthropic/session": "v1.bbb"});
        let la = conversation_label(a.as_object().unwrap(), ChatApp::Claude);
        assert_eq!(la.len(), 4);
        assert_eq!(
            la,
            conversation_label(a.as_object().unwrap(), ChatApp::Claude)
        );
        assert_ne!(
            la,
            conversation_label(b.as_object().unwrap(), ChatApp::Claude)
        );
        assert_eq!(
            conversation_label(json!({}).as_object().unwrap(), ChatApp::Claude),
            SHARED_CONVERSATION
        );
    }

    #[test]
    fn gemini_chats_share_one_conversation_apart_from_claude() {
        let a = json!({"com.anthropic/session": "v1.aaa"});
        for meta in [a, json!({})] {
            assert_eq!(
                conversation_label(meta.as_object().unwrap(), ChatApp::Gemini),
                GEMINI_CONVERSATION
            );
        }
        assert_ne!(GEMINI_CONVERSATION, SHARED_CONVERSATION);
        // Hash-derived ids never contain `o`, so the shared ids cannot collide.
        assert!(!label_for("anything").contains('o'));
    }
}
