//! Edit, with Claude Code's messages and read-before-edit rules.

use std::path::Path;

use crate::change::{
    Change, MODIFIED_SINCE_READ, NOT_READ, created, is_directory, updated, write_file,
};
use crate::read::missing_file_message;
use crate::read_log::{ReadStamp, hash_bytes};
use crate::text::{number_lines, unified_diff};

/// An exact string replacement. An empty `old_string` creates the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit<'a> {
    pub old_string: &'a str,
    pub new_string: &'a str,
    /// Replace every occurrence; otherwise `old_string` must be unique.
    pub replace_all: bool,
}

/// Change the file at `path`, a resolved path. `cwd` is only named in the
/// message about a missing file. `seen` is what
/// [`ReadLog::seen`](crate::ReadLog::seen) has for the file.
pub fn edit(path: &Path, cwd: &Path, seen: Option<ReadStamp>, edit: Edit<'_>) -> Change {
    Change::from_result(try_edit(path, cwd, seen, edit))
}

fn try_edit(
    path: &Path,
    cwd: &Path,
    seen: Option<ReadStamp>,
    edit: Edit<'_>,
) -> Result<Change, String> {
    if edit.old_string == edit.new_string {
        return Err(
            "No changes to make: old_string and new_string are exactly the same.".to_owned(),
        );
    }
    let display = path.display();
    if !path.exists() {
        if edit.old_string.is_empty() {
            return replace(path, "", edit.new_string, created(path));
        }
        return Err(missing_file_message(cwd));
    }
    if path.is_dir() {
        return Err(is_directory(path));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Error reading {display}: {e}"))?;
    let current_hash = hash_bytes(&bytes);
    let Ok(original) = String::from_utf8(bytes) else {
        return Err(format!(
            "{display} is not valid UTF-8 text, so Edit cannot change it safely. Use a Bash command to replace it."
        ));
    };
    if edit.old_string.is_empty() {
        if original.trim().is_empty() {
            return replace(path, &original, edit.new_string, updated(path));
        }
        return Err("Cannot create new file - file already exists.".to_owned());
    }
    let stamp = match seen {
        Some(stamp) if !stamp.partial => stamp,
        _ => return Err(NOT_READ.to_owned()),
    };
    let changed_since_read = stamp.hash != current_hash;

    // Files with CRLF line endings: match an LF old_string against CRLF text.
    let (old, new) = if !original.contains(edit.old_string)
        && original.contains("\r\n")
        && edit.old_string.contains('\n')
    {
        (
            edit.old_string.replace("\r\n", "\n").replace('\n', "\r\n"),
            edit.new_string.replace("\r\n", "\n").replace('\n', "\r\n"),
        )
    } else {
        (edit.old_string.to_owned(), edit.new_string.to_owned())
    };
    let matches = original.matches(old.as_str()).count();
    if matches == 0 {
        if changed_since_read {
            return Err(MODIFIED_SINCE_READ.to_owned());
        }
        return Err(format!(
            "String to replace not found in file.\nString: {}",
            edit.old_string
        ));
    }
    if matches > 1 && !edit.replace_all {
        return Err(format!(
            "Found {matches} matches of the string to replace, but replace_all is false. To replace all occurrences, set replace_all to true. To replace only one occurrence, please provide more context to uniquely identify the instance.\nString: {}",
            edit.old_string
        ));
    }
    let first_at = original.find(old.as_str()).unwrap_or(0);
    let updated = if edit.replace_all {
        original.replace(old.as_str(), new.as_str())
    } else {
        original.replacen(old.as_str(), new.as_str(), 1)
    };
    let mut text = if edit.replace_all {
        format!(
            "The file {display} has been updated. All occurrences of '{}' were successfully replaced with '{}'.",
            edit.old_string, edit.new_string
        )
    } else {
        format!(
            "The file {display} has been updated. Here's the result of running `cat -n` on a snippet of the edited file:\n{}",
            snippet(&updated, first_at, &new)
        )
    };
    if changed_since_read {
        text.push_str("\n\nNote: this file had other changes on disk since you last read it. Read it again before edits that depend on the surrounding content.");
    }
    replace(path, &original, &updated, text)
}

fn replace(path: &Path, old: &str, new: &str, text: String) -> Result<Change, String> {
    write_file(path, new)?;
    let diff = unified_diff(&path.display().to_string(), old, new);
    Ok(Change::done(text, diff, new))
}

/// A few numbered lines around the replacement.
fn snippet(updated: &str, byte_at: usize, new: &str) -> String {
    let start_line = updated[..byte_at.min(updated.len())].matches('\n').count();
    let new_lines = new.matches('\n').count() + 1;
    let from = start_line.saturating_sub(4);
    let to = start_line + new_lines + 4;
    let body = updated.strip_suffix('\n').unwrap_or(updated);
    let lines: Vec<&str> = body
        .split('\n')
        .skip(from)
        .take(to - from)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    number_lines(lines.into_iter(), from + 1)
}
