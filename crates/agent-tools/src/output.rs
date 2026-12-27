//! Tool results, and how a command's output becomes one.

use std::path::Path;
use std::time::Duration;

use crate::text::{
    BASH_PREVIEW_CHARS, MAX_BASH_INLINE_CHARS, char_count, exit_one_is_benign, head_tail,
    read_head_tail, strip_ansi, take_chars,
};

/// A tool result: text for the agent, and whether it reports a failure.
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

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandEnd {
    /// Exit code; 128 + signal when killed by a signal on Unix.
    pub exit_code: Option<i32>,
    /// It was stopped, rather than ending by itself.
    pub killed: bool,
}

/// How long to wait for a command: what the agent asked for, at most
/// `max_ms`, or `default_ms` when it asked for nothing usable.
pub fn clamp_timeout(timeout_ms: Option<f64>, default_ms: u64, max_ms: u64) -> Duration {
    let ms = timeout_ms
        .filter(|t| t.is_finite() && *t > 0.0)
        .map_or(default_ms, |t| t as u64);
    Duration::from_millis(ms.clamp(1, max_ms))
}

/// Read a finished command's output (bounded) and strip terminal colours.
/// Returns (output, was_cut).
pub fn collect_output(path: &Path) -> (String, bool) {
    match read_head_tail(path, 4 * 1024 * 1024, 256 * 1024) {
        Ok((text, _, cut)) => (strip_ansi(&text).trim_end().to_owned(), cut),
        Err(_) => (String::new(), false),
    }
}

/// Build the model-facing result of a command that has ended, from what
/// [`collect_output`] returned. Returns (output, keep_output_file): the file
/// has to stay when the result points to it.
pub fn compose_result(
    command: &str,
    output: &str,
    cut: bool,
    end: CommandEnd,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn end(code: i32) -> CommandEnd {
        CommandEnd {
            exit_code: Some(code),
            killed: false,
        }
    }

    #[test]
    fn timeouts_have_a_default_and_a_limit() {
        let ms = |asked| clamp_timeout(asked, 100, 500).as_millis();
        assert_eq!(ms(None), 100);
        assert_eq!(ms(Some(300.0)), 300);
        assert_eq!(ms(Some(1e9)), 500);
        assert_eq!(ms(Some(0.5)), 1);
        assert_eq!(ms(Some(-3.0)), 100);
        assert_eq!(ms(Some(f64::NAN)), 100);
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
    fn stopped_and_long_failures_keep_what_matters() {
        let p = Path::new("/tmp/x.output");
        let stopped = CommandEnd {
            exit_code: None,
            killed: true,
        };
        let (out, keep) = compose_result("make", "half", false, stopped, p);
        assert_eq!(out, ToolOutput::error("Command was stopped\nhalf"));
        assert!(!keep);
        let long = format!("first{}last", "x".repeat(MAX_BASH_INLINE_CHARS));
        let (out, keep) = compose_result("make", &long, false, end(2), p);
        assert!(keep && out.is_error);
        assert!(out.text.starts_with("Exit code 2\nfirst"));
        assert!(out.text.contains("characters truncated"));
        assert!(
            out.text
                .ends_with("last\n\nFull output saved to: /tmp/x.output")
        );
    }

    #[test]
    fn collected_output_is_trimmed_and_has_no_colours() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.output");
        std::fs::write(&path, "\x1b[31mred\x1b[0m\n\n").unwrap();
        assert_eq!(collect_output(&path), ("red".to_owned(), false));
        assert_eq!(
            collect_output(&dir.path().join("none")),
            (String::new(), false)
        );
    }
}
