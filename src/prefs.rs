//! Liveboard preferences (`liveboard-preferences.json`): UI layout, theme and
//! per-agent aliases. They only change what the Liveboard shows; agent ids,
//! permissions and history are unaffected. Same schema as Zodex's Liveboard.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::write_private_file;

pub const SCHEMA_VERSION: u32 = 1;
const MIN_VISIBLE_AGENTS: u8 = 1;
const MAX_VISIBLE_AGENTS: u8 = 8;
const MAX_INACTIVE_AGENT_HOURS: u16 = 8_760;
pub const MAX_ALIAS_CHARS: usize = 80;
const MAX_EDITOR_COMMAND_CHARS: usize = 256;
const MIN_WIDTH_WEIGHT: f64 = 0.1;
const MAX_WIDTH_WEIGHT: f64 = 10.0;
const MAX_ORDER: u32 = 1_024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preferences {
    pub schema_version: u32,
    pub theme: Theme,
    pub max_visible_agents: u8,
    #[serde(default = "default_hide_hours")]
    pub hide_inactive_agents_after_hours: u16,
    pub command_outputs_expanded: bool,
    pub diffs_expanded: bool,
    #[serde(default)]
    pub show_raw_button: bool,
    #[serde(default = "default_editor")]
    pub editor_command: String,
    pub agents: BTreeMap<String, AgentPreference>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentPreference {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_weight: Option<f64>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            theme: Theme::System,
            max_visible_agents: 4,
            hide_inactive_agents_after_hours: default_hide_hours(),
            command_outputs_expanded: false,
            diffs_expanded: true,
            show_raw_button: false,
            editor_command: default_editor(),
            agents: BTreeMap::new(),
        }
    }
}

fn default_hide_hours() -> u16 {
    12
}

