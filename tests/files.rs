//! Read, Edit and Write: Claude Code's formats and error behaviours.

mod common;

use clodex::events::Status;
use clodex::tools::bash::ToolOutput;
use clodex::tools::files::{
    EditRequest, MODIFIED_SINCE_READ, NOT_READ, ReadOutput, ReadRequest, WriteRequest, edit, read,
    write,
};
use common::*;

const C: &str = "conv";

fn read_text(t: &TestEngine, path: &str, offset: Option<f64>, limit: Option<f64>) -> ToolOutput {
    match read(
        &t.engine,
        C,
        ReadRequest {
            file_path: path.to_owned(),
            offset,
            limit,
        },
    ) {
        ReadOutput::Text(out) => out,
        ReadOutput::Image { .. } => panic!("unexpected image"),
    }
}

fn do_edit(t: &TestEngine, conv: &str, path: &str, old: &str, new: &str, all: bool) -> ToolOutput {
    edit(
        &t.engine,
        conv,
        EditRequest {
            file_path: path.to_owned(),
            old_string: old.to_owned(),
            new_string: new.to_owned(),
            replace_all: all,
        },
    )
}

fn do_write(t: &TestEngine, path: &str, content: &str) -> ToolOutput {
    write(
        &t.engine,
        C,
        WriteRequest {
            file_path: path.to_owned(),
            content: content.to_owned(),
        },
    )
}

fn p(t: &TestEngine, name: &str) -> String {
    t.path(name).to_string_lossy().into_owned()
}

#[test]
fn read_numbers_lines_like_cat_n() {
    let t = engine();
    std::fs::write(t.path("a.txt"), "alpha\n\tbeta\ngamma\n").unwrap();
    let out = read_text(&t, &p(&t, "a.txt"), None, None);
    assert!(!out.is_error);
    assert_eq!(out.text, "     1\talpha\n     2\t\tbeta\n     3\tgamma");
    let part = read_text(&t, &p(&t, "a.txt"), Some(2.0), Some(1.0));
    assert_eq!(part.text, "     2\t\tbeta");
}

#[test]
fn read_reports_missing_empty_short_and_directories() {
    let t = engine();
    let missing = read_text(&t, &p(&t, "nope.txt"), None, None);
    assert!(missing.is_error);
    assert!(missing.text.starts_with("File does not exist."));
    assert!(missing.text.contains(&t.work().display().to_string()));

    std::fs::write(t.path("empty.txt"), "").unwrap();
    let empty = read_text(&t, &p(&t, "empty.txt"), None, None);
    assert!(
        !empty.is_error
            && empty
                .text
                .contains("the file exists but the contents are empty")
    );

    std::fs::write(t.path("two.txt"), "1\n2\n").unwrap();
    let past = read_text(&t, &p(&t, "two.txt"), Some(10.0), None);
    assert!(
        past.text.contains("shorter than the provided offset (10)")
            && past.text.contains("2 lines")
    );

    let dir = read_text(&t, &p(&t, ""), None, None);
    assert!(dir.is_error && dir.text.starts_with("EISDIR"));
}

#[test]
fn read_relative_paths_use_the_conversation_directory() {
    let t = engine();
    std::fs::write(t.path("rel.txt"), "hi\n").unwrap();
    assert_eq!(read_text(&t, "rel.txt", None, None).text, "     1\thi");
}

#[test]
fn read_returns_images_and_refuses_binaries() {
    let t = engine();
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    std::fs::write(t.path("pic.png"), png).unwrap();
    match read(
        &t.engine,
        C,
        ReadRequest {
            file_path: p(&t, "pic.png"),
            offset: None,
            limit: None,
        },
    ) {
        ReadOutput::Image { mime, base64 } => {
            assert_eq!(mime, "image/png");
            assert!(!base64.is_empty());
        }
        other => panic!("{other:?}"),
    }
    std::fs::write(t.path("x.zip"), b"PK\x03\x04").unwrap();
    assert!(read_text(&t, &p(&t, "x.zip"), None, None).is_error);
    std::fs::write(t.path("blob.dat"), b"abc\0def").unwrap();
    assert!(read_text(&t, &p(&t, "blob.dat"), None, None).is_error);
}

