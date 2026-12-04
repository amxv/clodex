//! Records each tool call to history and streams it to Liveboard viewers.
//!
//! Every tool call gets a string id (the Liveboard presentation id) and a
//! numeric `seq` (the invocation id). Command output is kept as numbered
//! chunks: live chunks and stored pages share one numbering, so a viewer can
//! merge them without duplicates. Agents are chat conversations (claude.ai or
//! Gemini).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;

use crate::client::ChatApp;
use crate::duration::now_ms;
use crate::events::{EventKind, Invocation, LiveEvent, OutputChunk, Status};
use crate::history::{History, MAX_STORED_OUTPUT_BYTES};
use crate::redact::Redactor;

/// Largest output chunk forwarded to viewers in one event.
const MAX_LIVE_CHUNK: usize = 64 * 1024;

/// A workdir an agent ran commands in during this runtime.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentWorkdir {
    pub normalized_workdir: String,
    pub ordinal: u32,
    pub first_seen_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub first_invocation_id: i64,
    pub last_invocation_id: i64,
    pub retained_invocation_count: u64,
}

/// An agent (a claude.ai or Gemini conversation) seen during this runtime.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentSummary {
    pub id: String,
    /// The chat app the conversation is in.
    pub app: ChatApp,
    pub first_seen_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub seen_in_current_runtime: bool,
    pub active_process_count: usize,
    pub workdirs: Vec<AgentWorkdir>,
}

#[derive(Default)]
struct Agents {
    by_id: BTreeMap<String, AgentSummary>,
    /// The chat app of each conversation, as the tools learn it from each call.
    apps: HashMap<String, ChatApp>,
}

impl Agents {
    fn app(&self, agent: &str) -> ChatApp {
        self.apps.get(agent).copied().unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct Recorder {
    pub runtime_id: String,
    history: Option<History>,
    bus: broadcast::Sender<LiveEvent>,
    pub redactor: Redactor,
    next_seq: Arc<AtomicI64>,
    event_seq: Arc<AtomicU64>,
    live: Arc<Mutex<HashMap<i64, InvocationHandle>>>,
    agents: Arc<Mutex<Agents>>,
}

impl Recorder {
    pub fn new(runtime_id: String, history: Option<History>, redactor: Redactor) -> Self {
        let (bus, _) = broadcast::channel(4096);
        let start = history.as_ref().and_then(|h| h.max_seq().ok()).unwrap_or(0);
        Self {
            runtime_id,
            history,
            bus,
            redactor,
            next_seq: Arc::new(AtomicI64::new(start + 1)),
            event_seq: Arc::new(AtomicU64::new(1)),
            live: Arc::new(Mutex::new(HashMap::new())),
            agents: Arc::new(Mutex::new(Agents::default())),
        }
    }

    pub fn history(&self) -> Option<&History> {
        self.history.as_ref()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.bus.subscribe()
    }

    /// Publish an event with the next runtime-global sequence number.
    pub fn publish(&self, agent: Option<&str>, kind: EventKind) {
        let event = LiveEvent {
            sequence: self.event_seq.fetch_add(1, Ordering::SeqCst),
            emitted_at_ms: now_ms(),
            agent: agent.map(str::to_owned),
            kind,
        };
        let _ = self.bus.send(event);
    }

    /// Agents seen in this runtime, most recently active first.
    pub fn agents(&self) -> Vec<AgentSummary> {
        let mut list: Vec<_> = self
            .agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_id
            .values()
            .cloned()
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.last_seen_at_ms));
        list
    }

    pub fn agent(&self, id: &str) -> Option<AgentSummary> {
        self.agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_id
            .get(id)
            .cloned()
    }

    pub fn active_process_count(&self) -> usize {
        self.agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_id
            .values()
            .map(|a| a.active_process_count)
            .sum()
    }

