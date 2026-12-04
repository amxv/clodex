//! Bash and TaskStop, shaped like Claude Code's.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use super::Engine;
use super::tasks::{Job, JobEnd, Phase, SpawnSpec, describe_end, spawn_job};
use super::text::{
    BASH_PREVIEW_CHARS, MAX_BASH_INLINE_CHARS, char_count, exit_one_is_benign, head_tail,
    read_head_tail, strip_ansi, take_chars,
};
use crate::client::ChatApp;
use crate::events::Status;
use crate::recorder::new_id;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
/// claude.ai abandons an MCP tool call after 230 s, not the 240 s its docs
/// state: observed 2026-12-02 in a real claude.ai chat, where a 230 s call
/// failed with "timed out after 230s. The outcome is unknown" and a 215 s call
/// passed (219 s end to end).
pub const CLAUDE_AI_CALL_LIMIT_MS: u64 = 230_000;
/// Foreground commands stop waiting at 200 s and move to the background, so
/// the reply reaches claude.ai at about 205-210 s, relay overhead included
/// (a `sleep` command is stopped instead, which can take 5 s more).
pub const MAX_TIMEOUT_MS: u64 = 200_000;
/// Gemini abandons an MCP tool call after about a minute, and documents no
/// limit: observed 2026-12-04 in real Gemini chats through the relay, a 55 s
/// call passed and an 80 s call failed with "MCP request timed out."
/// (DEADLINE_EXCEEDED). It does not close the request when it gives up, so
/// the command would keep running unseen.
pub const GEMINI_LONGEST_PASSED_MS: u64 = 55_000;
/// So Gemini's foreground commands wait 50 s by default and at most, then
/// move to the background with their task ID before Gemini gives up.
pub const GEMINI_MAX_TIMEOUT_MS: u64 = 50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

pub struct BashRequest {
    /// The chat app the call came from; it sets the timeout limits.
    pub app: ChatApp,
    pub command: String,
    pub timeout_ms: Option<f64>,
    pub description: Option<String>,
    pub run_in_background: bool,
}

/// The default and the longest foreground wait for a chat app.
pub fn timeout_limits(app: ChatApp) -> (u64, u64) {
    match app {
        ChatApp::Claude => (DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS),
        ChatApp::Gemini => (GEMINI_MAX_TIMEOUT_MS, GEMINI_MAX_TIMEOUT_MS),
    }
}

pub fn clamp_timeout(timeout_ms: Option<f64>, app: ChatApp) -> Duration {
    let (default, max) = timeout_limits(app);
    let ms = timeout_ms
        .filter(|t| t.is_finite() && *t > 0.0)
        .map_or(default, |t| t as u64);
    Duration::from_millis(ms.clamp(1, max))
}

/// If the caller's future is dropped before the command ends, nobody can
/// receive its result: claude.ai cancelled the call (the user stopped it, or
/// it closed the request), the relay gave up on it, or the relay link dropped.
/// The command and everything it started are then stopped and recorded as
/// cancelled. Only the timeout path below hands a command to the background,
/// because only then is Claude told its task ID.
struct ForegroundGuard(Option<Arc<Job>>);

impl Drop for ForegroundGuard {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.cancel();
        }
    }
}

