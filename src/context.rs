//! Context from this computer for Claude, the way Claude Code loads it:
//!
//! - Once per conversation (its first tool call): the user's global
//!   `CLAUDE.md` and the names and descriptions of their skills, both from
//!   `$CLAUDE_CONFIG_DIR` (default `~/.claude`).
//! - Once per conversation and working directory (after a successful call
//!   there): a line saying the folder has a `CLAUDE.md`, and the project's
//!   own skills in `<folder>/.claude/skills`.
//!
//! The text rides along with the tool result. Which conversation got what is
//! remembered in the history database, so a restart (or an automatic update)
//! does not send it again.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::duration::now_ms;
use crate::history::History;

const MAX_SKILL_DEPTH: usize = 6;
const MAX_SKILL_DIRS: usize = 2000;
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;
const MAX_NAME_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 1024;
/// A global CLAUDE.md larger than this is cut (claude.ai results are limited).
const MAX_CLAUDE_MD_CHARS: usize = 40_000;
const SKILL_USE: &str = "To use a skill, Read its SKILL.md with the Read tool and follow it.";

/// `$CLAUDE_CONFIG_DIR`, or `~/.claude`.
pub fn claude_config_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::paths::home_dir().map(|h| h.join(".claude")))
}

pub struct ContextProvider {
    config_dir: Option<PathBuf>,
    history: Option<History>,
    /// Claims when there is no history database (tests).
    memory: Mutex<HashMap<String, HashSet<String>>>,
}

impl ContextProvider {
    pub fn new(config_dir: Option<PathBuf>, history: Option<History>) -> Self {
        Self {
            config_dir,
            history,
            memory: Mutex::default(),
        }
    }