    /// Record which chat app a conversation is in, before its call is recorded.
    pub fn note_app(&self, agent: &str, app: ChatApp) {
        let mut agents = self.agents.lock().unwrap_or_else(|p| p.into_inner());
        if agents.apps.get(agent) != Some(&app) {
            agents.apps.insert(agent.to_owned(), app);
        }
        if let Some(summary) = agents.by_id.get_mut(agent) {
            summary.app = app;
        }
    }

    fn app_of(&self, agent: &str) -> ChatApp {
        self.agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .app(agent)
    }

    /// Note that an agent is active (e.g. it set its alias) without a tool call.
    pub fn touch_agent(&self, agent: &str) {
        let now = now_ms();
        let first = {
            let mut agents = self.agents.lock().unwrap_or_else(|p| p.into_inner());
            match agents.by_id.get_mut(agent) {
                Some(a) => {
                    a.last_seen_at_ms = now;
                    false
                }
                None => {
                    let app = agents.app(agent);
                    agents
                        .by_id
                        .insert(agent.to_owned(), new_agent(agent, app, now));
                    true
                }
            }
        };
        if first {
            self.publish(Some(agent), EventKind::AgentFirstSeen);
        }
    }

    fn note_agent(&self, agent: &str, seq: i64, at: i64, cwd: Option<&str>, process: bool) {
        let mut events = Vec::new();
        let active = {
            let mut agents = self.agents.lock().unwrap_or_else(|p| p.into_inner());
            let app = agents.app(agent);
            let entry = agents.by_id.entry(agent.to_owned()).or_insert_with(|| {
                events.push(EventKind::AgentFirstSeen);
                new_agent(agent, app, at)
            });
            entry.last_seen_at_ms = entry.last_seen_at_ms.max(at);
            if let Some(cwd) = cwd {
                match entry
                    .workdirs
                    .iter_mut()
                    .find(|w| w.normalized_workdir == cwd)
                {
                    Some(w) => {
                        w.last_seen_at_ms = at;
                        w.last_invocation_id = seq;
                        w.retained_invocation_count += 1;
                    }
                    None => {
                        let ordinal = entry.workdirs.len() as u32 + 1;
                        entry.workdirs.push(AgentWorkdir {
                            normalized_workdir: cwd.to_owned(),
                            ordinal,
                            first_seen_at_ms: at,
                            last_seen_at_ms: at,
                            first_invocation_id: seq,
                            last_invocation_id: seq,
                            retained_invocation_count: 1,
                        });
                        events.push(EventKind::AgentWorkdirAdded {
                            workdir: cwd.to_owned(),
                        });
                    }
                }
            }
            if process {
                entry.active_process_count += 1;
            }
            entry.active_process_count
        };
        for event in events {
            self.publish(Some(agent), event);
        }
        if process {
            self.publish(Some(agent), EventKind::ProcessStarted { active });
        }
    }

    fn process_ended(&self, agent: &str) {
        let active = {
            let mut agents = self.agents.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = agents.by_id.get_mut(agent) else {
                return;
            };
            entry.active_process_count = entry.active_process_count.saturating_sub(1);
            entry.active_process_count
        };
        self.publish(Some(agent), EventKind::ProcessEnded { active });
    }