#[test]
fn read_limits_long_lines_and_large_files() {
    let t = engine();
    std::fs::write(t.path("long.txt"), format!("{}\n", "x".repeat(3000))).unwrap();
    let out = read_text(&t, &p(&t, "long.txt"), None, None);
    assert!(out.text.ends_with("... (line truncated)"));

    std::fs::write(t.path("huge.txt"), "y".repeat(300 * 1024)).unwrap();
    let huge = read_text(&t, &p(&t, "huge.txt"), None, None);
    assert!(huge.is_error && huge.text.contains("exceeds maximum allowed size"));

    // ~150 KB of short lines: whole-file read is a PARTIAL view that does not count.
    let lines: String = (0..1800)
        .map(|i| format!("line {i} {}\n", "z".repeat(70)))
        .collect();
    std::fs::write(t.path("big.txt"), &lines).unwrap();
    let partial = read_text(&t, &p(&t, "big.txt"), None, None);
    assert!(!partial.is_error && partial.text.contains("PARTIAL view"));
    let blocked = do_edit(&t, C, &p(&t, "big.txt"), "line 5 ", "LINE 5 ", false);
    assert_eq!(blocked.text, NOT_READ);
    // Reading with an explicit range counts.
    read_text(&t, &p(&t, "big.txt"), Some(1.0), Some(10.0));
    assert!(!do_edit(&t, C, &p(&t, "big.txt"), "line 5 ", "LINE 5 ", false).is_error);
}

#[test]
fn edit_requires_a_read_in_the_same_conversation() {
    let t = engine();
    std::fs::write(t.path("f.txt"), "hello world\n").unwrap();
    let out = do_edit(&t, C, &p(&t, "f.txt"), "world", "there", false);
    assert_eq!(out, ToolOutput::error(NOT_READ));
    read_text(&t, &p(&t, "f.txt"), None, None);
    let other_conversation = do_edit(&t, "other", &p(&t, "f.txt"), "world", "there", false);
    assert_eq!(other_conversation.text, NOT_READ);
    let ok = do_edit(&t, C, &p(&t, "f.txt"), "world", "there", false);
    assert!(!ok.is_error, "{}", ok.text);
    assert!(
        ok.text
            .starts_with(&format!("The file {} has been updated.", p(&t, "f.txt")))
    );
    assert!(ok.text.contains("     1\thello there"));
    assert!(
        ok.text.ends_with("     1\thello there"),
        "no phantom line after the last newline: {}",
        ok.text
    );
    assert_eq!(
        std::fs::read_to_string(t.path("f.txt")).unwrap(),
        "hello there\n"
    );
    // Its own edit keeps the read valid for the next edit.
    assert!(!do_edit(&t, C, &p(&t, "f.txt"), "there", "again", false).is_error);
}

#[test]
fn edit_not_found_and_non_unique_errors_match_claude_code() {
    let t = engine();
    std::fs::write(t.path("g.txt"), "a = 1\na = 1\nb = 2\n").unwrap();
    read_text(&t, &p(&t, "g.txt"), None, None);
    let missing = do_edit(&t, C, &p(&t, "g.txt"), "c = 3", "c = 4", false);
    assert_eq!(
        missing,
        ToolOutput::error("String to replace not found in file.\nString: c = 3")
    );
    let dup = do_edit(&t, C, &p(&t, "g.txt"), "a = 1", "a = 9", false);
    assert_eq!(
        dup,
        ToolOutput::error(
            "Found 2 matches of the string to replace, but replace_all is false. To replace all occurrences, set replace_all to true. To replace only one occurrence, please provide more context to uniquely identify the instance.\nString: a = 1"
        )
    );
    assert_eq!(
        std::fs::read_to_string(t.path("g.txt")).unwrap(),
        "a = 1\na = 1\nb = 2\n"
    );
    let all = do_edit(&t, C, &p(&t, "g.txt"), "a = 1", "a = 9", true);
    assert!(
        all.text
            .contains("All occurrences of 'a = 1' were successfully replaced with 'a = 9'")
    );
    assert_eq!(
        std::fs::read_to_string(t.path("g.txt")).unwrap(),
        "a = 9\na = 9\nb = 2\n"
    );
    let same = do_edit(&t, C, &p(&t, "g.txt"), "b = 2", "b = 2", false);
    assert_eq!(
        same.text,
        "No changes to make: old_string and new_string are exactly the same."
    );
}

