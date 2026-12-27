//! Text helpers shared by the tools: limits, truncation, `cat -n` numbering, diffs.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use similar::TextDiff;

/// Bash output returned inline (Claude Code's default `BASH_MAX_OUTPUT_LENGTH`).
pub const MAX_BASH_INLINE_CHARS: usize = 30_000;
/// Preview size when a successful command's output goes to a file instead.
pub const BASH_PREVIEW_CHARS: usize = 2_000;
/// Hard ceiling for any single tool result; claude.ai accepts about 150,000.
pub const MAX_RESULT_CHARS: usize = 140_000;

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])")
        .expect("valid ANSI pattern")
});

pub fn strip_ansi(text: &str) -> String {
    if text.contains('\x1b') {
        ANSI.replace_all(text, "").into_owned()
    } else {
        text.to_owned()
    }
}

pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

pub fn take_chars(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

/// Keep the head and tail of long text, like Claude Code does for failures.
pub fn head_tail(text: &str, max_chars: usize) -> String {
    let count = char_count(text);
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars / 2;
    let head = take_chars(text, keep);
    let tail_start = text
        .char_indices()
        .nth(count - keep)
        .map_or(text.len(), |(i, _)| i);
    format!(
        "{head}\n\n... [{} characters truncated] ...\n\n{}",
        count - 2 * keep,
        &text[tail_start..]
    )
}

/// Final guard so no result exceeds what claude.ai accepts.
pub fn cap_result(text: String) -> String {
    if char_count(&text) <= MAX_RESULT_CHARS {
        text
    } else {
        head_tail(&text, MAX_RESULT_CHARS)
    }
}

/// Read a file, or only its first and last `edge` bytes when it is larger
/// than `max_bytes`. Returns (text, total_bytes, was_cut).
pub fn read_head_tail(
    path: &Path,
    max_bytes: u64,
    edge: u64,
) -> std::io::Result<(String, u64, bool)> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size <= max_bytes {
        let mut buf = Vec::with_capacity(size as usize);
        file.read_to_end(&mut buf)?;
        return Ok((String::from_utf8_lossy(&buf).into_owned(), size, false));
    }
    let mut head = vec![0u8; edge as usize];
    file.read_exact(&mut head)?;
    file.seek(SeekFrom::Start(size - edge))?;
    let mut tail = Vec::with_capacity(edge as usize);
    file.read_to_end(&mut tail)?;
    let text = format!(
        "{}\n\n... [{} bytes not shown] ...\n\n{}",
        String::from_utf8_lossy(&head),
        size - 2 * edge,
        String::from_utf8_lossy(&tail)
    );
    Ok((text, size, true))
}

/// Exit code 1 is a normal outcome for these commands (no match, files differ).
pub fn exit_one_is_benign(command: &str) -> bool {
    let last = command
        .rsplit(['|', ';', '\n'])
        .next()
        .unwrap_or(command)
        .rsplit("&&")
        .next()
        .unwrap_or(command)
        .rsplit("||")
        .next()
        .unwrap_or(command);
    let mut words = last
        .split_whitespace()
        .skip_while(|w| w.contains('=') && !w.starts_with('-'));
    let Some(first) = words.next() else {
        return false;
    };
    let base = first.rsplit('/').next().unwrap_or(first);
    match base {
        "grep" | "rg" | "egrep" | "fgrep" | "find" | "diff" | "test" | "[" => true,
        "git" => matches!(words.next(), Some("diff" | "grep")),
        _ => false,
    }
}

/// `cat -n` style numbering starting at `first_line` (1-based).
pub fn number_lines<'a>(lines: impl Iterator<Item = &'a str>, first_line: usize) -> String {
    let mut out = String::new();
    for (i, line) in lines.enumerate() {
        out.push_str(&format!("{:>6}\t{}\n", first_line + i, line));
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Unified diff of a change (bounded).
pub fn unified_diff(path: &str, old: &str, new: &str) -> String {
    format_diff(path, &TextDiff::from_lines(old, new))
}

/// Like [`unified_diff`], but settles for a coarser diff when looking for the
/// smallest one takes longer than `limit`. Two long texts with nothing in
/// common take time that grows with the square of their length.
pub fn unified_diff_within(limit: Duration, path: &str, old: &str, new: &str) -> String {
    format_diff(
        path,
        &TextDiff::configure().timeout(limit).diff_lines(old, new),
    )
}

fn format_diff<'a>(path: &str, diff: &'a TextDiff<'a, 'a, 'a, str>) -> String {
    let text = diff
        .unified_diff()
        .context_radius(3)
        .header(path, path)
        .to_string();
    if text.len() > 256 * 1024 {
        let cut = take_chars(&text, 256 * 1024);
        format!("{cut}\n... [diff truncated]\n")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_colour_codes() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m plain"), "red plain");
        assert_eq!(strip_ansi("\x1b]0;title\x07x"), "x");
    }

    #[test]
    fn head_tail_truncates_in_the_middle() {
        let text = format!("{}{}", "a".repeat(100), "b".repeat(100));
        let short = head_tail(&text, 20);
        assert!(short.starts_with("aaaaaaaaaa\n"));
        assert!(short.ends_with("\nbbbbbbbbbb"));
        assert!(short.contains("[180 characters truncated]"));
        assert_eq!(head_tail("hi", 20), "hi");
    }

    #[test]
    fn benign_exit_one() {
        assert!(exit_one_is_benign("grep foo file"));
        assert!(exit_one_is_benign("cd x && rg needle"));
        assert!(exit_one_is_benign("cat a | LC_ALL=C grep -q x"));
        assert!(exit_one_is_benign("git diff --quiet"));
        assert!(!exit_one_is_benign("git status"));
        assert!(!exit_one_is_benign("false"));
        assert!(!exit_one_is_benign("pgrep foo"));
    }

    #[test]
    fn numbers_like_cat_n() {
        assert_eq!(
            number_lines(["a", "b"].into_iter(), 9),
            "     9\ta\n    10\tb"
        );
    }

    #[test]
    fn diff_has_headers_and_changes() {
        let d = unified_diff("/x.txt", "a\nb\n", "a\nc\n");
        assert!(d.contains("--- /x.txt") && d.contains("-b") && d.contains("+c"));
    }

    #[test]
    fn a_diff_out_of_time_still_has_every_line() {
        let old: String = (0..500).map(|i| format!("old {i}\n")).collect();
        let new: String = (0..500).map(|i| format!("new {i}\n")).collect();
        let d = unified_diff_within(Duration::ZERO, "/x.txt", &old, &new);
        assert_eq!(d.lines().filter(|l| l.starts_with("-old ")).count(), 500);
        assert_eq!(d.lines().filter(|l| l.starts_with("+new ")).count(), 500);
        let limit = Duration::from_secs(60);
        assert_eq!(
            unified_diff_within(limit, "/x.txt", "a\nb\n", "a\nc\n"),
            unified_diff("/x.txt", "a\nb\n", "a\nc\n")
        );
    }

    #[test]
    fn reads_head_and_tail_of_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        std::fs::write(&path, format!("{}{}", "h".repeat(100), "t".repeat(100))).unwrap();
        let (text, size, cut) = read_head_tail(&path, 50, 10).unwrap();
        assert!(cut);
        assert_eq!(size, 200);
        assert!(text.starts_with("hhhhhhhhhh\n") && text.ends_with("\ntttttttttt"));
    }
}