    /// A running (or background) invocation, for live output reads.
    pub fn live(&self, seq: i64) -> Option<InvocationHandle> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&seq)
            .cloned()
    }

    pub fn live_by_id(&self, id: &str) -> Option<InvocationHandle> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|h| h.lock().invocation.id == id)
            .cloned()
    }

    pub fn begin(
        &self,
        conversation: &str,
        tool: &str,
        summary: &str,
        description: Option<&str>,
        input: &serde_json::Value,
        cwd: Option<&Path>,
    ) -> InvocationHandle {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let started_at = now_ms();
        let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
        let process = tool == "Bash";
        let invocation = Invocation {
            id: format!("inv-{}", new_id(10)),
            seq,
            runtime_id: self.runtime_id.clone(),
            conversation: conversation.to_owned(),
            app: self.app_of(conversation),
            tool: tool.to_owned(),
            summary: self.redactor.redact(summary),
            description: description.map(|d| self.redactor.redact(d)),
            input: self.redactor.redact_json(input),
            status: Status::Running,
            started_at,
            finished_at: None,
            exit_code: None,
            task_id: None,
            cwd: cwd.clone(),
            result: None,
            diff: None,
            output_chars: 0,
            output_incomplete: false,
            extra: serde_json::Value::Null,
        };
        let handle = InvocationHandle {
            inner: Arc::new(HandleInner {
                recorder: self.clone(),
                state: Mutex::new(HandleState {
                    invocation,
                    chunks: Vec::new(),
                    stored_bytes: 0,
                    next_chunk: 1,
                    utf8_carry: Vec::new(),
                    process_open: process,
                    persisted_chunks: false,
                }),
            }),
        };
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(seq, handle.clone());
        self.note_agent(conversation, seq, started_at, cwd.as_deref(), process);
        let snapshot = handle.snapshot();
        handle.persist();
        self.publish(
            Some(conversation),
            EventKind::InvocationStarted(Box::new(snapshot.clone())),
        );
        self.publish(
            Some(conversation),
            EventKind::PresentationUpdated(Box::new(snapshot)),
        );
        handle
    }
}

fn new_agent(id: &str, app: ChatApp, at: i64) -> AgentSummary {
    AgentSummary {
        id: id.to_owned(),
        app,
        first_seen_at_ms: at,
        last_seen_at_ms: at,
        seen_in_current_runtime: true,
        active_process_count: 0,
        workdirs: Vec::new(),
    }
}

struct HandleState {
    invocation: Invocation,
    chunks: Vec<OutputChunk>,
    stored_bytes: usize,
    next_chunk: u64,
    utf8_carry: Vec<u8>,
    process_open: bool,
    persisted_chunks: bool,
}

struct HandleInner {
    recorder: Recorder,
    state: Mutex<HandleState>,
}

/// A live tool call. Cloneable so background readers can keep appending.
#[derive(Clone)]
pub struct InvocationHandle {
    inner: Arc<HandleInner>,
}

