//! Write: create a file, or replace one that was read.

use std::path::Path;
use std::time::Duration;

use crate::change::{
    Change, MODIFIED_SINCE_READ, NOT_READ, created, is_directory, updated, write_file,
};
use crate::read_log::{ReadStamp, hash_bytes};
use crate::text::unified_diff_within;

/// Write can replace a whole long file, so its diff may not take forever.
const DIFF_TIME: Duration = Duration::from_millis(500);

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
        write_file(path, content)?;
        return Ok(Change::done(
            created(path),
            diff(path, "", content),
            content,
        ));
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
    write_file(path, content)?;
    let diff = diff(path, &original, content);
    Ok(Change::done(updated(path), diff, content))
}

fn diff(path: &Path, old: &str, new: &str) -> String {
    unified_diff_within(DIFF_TIME, &path.display().to_string(), old, new)
}
