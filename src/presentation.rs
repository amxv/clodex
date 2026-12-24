//! Liveboard cards ("presentation records") built from recorded tool calls,
//! in the observer schema the Liveboard (ported from Zodex) expects:
//! - Bash -> `command` (live output, exit code, kill/timeout)
//! - Edit -> `file_changes` (unified diff rows with line numbers)
//! - TaskStop -> `kill`
//! - Read, ReceiveFile and failed edits -> `generic`

use serde_json::{Value, json};

use crate::events::{Invocation, Status};

pub const OBSERVER_API_VERSION: u32 = 1;
pub const PRESENTATION_VERSION: u32 = 3;
pub const LIVE_EVENT_VERSION: u32 = 4;

/// Diff rows sent per file change before the card says it was truncated.
const MAX_DIFF_ROWS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diffs {
    Summary,
    Full,
}

impl Diffs {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("full") => Self::Full,
            _ => Self::Summary,
        }
    }
}

fn evidence(inv: &Invocation) -> Value {
    let interrupted = inv.status == Status::Interrupted;
    json!({
        "evidence_state": if interrupted { "incomplete" } else { "complete" },
        "capture_state": capture_state(inv),
        "degraded": interrupted,
        "reason": interrupted.then_some("clodex stopped before this call finished"),
    })
}

pub fn capture_state(inv: &Invocation) -> &'static str {
    if inv.status.is_live() {
        "pending"
    } else if inv.output_incomplete || inv.status == Status::Interrupted {
        "incomplete"
    } else {
        "complete"
    }
}

fn duration(inv: &Invocation) -> Value {
    match inv.finished_at {
        Some(end) if !inv.status.is_live() => json!((end - inv.started_at).max(0)),
        _ => Value::Null,
    }
}

pub fn record(inv: &Invocation, diffs: Diffs) -> Value {
    let mut base = json!({
        "presentation_id": inv.id,
        "primary_invocation_id": inv.seq,
        "raw_evidence_count": 1,
        "raw_invocation_ids": [inv.seq],
        "raw_invocation_ids_truncated": false,
        "agent_id": inv.conversation,
        "declared_workdir": inv.cwd,
        "normalized_workdir": inv.cwd,
        "new_workdir": Value::Null,
        "started_at_ms": inv.started_at,
        "duration_ms": duration(inv),
        "evidence": evidence(inv),
    });
    let body = match inv.tool.as_str() {
        "Bash" => command(inv),
        "Edit" if inv.status == Status::Ok && inv.diff.is_some() => file_changes(inv, diffs),
        "TaskStop" if inv.status == Status::Ok => kill(inv),
        _ => generic(inv),
    };
    if let (Some(base), Some(body)) = (base.as_object_mut(), body.as_object()) {
        for (k, v) in body {
            base.insert(k.clone(), v.clone());
        }
    }
    base
}

fn command(inv: &Invocation) -> Value {
    let status = match inv.status {
        Status::Running | Status::Background => "running",
        Status::Interrupted => "incomplete",
        _ => "completed",
    };
    let termination = match inv.status {
        Status::Killed => {
            if inv
                .result
                .as_deref()
                .is_some_and(|r| r.starts_with("Command timed out"))
            {
                Value::from("timeout")
            } else {
                Value::from("killed")
            }
        }
        Status::Cancelled => Value::from("cancelled"),
        _ => Value::Null,
    };
    // A command that failed to start never ran; show it as exit 127.
    let exit_code = match (inv.status, inv.exit_code) {
        (Status::Error, None) => json!(127),
        (_, code) => json!(code),
    };
    let command = match &inv.description {
        Some(d) if !d.trim().is_empty() => format!("# {d}\n{}", inv.summary),
        _ => inv.summary.clone(),
    };
    json!({
        "kind": "command",
        "command": command,
        "status": status,
        "effective_cwd": inv.cwd,
        "exit_code": exit_code,
        "termination_reason": termination,
        "output": Value::Null,
        "output_truncated": false,
        "polls": Value::Null,
    })
}