impl InvocationHandle {
    fn lock(&self) -> std::sync::MutexGuard<'_, HandleState> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn id(&self) -> String {
        self.lock().invocation.id.clone()
    }

    pub fn seq(&self) -> i64 {
        self.lock().invocation.seq
    }

    pub fn snapshot(&self) -> Invocation {
        self.lock().invocation.clone()
    }

    /// Output chunks kept in memory, from `cursor` on (live reads).
    pub fn chunks_from(&self, cursor: u64, limit: usize) -> Vec<OutputChunk> {
        self.lock()
            .chunks
            .iter()
            .filter(|c| c.sequence >= cursor)
            .take(limit)
            .cloned()
            .collect()
    }

    /// (chunk count, bytes, first, last, incomplete) of the in-memory output.
    pub fn chunk_stats(&self) -> (u64, u64, Option<u64>, Option<u64>, bool) {
        let state = self.lock();
        (
            state.chunks.len() as u64,
            state.stored_bytes as u64,
            state.chunks.first().map(|c| c.sequence),
            state.chunks.last().map(|c| c.sequence),
            state.invocation.output_incomplete,
        )
    }

    fn persist(&self) {
        let invocation = self.snapshot();
        if let Some(history) = &self.inner.recorder.history
            && let Err(error) = history.save(&invocation)
        {
            tracing::warn!(%error, id = %invocation.id, "history write failed");
        }
    }

    /// Update fields without finishing (e.g. cwd, task id) and publish.
    pub fn update(&self, f: impl FnOnce(&mut Invocation)) {
        let snapshot = {
            let mut state = self.lock();
            f(&mut state.invocation);
            state.invocation.clone()
        };
        self.persist();
        let agent = snapshot.conversation.clone();
        self.inner.recorder.publish(
            Some(&agent),
            EventKind::PresentationUpdated(Box::new(snapshot)),
        );
    }

    /// Append raw command output (may split UTF-8 sequences across calls).
    pub fn output_bytes(&self, bytes: &[u8]) {
        let text = {
            let mut state = self.lock();
            let mut buf = std::mem::take(&mut state.utf8_carry);
            buf.extend_from_slice(bytes);
            let valid_up_to = match std::str::from_utf8(&buf) {
                Ok(_) => buf.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => buf.len(),
            };
            state.utf8_carry = buf.split_off(valid_up_to);
            String::from_utf8_lossy(&buf).into_owned()
        };
        self.output_text(&text);
    }

    pub fn output_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let text = self.inner.recorder.redactor.redact(text);
        let now = now_ms();
        let mut published = Vec::new();
        let (agent, seq, id) = {
            let mut state = self.lock();
            for part in split_chunks(&text, MAX_LIVE_CHUNK) {
                let chunk = OutputChunk {
                    sequence: state.next_chunk,
                    observed_at_ms: now,
                    text: part.to_owned(),
                };
                state.next_chunk += 1;
                state.invocation.output_chars += part.chars().count() as u64;
                if state.stored_bytes + part.len() <= MAX_STORED_OUTPUT_BYTES {
                    state.stored_bytes += part.len();
                    state.chunks.push(chunk.clone());
                } else {
                    state.invocation.output_incomplete = true;
                }
                published.push(chunk);
            }
            (
                state.invocation.conversation.clone(),
                state.invocation.seq,
                state.invocation.id.clone(),
            )
        };
        self.inner.recorder.publish(
            Some(&agent),
            EventKind::Output {
                invocation: seq,
                presentation: id,
                chunks: published,
            },
        );
    }

    /// Record the call's state. A live status (`Background`) keeps it open;
    /// any other status finishes it and writes its output to history.
    pub fn finish(&self, status: Status, result: Option<String>, f: impl FnOnce(&mut Invocation)) {
        let carry = {
            let mut state = self.lock();
            std::mem::take(&mut state.utf8_carry)
        };
        if !carry.is_empty() && !status.is_live() {
            self.output_text(&String::from_utf8_lossy(&carry));
        }
        let (snapshot, chunks, close_process) = {
            let mut state = self.lock();
            let redactor = &self.inner.recorder.redactor;
            let inv = &mut state.invocation;
            inv.status = status;
            if !status.is_live() {
                inv.finished_at = Some(now_ms());
            }
            inv.result = result.map(|r| redactor.redact(&truncate_chars(&r, 4000)));
            f(inv);
            if let Some(diff) = inv.diff.take() {
                inv.diff = Some(redactor.redact(&diff));
            }
            let snapshot = inv.clone();
            let final_state = !status.is_live();
            let chunks = (final_state && !state.persisted_chunks).then(|| {
                state.persisted_chunks = true;
                state.chunks.clone()
            });
            let close_process = final_state && std::mem::take(&mut state.process_open);
            (snapshot, chunks, close_process)
        };
        let recorder = &self.inner.recorder;
        if let Some(history) = &recorder.history {
            if let Err(error) = history.save(&snapshot) {
                tracing::warn!(%error, id = %snapshot.id, "history write failed");
            }
            if let Some(chunks) = chunks.as_ref().filter(|c| !c.is_empty())
                && let Err(error) = history.save_chunks(snapshot.seq, chunks)
            {
                tracing::warn!(%error, id = %snapshot.id, "history output write failed");
            }
        }
        let agent = snapshot.conversation.clone();
        recorder.publish(
            Some(&agent),
            EventKind::PresentationUpdated(Box::new(snapshot.clone())),
        );
        if !status.is_live() {
            recorder
                .live
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&snapshot.seq);
            if snapshot.tool == "Bash" {
                recorder.publish(
                    Some(&agent),
                    EventKind::OutputComplete {
                        invocation: snapshot.seq,
                        presentation: snapshot.id.clone(),
                    },
                );
            }
            recorder.publish(
                Some(&agent),
                EventKind::InvocationCompleted(Box::new(snapshot)),
            );
        }
        if close_process {
            recorder.process_ended(&agent);
        }
    }
}