#[test]
fn edit_after_outside_change_still_needs_a_matching_string() {
    let t = engine();
    std::fs::write(t.path("h.txt"), "one\ntwo\n").unwrap();
    read_text(&t, &p(&t, "h.txt"), None, None);
    std::fs::write(t.path("h.txt"), "one\ntwo\nthree\n").unwrap();
    let stale = do_edit(&t, C, &p(&t, "h.txt"), "four", "4", false);
    assert_eq!(stale.text, MODIFIED_SINCE_READ);
    let ok = do_edit(&t, C, &p(&t, "h.txt"), "two", "2", false);
    assert!(!ok.is_error && ok.text.contains("had other changes on disk"));
    assert_eq!(
        std::fs::read_to_string(t.path("h.txt")).unwrap(),
        "one\n2\nthree\n"
    );
}

#[test]
fn edit_creates_files_with_empty_old_string_and_handles_crlf() {
    let t = engine();
    let new = do_edit(&t, C, &p(&t, "sub/new.txt"), "", "fresh\n", false);
    assert_eq!(
        new.text,
        format!("File created successfully at: {}", p(&t, "sub/new.txt"))
    );
    let again = do_edit(&t, C, &p(&t, "sub/new.txt"), "", "x", false);
    assert_eq!(again.text, "Cannot create new file - file already exists.");
    let nope = do_edit(&t, C, &p(&t, "missing.txt"), "a", "b", false);
    assert!(nope.text.starts_with("File does not exist."));

    std::fs::write(t.path("win.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
    read_text(&t, &p(&t, "win.txt"), None, None);
    let ok = do_edit(&t, C, &p(&t, "win.txt"), "one\ntwo", "uno\ndos", false);
    assert!(!ok.is_error, "{}", ok.text);
    assert_eq!(
        std::fs::read_to_string(t.path("win.txt")).unwrap(),
        "uno\r\ndos\r\nthree\r\n"
    );
}

#[test]
fn write_creates_and_overwrites_only_after_read() {
    let t = engine();
    let created = do_write(&t, &p(&t, "deep/dir/w.txt"), "v1\n");
    assert_eq!(
        created.text,
        format!("File created successfully at: {}", p(&t, "deep/dir/w.txt"))
    );

    std::fs::write(t.path("existing.txt"), "old\n").unwrap();
    assert_eq!(do_write(&t, &p(&t, "existing.txt"), "new\n").text, NOT_READ);
    read_text(&t, &p(&t, "existing.txt"), None, None);
    std::fs::write(t.path("existing.txt"), "changed elsewhere\n").unwrap();
    assert_eq!(
        do_write(&t, &p(&t, "existing.txt"), "new\n").text,
        MODIFIED_SINCE_READ
    );
    read_text(&t, &p(&t, "existing.txt"), None, None);
    let ok = do_write(&t, &p(&t, "existing.txt"), "new\n");
    assert_eq!(
        ok.text,
        format!(
            "The file {} has been updated successfully.",
            p(&t, "existing.txt")
        )
    );
    assert_eq!(
        std::fs::read_to_string(t.path("existing.txt")).unwrap(),
        "new\n"
    );
    // A file it created itself can be rewritten without another read.
    assert!(!do_write(&t, &p(&t, "deep/dir/w.txt"), "v2\n").is_error);
}

#[test]
fn edits_and_writes_are_recorded_with_diffs() {
    let t = engine();
    std::fs::write(t.path("d.txt"), "keep\nold\n").unwrap();
    read_text(&t, &p(&t, "d.txt"), None, None);
    do_edit(&t, C, &p(&t, "d.txt"), "old", "new", false);
    do_edit(&t, C, &p(&t, "d.txt"), "zzz", "y", false);
    let list = t.history.list(&Default::default()).unwrap();
    let tools: Vec<(&str, Status)> = list.iter().map(|i| (i.tool.as_str(), i.status)).collect();
    assert_eq!(
        tools,
        [
            ("Edit", Status::Error),
            ("Edit", Status::Ok),
            ("Read", Status::Ok)
        ]
    );
    let diff = list[1].diff.as_deref().unwrap();
    assert!(diff.contains("-old") && diff.contains("+new"), "{diff}");
    assert_eq!(list[1].conversation, C);
}