fn kill(inv: &Invocation) -> Value {
    let target_agent = inv.extra["agent"].as_str();
    json!({
        "kind": "kill",
        "target_session_handle": inv.extra["task_id"].as_str().unwrap_or(&inv.summary),
        "target_command": inv.extra["command"],
        "creator_agent_id": target_agent,
        "cross_agent": target_agent.is_some_and(|a| a != inv.conversation),
        "result_status": "stopped",
    })
}

fn generic(inv: &Invocation) -> Value {
    let status = match inv.status {
        Status::Running | Status::Background => "running",
        Status::Ok => "completed",
        Status::Interrupted => "incomplete",
        _ => "failed",
    };
    let summary = match (inv.tool.as_str(), inv.status) {
        ("Read", Status::Ok) => {
            let range = match (inv.input["offset"].as_f64(), inv.input["limit"].as_f64()) {
                (None, None) => String::new(),
                (offset, limit) => {
                    let from = offset.unwrap_or(1.0).max(1.0) as u64;
                    match limit {
                        Some(l) => format!(" · lines {from}-{}", from + (l as u64).max(1) - 1),
                        None => format!(" · from line {from}"),
                    }
                }
            };
            format!(
                "{}{range} · {}",
                inv.summary,
                inv.result.as_deref().unwrap_or("")
            )
        }
        (_, Status::Running | Status::Background) => inv.summary.clone(),
        _ => match inv.result.as_deref() {
            Some(result) => format!("{}\n{result}", inv.summary),
            None => inv.summary.clone(),
        },
    };
    json!({
        "kind": "generic",
        "tool_name": inv.tool,
        "status": status,
        "summary": summary,
    })
}