fn split_chunks(text: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > max {
        let mut cut = max;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        out.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((idx, _)) => format!("{}…", &text[..idx]),
        None => text.to_owned(),
    }
}

/// Random lowercase alphanumeric id.
pub fn new_id(len: usize) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut rng = rand::rng();
    (0..len)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Random URL-safe secret with 256 bits of entropy.
pub fn new_secret() -> String {
    use base64::Engine;
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> (Recorder, History) {
        let history = History::in_memory().unwrap();
        let redactor = Redactor::new();
        redactor.add_secret("super-secret-token-1234");
        (
            Recorder::new("rt1".into(), Some(history.clone()), redactor),
            history,
        )
    }

    #[tokio::test]
    async fn streams_redacted_numbered_output_and_persists_it() {
        let (rec, history) = recorder();
        let mut rx = rec.subscribe();
        let h = rec.begin(
            "abcd",
            "Bash",
            "echo hi",
            None,
            &serde_json::json!({"command": "echo super-secret-token-1234"}),
            Some(Path::new("/work")),
        );
        h.output_bytes("caf\u{e9} super-secret-token-1234\n".as_bytes());
        h.output_bytes(b"second\n");
        h.finish(Status::Ok, Some("done".into()), |inv| {
            inv.exit_code = Some(0)
        });
        let inv = history.get(&h.id()).unwrap().unwrap();
        assert_eq!(inv.status, Status::Ok);
        assert!(!inv.input.to_string().contains("super-secret"));
        assert_eq!(
            history.output_text(inv.seq).unwrap(),
            "caf\u{e9} [redacted]\nsecond\n"
        );
        let page = history.output_page(inv.seq, 2, 10).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].sequence, 2);
        let mut kinds = Vec::new();
        let mut sequences = Vec::new();
        while let Ok(event) = rx.try_recv() {
            sequences.push(event.sequence);
            kinds.push(event.event_type());
            if let EventKind::Output { chunks, .. } = &event.kind {
                assert!(chunks.iter().all(|c| !c.text.contains("super-secret")));
            }
        }
        assert_eq!(
            kinds,
            [
                "agent_first_seen",
                "agent_workdir_added",
                "process_started",
                "invocation_started",
                "presentation_updated",
                "output",
                "output",
                "presentation_updated",
                "output_complete",
                "invocation_completed",
                "process_ended",
            ]
        );
        assert!(sequences.windows(2).all(|w| w[1] == w[0] + 1));
        let agents = rec.agents();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].active_process_count, 0);
        assert_eq!(agents[0].workdirs[0].normalized_workdir, "/work");
    }

    #[test]
    fn utf8_split_across_chunks_is_preserved_and_seq_continues() {
        let (rec, history) = recorder();
        let h = rec.begin("abcd", "Bash", "x", None, &serde_json::json!({}), None);
        let bytes = "é".as_bytes();
        h.output_bytes(&bytes[..1]);
        h.output_bytes(&bytes[1..]);
        h.finish(Status::Ok, None, |_| {});
        assert_eq!(history.output_text(h.seq()).unwrap(), "é");
        let rec2 = Recorder::new("rt2".into(), Some(history.clone()), Redactor::new());
        let h2 = rec2.begin("abcd", "Read", "/x", None, &serde_json::json!({}), None);
        assert_eq!(h2.seq(), h.seq() + 1, "ids keep increasing across runtimes");
    }
}
