//! The activity model shared by history, the Liveboard and the CLI.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The tool call is in progress.
    Running,
    /// A Bash command still running as a background task.
    Background,
    Ok,
    Error,
    /// Stopped by TaskStop, a timeout, or clodex shutting down.
    Killed,
    /// claude.ai cancelled or abandoned the call, so clodex stopped the
    /// command and everything it started.
    Cancelled,
    /// clodex stopped or crashed before the call finished.
    Interrupted,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Background => "background",
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Killed => "killed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text {
            "running" => Self::Running,
            "background" => Self::Background,
            "ok" => Self::Ok,
            "error" => Self::Error,
            "killed" => Self::Killed,
            "cancelled" => Self::Cancelled,
            _ => Self::Interrupted,
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Self::Running | Self::Background)
    }
}

/// One tool call, as recorded. `input` and every text field are already
/// redacted; command output lives separately as numbered chunks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invocation {
    /// Stable string id (the Liveboard's presentation id).
    pub id: String,
    /// Numeric id, increasing across runtimes (the Liveboard's invocation id).
    pub seq: i64,
    pub runtime_id: String,
    /// The 4-character agent id of the conversation (see
    /// `crate::tools::conversation_label`).
    pub conversation: String,
    /// The chat app the call came from (history from before 0.4: claude.ai).
    #[serde(default)]
    pub app: crate::client::ChatApp,
    pub tool: String,
    /// One-line summary: the command, or the file path.
    pub summary: String,
    pub description: Option<String>,
    pub input: serde_json::Value,
    pub status: Status,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub task_id: Option<String>,
    pub cwd: Option<String>,
    /// Short model-facing result or error message (not the full output).
    pub result: Option<String>,
    /// Unified diff for Edit.
    pub diff: Option<String>,
    /// Characters of output captured so far.
    pub output_chars: u64,
    /// Output was not captured in full (too large, or clodex stopped).
    #[serde(default)]
    pub output_incomplete: bool,
    /// Tool-specific presentation hints (e.g. TaskStop's target).
    #[serde(default)]
    pub extra: serde_json::Value,
}

/// One chunk of command output; `sequence` starts at 1 per invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputChunk {
    pub sequence: u64,
    pub observed_at_ms: i64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum EventKind {
    AgentFirstSeen,
    AgentWorkdirAdded {
        workdir: String,
    },
    InvocationStarted(Box<Invocation>),
    PresentationUpdated(Box<Invocation>),
    InvocationCompleted(Box<Invocation>),
    Output {
        invocation: i64,
        presentation: String,
        chunks: Vec<OutputChunk>,
    },
    OutputComplete {
        invocation: i64,
        presentation: String,
    },
    ProcessStarted {
        active: usize,
    },
    ProcessEnded {
        active: usize,
    },
    PreferencesChanged,
}

/// A live event with its runtime-global sequence number.
#[derive(Debug, Clone)]
pub struct LiveEvent {
    pub sequence: u64,
    pub emitted_at_ms: i64,
    pub agent: Option<String>,
    pub kind: EventKind,
}

impl LiveEvent {
    pub fn event_type(&self) -> &'static str {
        match self.kind {
            EventKind::AgentFirstSeen => "agent_first_seen",
            EventKind::AgentWorkdirAdded { .. } => "agent_workdir_added",
            EventKind::InvocationStarted(_) => "invocation_started",
            EventKind::PresentationUpdated(_) => "presentation_updated",
            EventKind::InvocationCompleted(_) => "invocation_completed",
            EventKind::Output { .. } => "output",
            EventKind::OutputComplete { .. } => "output_complete",
            EventKind::ProcessStarted { .. } => "process_started",
            EventKind::ProcessEnded { .. } => "process_ended",
            EventKind::PreferencesChanged => "preferences_changed",
        }
    }
}