pub async fn run_bash(engine: &Arc<Engine>, conversation: &str, req: BashRequest) -> ToolOutput {
    let input = json!({
        "command": req.command,
        "timeout": req.timeout_ms,
        "description": req.description,
        "run_in_background": req.run_in_background,
    });
    let cwd = engine.cwd(conversation);
    let handle = engine.recorder.begin(
        conversation,
        "Bash",
        &req.command,
        req.description.as_deref(),
        &input,
        Some(&cwd),
    );
    if req.command.trim().is_empty() {
        let out = ToolOutput::error("Error: command is empty");
        handle.finish(Status::Error, Some(out.text.clone()), |_| {});
        return out;
    }
    let shell = match &engine.shell {
        Ok(shell) => shell.clone(),
        Err(message) => {
            let out = ToolOutput::error(message.clone());
            handle.finish(Status::Error, Some(out.text.clone()), |_| {});
            return out;
        }
    };
    let id = new_id(8);
    let output_path = engine.tasks_dir.join(format!("{id}.output"));
    let cwd_file = engine.tasks_dir.join(format!("{id}.cwd"));
    handle.update(|inv| inv.task_id = Some(id.clone()));
    let notify_engine = engine.clone();
    let spec = SpawnSpec {
        id: id.clone(),
        command: req.command.clone(),
        description: req.description.clone(),
        conversation: conversation.to_owned(),
        cwd: cwd.clone(),
        output_path: output_path.clone(),
        cwd_file: cwd_file.clone(),
        background: req.run_in_background,
    };
    let job = match spawn_job(
        &engine.tasks,
        &shell,
        spec,
        handle.clone(),
        Box::new(move |job: &Job, end: JobEnd| {
            notify_engine.push_notice(
                &job.conversation,
                format!(
                    "Background command \"{}\" (ID: {}) {}. Output: {}",
                    job.label(),
                    job.id,
                    describe_end(end),
                    job.output_path.display()
                ),
            );
        }),
    )
    .await
    {
        Ok(job) => job,
        Err(e) => {
            let out = ToolOutput::error(format!("Error: failed to start {}: {e}", shell.name()));
            handle.finish(Status::Error, Some(out.text.clone()), |_| {});
            return out;
        }
    };

    if req.run_in_background {
        let text = format!(
            "Command running in background with ID: {}. Output is being written to: {}",
            job.id,
            output_path.display()
        );
        handle.finish(Status::Background, Some(text.clone()), |_| {});
        return ToolOutput::ok(text);
    }

    let timeout = clamp_timeout(req.timeout_ms, req.app);
    let mut guard = ForegroundGuard(Some(job.clone()));
    let end = match tokio::time::timeout(timeout, job.wait()).await {
        Ok(end) => end,
        Err(_) if starts_with_sleep(&req.command) => {
            job.kill().await;
            let end = job.wait().await;
            guard.0 = None;
            let (output, _) = collect_output(&output_path);
            let text = format!(
                "Command timed out after {} and was stopped\n{}",
                secs(timeout),
                output
            );
            handle.finish(Status::Killed, Some(text.clone()), |inv| {
                inv.exit_code = end.exit_code
            });
            cleanup(&output_path, &cwd_file);
            return ToolOutput::error(text.trim_end().to_owned());
        }
        Err(_) => match job.move_to_background() {
            Ok(()) => {
                guard.0 = None;
                let mut text = format!(
                    "Command did not complete within its {} timeout and was moved to the background with ID: {}. Output is being written to: {}",
                    secs(timeout),
                    job.id,
                    output_path.display()
                );
                if mentions_cd(&req.command) {
                    text.push_str(&format!(
                        "\nSession cwd remains {}; directory changes made by the backgrounded command do not apply to subsequent commands.",
                        cwd.display()
                    ));
                }
                handle.finish(Status::Background, Some(text.clone()), |_| {});
                return ToolOutput::ok(text);
            }
            Err(end) => end,
        },
    };
    guard.0 = None;
    debug_assert!(matches!(job.phase(), Phase::Finished(_)));

    let mut notes = Vec::new();
    if end.exit_code == Some(0) {
        if let Some(new_cwd) = read_cwd_file(&cwd_file)
            && new_cwd != cwd
        {
            engine.set_cwd(conversation, new_cwd);
        }
    } else if mentions_cd(&req.command) {
        notes.push(format!(
            "Shell cwd remains {} because the command did not exit 0.",
            cwd.display()
        ));
    }
    let (output, cut) = collect_output(&output_path);
    let (mut out, keep_file) = compose_result(&req.command, &output, cut, end, &output_path);
    for note in notes {
        out.text.push('\n');
        out.text.push_str(&note);
    }
    let status = if end.killed {
        Status::Killed
    } else if out.is_error {
        Status::Error
    } else {
        Status::Ok
    };
    handle.finish(status, Some(out.text.clone()), |inv| {
        inv.exit_code = end.exit_code
    });
    if keep_file {
        let _ = std::fs::remove_file(&cwd_file);
    } else {
        cleanup(&output_path, &cwd_file);
    }
    out
}

fn secs(d: Duration) -> String {
    if d.as_millis().is_multiple_of(1000) {
        format!("{}s", d.as_secs())
    } else {
        format!("{:.1}s", d.as_secs_f64())
    }
}

fn cleanup(output: &Path, cwd_file: &Path) {
    let _ = std::fs::remove_file(output);
    let _ = std::fs::remove_file(cwd_file);
}

fn read_cwd_file(path: &Path) -> Option<std::path::PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = std::path::PathBuf::from(text.trim());
    (dir.is_absolute() && dir.is_dir()).then_some(dir)
}

/// Read a finished command's output (bounded) and strip terminal colours.
fn collect_output(path: &Path) -> (String, bool) {
    match read_head_tail(path, 4 * 1024 * 1024, 256 * 1024) {
        Ok((text, _, cut)) => (strip_ansi(&text).trim_end().to_owned(), cut),
        Err(_) => (String::new(), false),
    }
}

/// Build the model-facing result. Returns (output, keep_output_file).
pub fn compose_result(
    command: &str,
    output: &str,
    cut: bool,
    end: JobEnd,
    output_path: &Path,
) -> (ToolOutput, bool) {
    let code = end.exit_code.unwrap_or(-1);
    let failed = end.killed || (code != 0 && !(code == 1 && exit_one_is_benign(command)));
    let chars = char_count(output);
    if !failed {
        if chars == 0 {
            return (ToolOutput::ok("Tool ran without output or errors"), false);
        }
        if chars <= MAX_BASH_INLINE_CHARS && !cut {
            return (ToolOutput::ok(output), false);
        }
        let text = format!(
            "Output too large ({chars} characters). Full output saved to: {}\n\nPreview (first 2KB):\n{}\n...",
            output_path.display(),
            take_chars(output, BASH_PREVIEW_CHARS)
        );
        return (ToolOutput::ok(text), true);
    }
    let too_long = chars > MAX_BASH_INLINE_CHARS || cut;
    let mut body = head_tail(output, MAX_BASH_INLINE_CHARS);
    if too_long {
        body.push_str(&format!(
            "\n\nFull output saved to: {}",
            output_path.display()
        ));
    }
    let header = if end.killed {
        "Command was stopped".to_owned()
    } else {
        format!("Exit code {code}")
    };
    let text = if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    };
    (ToolOutput::error(text), too_long)
}