fn default_editor() -> String {
    "zed".to_owned()
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PreferencesPatch {
    pub schema_version: Option<u32>,
    pub theme: Option<Theme>,
    pub max_visible_agents: Option<u8>,
    pub hide_inactive_agents_after_hours: Option<u16>,
    pub command_outputs_expanded: Option<bool>,
    pub diffs_expanded: Option<bool>,
    pub show_raw_button: Option<bool>,
    pub editor_command: Option<String>,
    #[serde(default)]
    pub agents: BTreeMap<String, AgentPreferencePatch>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AgentPreferencePatch {
    pub alias: Option<String>,
    pub visible: Option<bool>,
    pub order: Option<u32>,
    pub width_weight: Option<f64>,
}

impl PreferencesPatch {
    pub fn alias(agent: &str, alias: &str) -> Self {
        let mut agents = BTreeMap::new();
        agents.insert(
            agent.to_owned(),
            AgentPreferencePatch {
                alias: Some(alias.to_owned()),
                ..Default::default()
            },
        );
        Self {
            agents,
            ..Default::default()
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version.is_some_and(|v| v != SCHEMA_VERSION) {
            bail!("Liveboard preference mutation schema must be {SCHEMA_VERSION}");
        }
        if let Some(n) = self.max_visible_agents
            && !(MIN_VISIBLE_AGENTS..=MAX_VISIBLE_AGENTS).contains(&n)
        {
            bail!(
                "max_visible_agents must be between {MIN_VISIBLE_AGENTS} and {MAX_VISIBLE_AGENTS}"
            );
        }
        if self
            .hide_inactive_agents_after_hours
            .is_some_and(|h| h > MAX_INACTIVE_AGENT_HOURS)
        {
            bail!("hide_inactive_agents_after_hours must be at most {MAX_INACTIVE_AGENT_HOURS}");
        }
        if let Some(editor) = self.editor_command.as_deref() {
            validate_editor_command(editor)?;
        }
        for (agent, patch) in &self.agents {
            validate_agent_id(agent)?;
            if let Some(alias) = patch.alias.as_deref() {
                validate_alias(alias)?;
            }
            if patch.order.is_some_and(|o| o > MAX_ORDER) {
                bail!("Agent board order must be at most {MAX_ORDER}");
            }
            if let Some(w) = patch.width_weight
                && (!w.is_finite() || !(MIN_WIDTH_WEIGHT..=MAX_WIDTH_WEIGHT).contains(&w))
            {
                bail!(
                    "Agent width weight must be between {MIN_WIDTH_WEIGHT} and {MAX_WIDTH_WEIGHT}"
                );
            }
        }
        Ok(())
    }
}

pub fn validate_agent_id(value: &str) -> Result<()> {
    if value.len() == 4
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        Ok(())
    } else {
        bail!("Agent id must match [a-z0-9]{{4}}")
    }
}

pub fn validate_alias(value: &str) -> Result<()> {
    if value.chars().count() > MAX_ALIAS_CHARS {
        bail!("alias must be at most {MAX_ALIAS_CHARS} characters");
    }
    if value.chars().any(char::is_control) {
        bail!("alias cannot contain control characters");
    }
    Ok(())
}

fn validate_editor_command(value: &str) -> Result<()> {
    let value = value.trim();
    if value.is_empty() {
        bail!("editor command must not be empty");
    }
    if value.chars().count() > MAX_EDITOR_COMMAND_CHARS {
        bail!("editor command must be at most {MAX_EDITOR_COMMAND_CHARS} characters");
    }
    if value.chars().any(|c| c == '\0' || c == '\n' || c == '\r') {
        bail!("editor command must be one executable path or name");
    }
    Ok(())
}

fn merge(current: &mut Preferences, patch: &PreferencesPatch) {
    if let Some(theme) = patch.theme {
        current.theme = theme;
    }
    if let Some(n) = patch.max_visible_agents {
        current.max_visible_agents = n;
    }
    if let Some(h) = patch.hide_inactive_agents_after_hours {
        current.hide_inactive_agents_after_hours = h;
    }
    if let Some(v) = patch.command_outputs_expanded {
        current.command_outputs_expanded = v;
    }
    if let Some(v) = patch.diffs_expanded {
        current.diffs_expanded = v;
    }
    if let Some(v) = patch.show_raw_button {
        current.show_raw_button = v;
    }
    if let Some(editor) = patch.editor_command.as_deref() {
        current.editor_command = editor.trim().to_owned();
    }
    for (agent, patch) in &patch.agents {
        let pref = current.agents.entry(agent.clone()).or_default();
        if let Some(alias) = patch.alias.as_deref() {
            let alias = alias.trim();
            pref.alias = (!alias.is_empty()).then(|| alias.to_owned());
        }
        if let Some(v) = patch.visible {
            pref.visible = Some(v);
        }
        if let Some(o) = patch.order {
            pref.order = Some(o);
        }
        if let Some(w) = patch.width_weight {
            pref.width_weight = Some(w);
        }
    }
}

/// File-backed store; one process (the runtime) writes it.
#[derive(Clone)]
pub struct PreferencesStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl PreferencesStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn load(&self) -> Result<Preferences> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    fn read(&self) -> Result<Preferences> {
        match std::fs::read(&self.path) {
            Ok(raw) => {
                let prefs: Preferences = serde_json::from_slice(&raw)
                    .with_context(|| format!("parse {}", self.path.display()))?;
                if prefs.schema_version != SCHEMA_VERSION {
                    bail!(
                        "unsupported Liveboard preference schema in {}",
                        self.path.display()
                    );
                }
                Ok(prefs)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", self.path.display())),
        }
    }

    pub fn mutate(&self, patch: &PreferencesPatch) -> Result<Preferences> {
        patch.validate()?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut prefs = self.read()?;
        merge(&mut prefs, patch);
        write_private_file(&self.path, serde_json::to_string_pretty(&prefs)?.as_bytes())?;
        Ok(prefs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_merge_and_validate() {
        let dir = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(dir.path().join("prefs.json"));
        assert_eq!(store.load().unwrap(), Preferences::default());
        let prefs = store
            .mutate(&PreferencesPatch::alias("ab12", "  Rindle implementation "))
            .unwrap();
        assert_eq!(
            prefs.agents["ab12"].alias.as_deref(),
            Some("Rindle implementation")
        );
        let cleared = store.mutate(&PreferencesPatch::alias("ab12", "")).unwrap();
        assert_eq!(cleared.agents["ab12"].alias, None);
        let bad: PreferencesPatch = serde_json::from_str(r#"{"max_visible_agents": 9}"#).unwrap();
        assert!(store.mutate(&bad).is_err());
        assert!(
            store
                .mutate(&PreferencesPatch::alias("NOPE!", "x"))
                .is_err()
        );
        assert!(
            store
                .mutate(&PreferencesPatch::alias("ab12", &"x".repeat(81)))
                .is_err()
        );
        assert!(serde_json::from_str::<PreferencesPatch>(r#"{"surprise": 1}"#).is_err());
        let reloaded = PreferencesStore::new(dir.path().join("prefs.json"))
            .load()
            .unwrap();
        assert_eq!(reloaded, cleared);
    }
}
