//! Read, Edit and Write as a caller uses them: results, diffs and stamps.

use std::path::{Path, PathBuf};

use agent_tools::{
    Change, Edit, MODIFIED_SINCE_READ, NOT_READ, ReadLog, ReadOutput, ReadRange, ToolOutput, edit,
    read, write,
};

/// A folder, and one conversation's log.
struct Conversation {
    folder: tempfile::TempDir,
    log: ReadLog,
}

impl Conversation {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            log: ReadLog::default(),
        }
    }

    fn cwd(&self) -> &Path {
        self.folder.path()
    }

    /// A file with this content.
    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.cwd().join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    fn read_range(&mut self, path: &Path, range: ReadRange) -> ToolOutput {
        let result = read(path, self.cwd(), range);
        self.log.record(path, result.stamp);
        match result.output {
            ReadOutput::Text(out) => out,
            ReadOutput::Image { .. } => panic!("unexpected image"),
        }
    }

    fn read(&mut self, path: &Path) -> ToolOutput {
        self.read_range(path, ReadRange::default())
    }

    fn edit(&mut self, path: &Path, old_string: &str, new_string: &str) -> Change {
        let change = Edit {
            old_string,
            new_string,
            replace_all: false,
        };
        let change = edit(path, self.cwd(), self.log.seen(path), change);
        self.log.record(path, change.stamp);
        change
    }

    fn write(&mut self, path: &Path, content: &str) -> Change {
        let change = write(path, self.log.seen(path), content);
        self.log.record(path, change.stamp);
        change
    }
}

