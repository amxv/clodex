//! Write: create a file, or replace one that was read.

use std::path::Path;

use crate::change::{Change, MODIFIED_SINCE_READ, NOT_READ, created, is_directory, updated};
use crate::read_log::{ReadStamp, hash_bytes};

/// Give the file at `path`, a resolved path, exactly `content`. Missing
/// folders are created. An existing file is only replaced when `seen`, what
/// [`ReadLog::seen`](crate::ReadLog::seen) has for it, is a read of the
/// content it still has: Write drops all of it, so the caller must know it.
pub fn write(path: &Path, seen: Option<ReadStamp>, content: &str) -> Change {
    Change::from_result(try_write(path, seen, content))
}

fn try_write(path: &Path, seen: Option<ReadStamp>, content: &str) -> Result<Change, String> {
    let read_error = |e: std::io::Error| format!("Error reading {}: {e}", path.display());
    if !path.try_exists().map_err(read_error)? {
        return Change::apply(path, "", content, created(path));
    }
    if path.is_dir() {
        return Err(is_directory(path));
    }
    let stamp = match seen {
        Some(stamp) if !stamp.partial => stamp,
        _ => return Err(NOT_READ.to_owned()),
    };
    let original = std::fs::read(path).map_err(read_error)?;
    if hash_bytes(&original) != stamp.hash {
        return Err(MODIFIED_SINCE_READ.to_owned());
    }
    // Only the diff needs text; what is not UTF-8 shows as U+FFFD in it.
    let original = String::from_utf8_lossy(&original);
    Change::apply(path, &original, content, updated(path))
}