fn starts_with_sleep(command: &str) -> bool {
    let first = command.split_whitespace().next().unwrap_or("");
    first == "sleep"
}

fn mentions_cd(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .any(|w| matches!(w, "cd" | "pushd" | "popd" | "chdir"))
}

pub async fn task_stop(engine: &Arc<Engine>, conversation: &str, task_id: &str) -> ToolOutput {
    let handle = engine.recorder.begin(
        conversation,
        "TaskStop",
        task_id,
        None,
        &json!({ "task_id": task_id }),
        None,
    );
    let target = engine.tasks.get(task_id).map(|job| {
        json!({
            "task_id": job.id,
            "command": engine.recorder.redactor.redact(&job.command),
            "agent": job.conversation,
        })
    });
    let out = match engine.tasks.get(task_id) {
        None => {
            let running = engine.tasks.running();
            let mut text = format!("No task found with ID: {}", task_id.trim());
            if running.is_empty() {
                text.push_str("\nNo background tasks are running.");
            } else {
                text.push_str("\nRunning background tasks:");
                for job in running {
                    text.push_str(&format!("\n- {}: {}", job.id, job.label()));
                }
            }
            ToolOutput::error(text)
        }
        Some(job) if !job.is_running() => {
            let end = job.wait().await;
            ToolOutput::error(format!(
                "Task {} is not running (it {}). Output: {}",
                job.id,
                describe_end(end),
                job.output_path.display()
            ))
        }
        Some(job) => {
            let _ = job.move_to_background();
            job.stop().await;
            ToolOutput::ok(format!(
                "Successfully stopped task: {} ({})",
                job.id,
                job.label()
            ))
        }
    };
    let status = if out.is_error {
        Status::Error
    } else {
        Status::Ok
    };
    handle.finish(status, Some(out.text.clone()), |inv| {
        if let Some(target) = target {
            inv.extra = target;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(code: i32) -> JobEnd {
        JobEnd {
            exit_code: Some(code),
            killed: false,
        }
    }

    #[test]
    fn timeout_is_capped_under_claude_ai_limit() {
        let claude = ChatApp::Claude;
        assert_eq!(clamp_timeout(None, claude).as_millis(), 120_000);
        assert_eq!(
            clamp_timeout(Some(1e9), claude).as_millis(),
            u128::from(MAX_TIMEOUT_MS)
        );
        assert_eq!(clamp_timeout(Some(5000.0), claude).as_millis(), 5000);
        assert_eq!(clamp_timeout(Some(-3.0), claude).as_millis(), 120_000);
        assert_eq!(MAX_TIMEOUT_MS, 200_000);
        // Room for the stop or move to the background, the relay round trip and claude.ai's overhead.
        const { assert!(CLAUDE_AI_CALL_LIMIT_MS - MAX_TIMEOUT_MS >= 25_000) };
    }

    #[test]
    fn timeout_is_capped_under_geminis_limit() {
        let gemini = ChatApp::Gemini;
        assert_eq!(clamp_timeout(None, gemini).as_millis(), 50_000);
        assert_eq!(clamp_timeout(Some(200_000.0), gemini).as_millis(), 50_000);
        assert_eq!(clamp_timeout(Some(5000.0), gemini).as_millis(), 5000);
        // Under the longest call seen to pass, with room for the reply to get back.
        const { assert!(GEMINI_LONGEST_PASSED_MS - GEMINI_MAX_TIMEOUT_MS >= 5_000) };
    }

    #[test]
    fn results_follow_claude_code_shapes() {
        let p = Path::new("/tmp/x.output");
        let (ok, keep) = compose_result("echo hi", "hi", false, end(0), p);
        assert_eq!(ok, ToolOutput::ok("hi"));
        assert!(!keep);
        let (empty, _) = compose_result("true", "", false, end(0), p);
        assert_eq!(empty.text, "Tool ran without output or errors");
        let (fail, _) = compose_result("false", "boom", false, end(2), p);
        assert_eq!(fail, ToolOutput::error("Exit code 2\nboom"));
        let (grep, _) = compose_result("grep x f", "", false, end(1), p);
        assert!(!grep.is_error);
        let big = "x".repeat(MAX_BASH_INLINE_CHARS + 10);
        let (large, keep) = compose_result("cat big", &big, false, end(0), p);
        assert!(keep && large.text.starts_with("Output too large"));
        assert!(large.text.contains("/tmp/x.output"));
    }

    #[test]
    fn detects_cd_and_sleep() {
        assert!(mentions_cd("cd /tmp && ls"));
        assert!(!mentions_cd("echo abcd"));
        assert!(starts_with_sleep("sleep 300"));
        assert!(!starts_with_sleep("npm run dev"));
    }
}