fn file_changes(inv: &Invocation, diffs: Diffs) -> Value {
    let diff = inv.diff.as_deref().unwrap_or("");
    let rows = diff_rows(diff);
    let added = rows.iter().filter(|r| r.kind == "add").count();
    let removed = rows.iter().filter(|r| r.kind == "remove").count();
    let created = inv
        .result
        .as_deref()
        .is_some_and(|r| r.starts_with("File created successfully"));
    let truncated = rows.len() > MAX_DIFF_ROWS || diff.ends_with("... [diff truncated]\n");
    let lines: Vec<Value> = if diffs == Diffs::Full {
        rows.iter()
            .take(MAX_DIFF_ROWS)
            .map(|r| {
                json!({
                    "kind": r.kind,
                    "old_line": r.old_line,
                    "new_line": r.new_line,
                    "text": r.text,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    json!({
        "kind": "file_changes",
        "source_tool": inv.tool,
        "changes": [{
            "operation": if created { "created" } else { "edited" },
            "path": inv.summary,
            "old_path": Value::Null,
            "added": added,
            "removed": removed,
            "diff_truncated": truncated,
            "diff_lines_included": diffs == Diffs::Full,
            "lines": lines,
        }],
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: &'static str,
    pub old_line: Option<u64>,
    pub new_line: Option<u64>,
    pub text: String,
}

/// Rows of a unified diff with old/new line numbers (headers dropped).
pub fn diff_rows(diff: &str) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let (mut old, mut new) = (0u64, 0u64);
    for line in diff.lines() {
        if line.starts_with("--- ") || line.starts_with("+++ ") || line.starts_with('\\') {
            continue;
        }
        if let Some(header) = line.strip_prefix("@@ ") {
            let mut parts = header.split_whitespace();
            old = parse_start(parts.next(), '-');
            new = parse_start(parts.next(), '+');
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => ("add", &line[1..]),
            Some('-') => ("remove", &line[1..]),
            Some(' ') => ("context", &line[1..]),
            _ => ("context", line),
        };
        let row = match kind {
            "add" => {
                new += 1;
                DiffRow {
                    kind,
                    old_line: None,
                    new_line: Some(new - 1),
                    text: text.to_owned(),
                }
            }
            "remove" => {
                old += 1;
                DiffRow {
                    kind,
                    old_line: Some(old - 1),
                    new_line: None,
                    text: text.to_owned(),
                }
            }
            _ => {
                old += 1;
                new += 1;
                DiffRow {
                    kind,
                    old_line: Some(old - 1),
                    new_line: Some(new - 1),
                    text: text.to_owned(),
                }
            }
        };
        rows.push(row);
    }
    rows
}

fn parse_start(part: Option<&str>, sign: char) -> u64 {
    part.and_then(|p| p.strip_prefix(sign))
        .and_then(|p| p.split(',').next())
        .and_then(|n| n.parse::<u64>().ok())
        .map_or(1, |n| n.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(tool: &str, status: Status) -> Invocation {
        Invocation {
            id: "inv-x".into(),
            seq: 7,
            runtime_id: "rt".into(),
            conversation: "ab12".into(),
            app: Default::default(),
            tool: tool.into(),
            summary: "/w/f.txt".into(),
            description: None,
            input: json!({}),
            status,
            started_at: 1000,
            finished_at: Some(1500),
            exit_code: Some(0),
            task_id: None,
            cwd: Some("/w".into()),
            result: Some("ok".into()),
            diff: None,
            output_chars: 0,
            output_incomplete: false,
            extra: Value::Null,
        }
    }

    #[test]
    fn diff_rows_number_lines() {
        let diff = crate::tools::text::unified_diff("/f", "a\nb\nc\n", "a\nB\nc\nd\n");
        let rows = diff_rows(&diff);
        assert_eq!(
            rows[0],
            DiffRow {
                kind: "context",
                old_line: Some(1),
                new_line: Some(1),
                text: "a".into()
            }
        );
        assert_eq!(
            rows[1],
            DiffRow {
                kind: "remove",
                old_line: Some(2),
                new_line: None,
                text: "b".into()
            }
        );
        assert_eq!(
            rows[2],
            DiffRow {
                kind: "add",
                old_line: None,
                new_line: Some(2),
                text: "B".into()
            }
        );
        assert_eq!(
            rows.last().unwrap(),
            &DiffRow {
                kind: "add",
                old_line: None,
                new_line: Some(4),
                text: "d".into()
            }
        );
    }

    #[test]
    fn records_follow_the_observer_schema() {
        let mut bash = inv("Bash", Status::Running);
        bash.summary = "cargo test".into();
        bash.finished_at = None;
        let r = record(&bash, Diffs::Summary);
        assert_eq!(r["kind"], "command");
        assert_eq!(r["status"], "running");
        assert_eq!(r["primary_invocation_id"], 7);
        assert_eq!(r["agent_id"], "ab12");
        assert_eq!(r["duration_ms"], Value::Null);
        assert_eq!(r["evidence"]["capture_state"], "pending");

        let mut edit = inv("Edit", Status::Ok);
        edit.diff = Some(crate::tools::text::unified_diff("/w/f.txt", "a\n", "b\n"));
        let summary = record(&edit, Diffs::Summary);
        assert_eq!(summary["kind"], "file_changes");
        assert_eq!(summary["changes"][0]["added"], 1);
        assert_eq!(summary["changes"][0]["lines"], json!([]));
        let full = record(&edit, Diffs::Full);
        assert_eq!(full["changes"][0]["lines"].as_array().unwrap().len(), 2);

        let failed = record(&inv("Edit", Status::Error), Diffs::Full);
        assert_eq!(failed["kind"], "generic");
        assert_eq!(failed["status"], "failed");

        let mut stop = inv("TaskStop", Status::Ok);
        stop.extra = json!({"task_id": "t1", "command": "npm run dev", "agent": "zz99"});
        let k = record(&stop, Diffs::Summary);
        assert_eq!(k["kind"], "kill");
        assert_eq!(k["cross_agent"], true);

        let mut killed = inv("Bash", Status::Killed);
        killed.result = Some("Command timed out after 2s and was stopped".into());
        assert_eq!(
            record(&killed, Diffs::Summary)["termination_reason"],
            "timeout"
        );
        let cancelled = record(&inv("Bash", Status::Cancelled), Diffs::Summary);
        assert_eq!(cancelled["termination_reason"], "cancelled");
        assert_eq!(cancelled["status"], "completed");
        assert_eq!(
            record(&inv("Bash", Status::Interrupted), Diffs::Summary)["evidence"]["degraded"],
            true
        );
    }
}
