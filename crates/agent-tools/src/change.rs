//! What Edit and Write share: their result, their messages, and writing.

use std::path::Path;

use crate::ToolOutput;
use crate::read_log::ReadStamp;
use crate::text::unified_diff;

pub const NOT_READ: &str = "File has not been read yet. Read it first before writing to it.";
pub const MODIFIED_SINCE_READ: &str = "File has been modified since read, either by the user or by a linter. Read it again before attempting to write it.";

/// What Edit or Write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub output: ToolOutput,
    /// Unified diff of the change (bounded); `None` when nothing was written.
    pub diff: Option<String>,
    /// The file as it is now, for [`ReadLog::record`](crate::ReadLog::record);
    /// `None` when nothing was written.
    pub stamp: Option<ReadStamp>,
}

impl Change {
    pub(crate) fn from_result(result: Result<Self, String>) -> Self {
        result.unwrap_or_else(|message| Self {
            output: ToolOutput::error(message),
            diff: None,
            stamp: None,
        })
    }

    /// Write `new` to the file at `path`, which held `old`, and report it
    /// with `text`. Every change goes through here.
    pub(crate) fn apply(path: &Path, old: &str, new: &str, text: String) -> Result<Self, String> {
        write_file(path, new)?;
        Ok(Self {
            output: ToolOutput::ok(text),
            diff: Some(unified_diff(&path.display().to_string(), old, new)),
            stamp: Some(ReadStamp::whole(new.as_bytes())),
        })
    }
}

pub(crate) fn created(path: &Path) -> String {
    format!("File created successfully at: {}", path.display())
}

pub(crate) fn updated(path: &Path) -> String {
    format!("The file {} has been updated successfully.", path.display())
}

pub(crate) fn is_directory(path: &Path) -> String {
    format!("EISDIR: {} is a directory, not a file.", path.display())
}

/// Write a file in place (like Claude Code), so symlinks, hard links, ownership and
/// permissions of an existing file are kept. Parent directories are created.
fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Error creating {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("Error writing {}: {e}", path.display()))
}