fn content(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The refusal, after checking that it reports no change.
fn refused(change: Change) -> String {
    assert!(change.output.is_error, "{change:?}");
    assert_eq!((change.diff, change.stamp), (None, None));
    change.output.text
}

/// More than one Read shows, in a file small enough to be read whole.
fn long_text() -> String {
    (0..1800)
        .map(|i| format!("line {i} {}\n", "z".repeat(70)))
        .collect()
}

#[test]
fn read_numbers_lines_and_stamps_what_it_saw() {
    let mut c = Conversation::new();
    let path = c.file("a.txt", "alpha\n\tbeta\ngamma\n");
    assert_eq!(
        c.read(&path),
        ToolOutput::ok("     1\talpha\n     2\t\tbeta\n     3\tgamma")
    );
    assert!(c.log.seen(&path).is_some_and(|stamp| !stamp.partial));
    let range = ReadRange {
        offset: Some(2.0),
        limit: Some(1.0),
    };
    assert_eq!(c.read_range(&path, range), ToolOutput::ok("     2\t\tbeta"));
}

#[test]
fn a_failed_read_leaves_no_stamp_and_names_the_working_directory() {
    let mut c = Conversation::new();
    let missing = c.cwd().join("none.txt");
    let out = c.read(&missing);
    assert_eq!(
        out,
        ToolOutput::error(format!(
            "File does not exist. Note: your current working directory is {}.",
            c.cwd().display()
        ))
    );
    let binary = c.file("blob.dat", b"abc\0def");
    assert!(c.read(&binary).is_error);
    assert_eq!((c.log.seen(&missing), c.log.seen(&binary)), (None, None));
}

#[test]
fn read_returns_images() {
    let c = Conversation::new();
    let path = c.file("pic.png", [0x89, b'P', b'N', b'G']);
    let result = read(&path, c.cwd(), ReadRange::default());
    assert_eq!(result.stamp, None);
    assert_eq!(
        result.output,
        ReadOutput::Image {
            mime: "image/png",
            base64: "iVBORw==".to_owned()
        }
    );
}

#[test]
fn edit_needs_a_read_and_returns_the_diff() {
    let mut c = Conversation::new();
    let path = c.file("f.txt", "keep\nold\n");
    assert_eq!(refused(c.edit(&path, "old", "new")), NOT_READ);
    c.read(&path);
    let change = c.edit(&path, "old", "new");
    assert!(!change.output.is_error, "{change:?}");
    let diff = change.diff.unwrap();
    assert!(diff.contains("-old") && diff.contains("+new"), "{diff}");
    assert_eq!(content(&path), "keep\nnew\n");
    // Its own edit counts as having seen the file.
    assert!(!c.edit(&path, "new", "newer").output.is_error);
}

#[test]
fn write_creates_files_and_missing_folders() {
    let mut c = Conversation::new();
    let path = c.cwd().join("some").join("folder").join("new.txt");
    let change = c.write(&path, "one\n");
    assert_eq!(
        change.output,
        ToolOutput::ok(format!("File created successfully at: {}", path.display()))
    );
    assert!(change.diff.unwrap().contains("+one"));
    assert_eq!(content(&path), "one\n");
    // The caller wrote it, so it may edit or replace it without a read.
    assert!(!c.edit(&path, "one", "two").output.is_error);
    assert!(!c.write(&path, "three\n").output.is_error);
    assert_eq!(content(&path), "three\n");
}

#[test]
fn write_replaces_only_a_file_that_was_read() {
    let mut c = Conversation::new();
    let path = c.file("f.txt", "one\ntwo\n");
    assert_eq!(refused(c.write(&path, "new\n")), NOT_READ);
    assert_eq!(content(&path), "one\ntwo\n");
    c.read(&path);
    let change = c.write(&path, "one\n2\n");
    assert_eq!(
        change.output,
        ToolOutput::ok(format!(
            "The file {} has been updated successfully.",
            path.display()
        ))
    );
    let diff = change.diff.unwrap();
    assert!(diff.contains("-two") && diff.contains("+2"), "{diff}");
    assert_eq!(content(&path), "one\n2\n");
}

#[test]
fn write_refuses_an_unread_file_even_when_it_is_empty() {
    let mut c = Conversation::new();
    let path = c.file("empty.txt", "");
    assert_eq!(refused(c.write(&path, "x")), NOT_READ);
    c.read(&path);
    assert!(!c.write(&path, "x").output.is_error);
}

#[test]
fn write_refuses_a_file_that_was_only_partly_shown() {
    let mut c = Conversation::new();
    let path = c.file("big.txt", long_text());
    assert!(c.read(&path).text.contains("PARTIAL view"));
    assert_eq!(refused(c.write(&path, "x")), NOT_READ);
    assert_eq!(content(&path), long_text());
}

#[test]
fn write_refuses_a_file_that_changed_since_it_was_read() {
    let mut c = Conversation::new();
    let path = c.file("f.txt", "one\n");
    c.read(&path);
    std::fs::write(&path, "someone else's\n").unwrap();
    assert_eq!(refused(c.write(&path, "mine\n")), MODIFIED_SINCE_READ);
    assert_eq!(content(&path), "someone else's\n");
    c.read(&path);
    assert!(!c.write(&path, "mine\n").output.is_error);
    // A file that is gone is created again.
    std::fs::remove_file(&path).unwrap();
    assert!(!c.write(&path, "again\n").output.is_error);
    assert_eq!(content(&path), "again\n");
}

#[test]
fn write_reports_folders_and_impossible_paths() {
    let mut c = Conversation::new();
    let folder = c.cwd().to_path_buf();
    assert!(refused(c.write(&folder, "x")).starts_with("EISDIR: "));
    let below_a_file = c.file("f.txt", "one\n").join("sub").join("new.txt");
    assert!(refused(c.write(&below_a_file, "x")).starts_with("Error "));
}

#[test]
fn write_keeps_content_exactly_and_handles_other_encodings() {
    let mut c = Conversation::new();
    let path = c.file("latin1.txt", b"caf\xe9\r\n");
    c.read(&path);
    let change = c.write(&path, "\u{feff}caf\u{e9}\r\nno newline at the end");
    assert!(!change.output.is_error, "{change:?}");
    assert_eq!(content(&path), "\u{feff}caf\u{e9}\r\nno newline at the end");
}

/// Written in place: a link stays a link, and permissions stay.
#[cfg(unix)]
#[test]
fn write_keeps_links_and_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let mut c = Conversation::new();
    let real = c.file("run.sh", "one\n");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).unwrap();
    let link = c.cwd().join("link.sh");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    c.read(&link);
    assert!(!c.write(&link, "two\n").output.is_error);
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(content(&real), "two\n");
    let mode = std::fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750);
}

/// Finding the smallest diff of so many scattered changes takes far longer
/// than the limit on any machine, so each diff must be the coarse one, which
/// also shows lines that stayed the same as removed and added again.
#[test]
fn no_change_waits_long_for_the_smallest_diff() {
    const LINES: usize = 40_000;
    let text = |word: &str| -> String {
        (0..LINES / 2)
            .map(|i| format!("{i} {word}\n{i} same\n"))
            .collect()
    };
    let coarse = |change: Change| {
        assert!(!change.output.is_error, "{}", change.output.text);
        let diff = change.diff.unwrap();
        assert!(diff.contains("\n-1 same\n"), "{}", &diff[..200]);
    };
    let mut c = Conversation::new();
    let path = c.file("long.txt", text("old"));
    let range = ReadRange {
        offset: Some(1.0),
        limit: Some(1.0),
    };
    c.read_range(&path, range);
    let everywhere = Edit {
        old_string: "old",
        new_string: "new",
        replace_all: true,
    };
    let edited = edit(&path, c.cwd(), c.log.seen(&path), everywhere);
    c.log.record(&path, edited.stamp);
    assert_eq!(content(&path), text("new"));
    coarse(edited);
    coarse(c.write(&path, &text("newer")));
}