    /// True the first time `conversation` claims `scope`.
    fn claim(&self, conversation: &str, scope: &str) -> bool {
        if let Some(history) = &self.history {
            return history
                .claim_context(conversation, scope, now_ms())
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not record a context claim");
                    false
                });
        }
        self.memory
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(conversation.to_owned())
            .or_default()
            .insert(scope.to_owned())
    }

    /// Whether this is the conversation's first tool call ever.
    pub fn first_call(&self, conversation: &str) -> bool {
        self.claim(conversation, "seen")
    }

    /// The global context, the first time this conversation asks.
    pub fn global(&self, conversation: &str) -> Option<String> {
        let text = self.global_text()?;
        self.claim(conversation, "global").then_some(text)
    }

    fn global_text(&self) -> Option<String> {
        let dir = self.config_dir.as_deref()?;
        let mut sections = Vec::new();
        let claude_md = dir.join("CLAUDE.md");
        if let Ok(text) = std::fs::read_to_string(&claude_md)
            && !text.trim().is_empty()
        {
            let mut text = text.trim_end().to_owned();
            if text.chars().count() > MAX_CLAUDE_MD_CHARS {
                text = text.chars().take(MAX_CLAUDE_MD_CHARS).collect();
                text.push_str(&format!(
                    "\n[cut at {MAX_CLAUDE_MD_CHARS} characters; Read {} for the rest]",
                    claude_md.display()
                ));
            }
            sections.push(format!(
                "The user's global instructions ({}), which apply to everything you do on this computer:\n{text}",
                claude_md.display()
            ));
        }
        let skills = scan_skills(&dir.join("skills"));
        if let Some(list) = render_skills("The user's skills on this computer:", &skills) {
            sections.push(list);
        }
        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }

    /// What `workdir` holds, the first time this conversation works there.
    pub fn project(&self, conversation: &str, workdir: &Path) -> Option<String> {
        let mut sections = Vec::new();
        let key = workdir.to_string_lossy();
        let files: Vec<&str> = ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"]
            .into_iter()
            .filter(|name| workdir.join(name).is_file())
            .collect();
        if !files.is_empty() && self.claim(conversation, &format!("project-md:{key}")) {
            let listed = files
                .iter()
                .map(|f| format!("`{f}`"))
                .collect::<Vec<_>>()
                .join(", ");
            sections.push(format!(
                "{} contains {listed} with project instructions; Read it before working there.",
                workdir.display()
            ));
        }
        let skills = scan_skills(&workdir.join(".claude").join("skills"));
        if !skills.is_empty()
            && self.claim(conversation, &format!("project-skills:{key}"))
            && let Some(list) = render_skills(
                &format!("Project skills in {}:", workdir.display()),
                &skills,
            )
        {
            sections.push(list);
        }
        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

fn render_skills(heading: &str, skills: &[Skill]) -> Option<String> {
    if skills.is_empty() {
        return None;
    }
    let mut out = format!("{heading}\n");
    for skill in skills {
        out.push_str(&format!(
            "- {}: {} ({})\n",
            skill.name,
            skill.description,
            skill.path.display()
        ));
    }
    out.push_str(SKILL_USE);
    Some(out)
}

/// Every `SKILL.md` with a name and description under `root`.
pub fn scan_skills(root: &Path) -> Vec<Skill> {
    let mut skills = Vec::new();
    let mut seen = HashSet::new();
    let mut scanned = 0;
    scan(root, 0, &mut scanned, &mut seen, &mut skills);
    skills.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    skills
}

fn scan(
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    seen: &mut HashSet<PathBuf>,
    skills: &mut Vec<Skill>,
) {
    if depth > MAX_SKILL_DEPTH || *scanned >= MAX_SKILL_DIRS || !dir.is_dir() {
        return;
    }
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !seen.insert(canonical) {
        return;
    }
    *scanned += 1;
    let skill_md = dir.join("SKILL.md");
    if skill_md.is_file()
        && let Some((name, description)) = parse_frontmatter(&skill_md)
    {
        skills.push(Skill {
            name,
            description,
            path: skill_md,
        });
    }
    let Ok(children) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = children.flatten().collect();
    children.sort_by_key(|c| c.file_name());
    for child in children {
        if child.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = child.path();
        if path.is_dir() {
            scan(&path, depth + 1, scanned, seen, skills);
        }
    }
}

/// `name` and `description` from a SKILL.md's YAML front matter.
pub fn parse_frontmatter(path: &Path) -> Option<(String, String)> {
    let mut reader = BufReader::new(std::fs::File::open(path).ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if line.trim() != "---" {
        return None;
    }
    let mut front = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim() == "---" {
            break;
        }
        if front.len() + line.len() > MAX_FRONTMATTER_BYTES {
            return None;
        }
        front.push_str(&line);
    }
    let lines: Vec<&str> = front.lines().collect();
    let name = scalar(&lines, "name").unwrap_or_else(|| {
        path.parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let description = scalar(&lines, "description")?;
    let name = one_line(&name);
    let description = one_line(&description);
    if name.is_empty()
        || description.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || description.chars().count() > MAX_DESCRIPTION_CHARS
    {
        return None;
    }
    Some((name, description))
}

/// A top-level YAML scalar, including `|` and `>` block scalars.
fn scalar(lines: &[&str], key: &str) -> Option<String> {
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((candidate, raw)) = line.split_once(':') else {
            continue;
        };
        if candidate.trim() != key {
            continue;
        }
        let raw = raw.trim();
        if raw.starts_with('|') || raw.starts_with('>') {
            let folded = raw.starts_with('>');
            let block: Vec<String> = lines[index + 1..]
                .iter()
                .take_while(|l| l.is_empty() || l.starts_with(char::is_whitespace))
                .map(|l| l.trim().to_owned())
                .collect();
            return Some(block.join(if folded { " " } else { "\n" }));
        }
        return Some(unquote(raw));
    }
    None
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return serde_json::from_str::<String>(value)
            .unwrap_or_else(|_| value[1..value.len() - 1].to_owned());
    }
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        return value[1..value.len() - 1].replace("''", "'");
    }
    value.to_owned()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: &Path, folder: &str, front: &str) {
        let dir = dir.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\n{front}---\nbody\n")).unwrap();
    }

    #[test]
    fn parses_skill_front_matter() {
        let dir = tempfile::tempdir().unwrap();
        skill(
            dir.path(),
            "plain",
            "name: plain\ndescription: A plain one.\n",
        );
        skill(
            dir.path(),
            "folded",
            "name: \"folded\"\ndescription: >-\n  Spans\n  lines.\n",
        );
        skill(
            dir.path(),
            "dir-name",
            "description: 'It''s named after its folder.'\n",
        );
        skill(dir.path(), "nodesc", "name: x\n");
        skill(dir.path(), ".hidden", "name: h\ndescription: hidden\n");
        let skills = scan_skills(dir.path());
        let names: Vec<_> = skills
            .iter()
            .map(|s| (s.name.as_str(), s.description.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("dir-name", "It's named after its folder."),
                ("folded", "Spans lines."),
                ("plain", "A plain one."),
            ]
        );
    }

    #[test]
    fn global_context_comes_once_per_conversation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "Never use em dashes.\n").unwrap();
        skill(
            &dir.path().join("skills"),
            "deploy",
            "name: deploy\ndescription: Ship it.\n",
        );
        let history = History::in_memory().unwrap();
        let provider = ContextProvider::new(Some(dir.path().to_path_buf()), Some(history.clone()));
        let text = provider.global("k7m2").unwrap();
        assert!(text.contains("Never use em dashes."), "{text}");
        assert!(text.contains("- deploy: Ship it. ("), "{text}");
        assert!(text.contains(SKILL_USE));
        assert_eq!(provider.global("k7m2"), None);
        assert!(provider.global("a2b3").is_some());
        // Remembered across restarts (a new provider on the same history).
        let again = ContextProvider::new(Some(dir.path().to_path_buf()), Some(history));
        assert_eq!(again.global("k7m2"), None);
        // Nothing to say: nothing sent.
        let empty = tempfile::tempdir().unwrap();
        let none = ContextProvider::new(Some(empty.path().to_path_buf()), None);
        assert_eq!(none.global("k7m2"), None);
        assert!(none.first_call("k7m2"));
        assert!(!none.first_call("k7m2"));
    }

    #[test]
    fn project_context_names_claude_md_and_lists_project_skills() {
        let work = tempfile::tempdir().unwrap();
        let provider = ContextProvider::new(None, None);
        assert_eq!(provider.project("k7m2", work.path()), None);
        std::fs::write(work.path().join("CLAUDE.md"), "rules").unwrap();
        skill(
            &work.path().join(".claude/skills"),
            "release",
            "name: release\ndescription: Cut a release.\n",
        );
        let text = provider.project("k7m2", work.path()).unwrap();
        assert!(text.contains("contains `CLAUDE.md`"), "{text}");
        assert!(text.contains("- release: Cut a release."), "{text}");
        assert_eq!(provider.project("k7m2", work.path()), None);
        assert!(provider.project("other", work.path()).is_some());
    }
}
