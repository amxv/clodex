//! Read, Edit and Write, with Claude Code's messages and read-before-edit rules.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::json;

use super::bash::ToolOutput;
use super::text::{number_lines, take_chars, unified_diff};
use super::{Engine, ReadStamp, hash_bytes};
use crate::events::Status;

pub const DEFAULT_READ_LINES: usize = 2000;
pub const MAX_LINE_CHARS: usize = 2000;
/// About 25,000 tokens, Claude Code's default per-Read limit.
pub const MAX_READ_CHARS: usize = 100_000;
/// A whole-file read (no offset/limit) is refused above this size.
pub const MAX_WHOLE_FILE_BYTES: u64 = 256 * 1024;
/// Images are returned as image content up to this size.
pub const MAX_IMAGE_BYTES: u64 = 3_750_000;

pub const NOT_READ: &str = "File has not been read yet. Read it first before writing to it.";
pub const MODIFIED_SINCE_READ: &str = "File has been modified since read, either by the user or by a linter. Read it again before attempting to write it.";

/// Result of Read: text, or an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOutput {
    Text(ToolOutput),
    Image { mime: &'static str, base64: String },
}

pub struct ReadRequest {
    pub file_path: String,
    pub offset: Option<f64>,
    pub limit: Option<f64>,
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

const BINARY_EXTENSIONS: &[&str] = &[
    "zip", "gz", "tgz", "bz2", "xz", "7z", "rar", "tar", "jar", "war", "exe", "dll", "so", "dylib",
    "o", "a", "lib", "bin", "class", "pyc", "wasm", "xlsx", "xls", "docx", "doc", "pptx", "ppt",
    "parquet", "heic", "ico", "bmp", "tiff", "mp3", "mp4", "mov", "avi", "mkv", "wav", "flac",
    "ogg", "woff", "woff2", "ttf", "otf", "sqlite", "sqlite3", "db", "dmg", "iso", "pdf",
];

fn binary_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    BINARY_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

fn missing_file_message(engine: &Engine, conversation: &str) -> String {
    format!(
        "File does not exist. Note: your current working directory is {}.",
        engine.cwd(conversation).display()
    )
}

/// Decode file bytes as text (UTF-8, BOM stripped, invalid bytes shown as U+FFFD).
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

fn positive(value: Option<f64>) -> Option<usize> {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as usize)
}

pub fn read(engine: &Arc<Engine>, conversation: &str, req: ReadRequest) -> ReadOutput {
    let path = engine.resolve_path(conversation, &req.file_path);
    let handle = engine.recorder.begin(
        conversation,
        "Read",
        &path.to_string_lossy(),
        None,
        &json!({"file_path": req.file_path, "offset": req.offset, "limit": req.limit}),
        None,
    );
    let out = read_inner(engine, conversation, &path, &req);
    match &out {
        ReadOutput::Text(text) => {
            let status = if text.is_error {
                Status::Error
            } else {
                Status::Ok
            };
            let summary = if text.is_error {
                text.text.clone()
            } else {
                format!("{} lines", text.text.lines().count())
            };
            handle.finish(status, Some(summary), |_| {});
        }
        ReadOutput::Image { mime, base64 } => {
            handle.finish(
                Status::Ok,
                Some(format!("{mime} image, {} base64 characters", base64.len())),
                |_| {},
            );
        }
    }
    out
}

fn read_inner(engine: &Engine, conversation: &str, path: &Path, req: &ReadRequest) -> ReadOutput {
    let text_err = |m: String| ReadOutput::Text(ToolOutput::error(m));
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return text_err(missing_file_message(engine, conversation));
        }
        Err(e) => return text_err(format!("Error reading {}: {e}", path.display())),
    };
    if meta.is_dir() {
        return text_err(format!(
            "EISDIR: illegal operation on a directory, read '{}'. Read only reads files; list a directory with Bash (ls).",
            path.display()
        ));
    }
    if let Some(mime) = image_mime(path) {
        if meta.len() > MAX_IMAGE_BYTES {
            return text_err(format!(
                "Image is too large to read ({} bytes; limit {MAX_IMAGE_BYTES}). Make a smaller copy with Bash (e.g. `sips -Z 1600` on macOS or ImageMagick `magick in.png -resize 1600x1600 out.png`) and read that.",
                meta.len()
            ));
        }
        return match std::fs::read(path) {
            Ok(bytes) => ReadOutput::Image {
                mime,
                base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            },
            Err(e) => text_err(format!("Error reading {}: {e}", path.display())),
        };
    }
    if let Some(ext) = binary_extension(path) {
        let hint = if ext == "pdf" {
            "Use Bash to extract text, e.g. `pdftotext file.pdf -`."
        } else {
            "Use a Bash command or script that understands the format."
        };
        return text_err(format!(
            "This tool cannot read binary files. The file appears to be a binary .{ext} file. {hint}"
        ));
    }
    let explicit_range = req.offset.is_some() || req.limit.is_some();
    if !explicit_range && meta.len() > MAX_WHOLE_FILE_BYTES {
        return text_err(format!(
            "File content ({}KB) exceeds maximum allowed size ({}KB). Please use offset and limit parameters to read specific portions of the file, or use Bash (grep) to search for specific content.",
            meta.len() / 1024,
            MAX_WHOLE_FILE_BYTES / 1024
        ));
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return text_err(format!("Error reading {}: {e}", path.display())),
    };
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return text_err(
            "This tool cannot read binary files. The file contains NUL bytes; inspect it with Bash (e.g. `file`, `xxd | head`)."
                .to_owned(),
        );
    }
    let hash = hash_bytes(&bytes);
    let text = decode(&bytes);
    if text.is_empty() {
        engine.record_read(
            conversation,
            path,
            ReadStamp {
                hash,
                partial: false,
            },
        );
        return ReadOutput::Text(ToolOutput::ok(
            "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>",
        ));
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len();
    let start = positive(req.offset).unwrap_or(1).max(1);
    let limit = positive(req.limit)
        .filter(|l| *l > 0)
        .unwrap_or(DEFAULT_READ_LINES);
    if start > total {
        return ReadOutput::Text(ToolOutput::ok(format!(
            "<system-reminder>Warning: the file exists but is shorter than the provided offset ({start}). The file has {total} lines.</system-reminder>"
        )));
    }
    let end = (start - 1 + limit).min(total);
    let shown: Vec<String> = lines[start - 1..end]
        .iter()
        .map(|l| {
            let l = l.strip_suffix('\n').unwrap_or(l);
            let l = l.strip_suffix('\r').unwrap_or(l);
            if l.chars().count() > MAX_LINE_CHARS {
                format!("{}... (line truncated)", take_chars(l, MAX_LINE_CHARS))
            } else {
                l.to_owned()
            }
        })
        .collect();
    let mut body = number_lines(shown.iter().map(String::as_str), start);
    let mut partial = false;
    if body.chars().count() > MAX_READ_CHARS {
        if explicit_range {
            return text_err(format!(
                "File content in the requested range exceeds the maximum allowed size ({MAX_READ_CHARS} characters). Please use a smaller limit, or use Bash (grep) to search for specific content."
            ));
        }
        // Whole-file read over the limit: return the first page, marked partial.
        let mut fitted = 0;
        let mut size = 0;
        for line in &shown {
            size += line.chars().count() + 8;
            if size > MAX_READ_CHARS {
                break;
            }
            fitted += 1;
        }
        body = number_lines(shown[..fitted].iter().map(String::as_str), start);
        body.push_str(&format!(
            "\n\n<system-reminder>PARTIAL view: showed lines {start}-{} of {total}. This read does not count as reading the whole file; use offset and limit to read the rest before editing.</system-reminder>",
            start + fitted - 1
        ));
        partial = true;
    } else if !explicit_range && end < total {
        body.push_str(&format!(
            "\n\n<system-reminder>Showing lines {start}-{end} of {total}. Use offset and limit to read more.</system-reminder>"
        ));
    }
    let previous = engine.read_stamp(conversation, path);
    let partial = partial
        && previous
            .as_ref()
            .is_none_or(|p| p.partial || p.hash != hash);
    engine.record_read(conversation, path, ReadStamp { hash, partial });
    ReadOutput::Text(ToolOutput::ok(body))
}

pub struct EditRequest {
    pub file_path: String,
    pub old_string: String,
    pub new_string: String,
    pub replace_all: bool,
}

pub fn edit(engine: &Arc<Engine>, conversation: &str, req: EditRequest) -> ToolOutput {
    let path = engine.resolve_path(conversation, &req.file_path);
    let handle = engine.recorder.begin(
        conversation,
        "Edit",
        &path.to_string_lossy(),
        None,
        &json!({
            "file_path": req.file_path, "old_string": req.old_string,
            "new_string": req.new_string, "replace_all": req.replace_all,
        }),
        None,
    );
    let (out, diff) = match edit_inner(engine, conversation, &path, &req) {
        Ok((out, diff)) => (out, diff),
        Err(message) => (ToolOutput::error(message), None),
    };
    let status = if out.is_error {
        Status::Error
    } else {
        Status::Ok
    };
    handle.finish(status, Some(out.text.clone()), |inv| inv.diff = diff);
    out
}

fn edit_inner(
    engine: &Engine,
    conversation: &str,
    path: &Path,
    req: &EditRequest,
) -> Result<(ToolOutput, Option<String>), String> {
    if req.old_string == req.new_string {
        return Err(
            "No changes to make: old_string and new_string are exactly the same.".to_owned(),
        );
    }
    let display = path.display().to_string();
    if !path.exists() {
        if req.old_string.is_empty() {
            write_file(path, &req.new_string)?;
            engine.record_read(conversation, path, stamp_of(&req.new_string));
            let diff = unified_diff(&display, "", &req.new_string);
            return Ok((
                ToolOutput::ok(format!("File created successfully at: {display}")),
                Some(diff),
            ));
        }
        return Err(missing_file_message(engine, conversation));
    }
    if path.is_dir() {
        return Err(format!("EISDIR: {display} is a directory, not a file."));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Error reading {display}: {e}"))?;
    let current_hash = hash_bytes(&bytes);
    let Ok(original) = String::from_utf8(bytes) else {
        return Err(format!(
            "{display} is not valid UTF-8 text, so Edit cannot change it safely. Use Write to replace the whole file, or a Bash command."
        ));
    };
    if req.old_string.is_empty() {
        if original.trim().is_empty() {
            write_file(path, &req.new_string)?;
            engine.record_read(conversation, path, stamp_of(&req.new_string));
            let diff = unified_diff(&display, &original, &req.new_string);
            return Ok((
                ToolOutput::ok(format!("The file {display} has been updated successfully.")),
                Some(diff),
            ));
        }
        return Err("Cannot create new file - file already exists.".to_owned());
    }
    let stamp = match engine.read_stamp(conversation, path) {
        Some(stamp) if !stamp.partial => stamp,
        _ => return Err(NOT_READ.to_owned()),
    };
    let changed_since_read = stamp.hash != current_hash;

    // Files with CRLF line endings: match an LF old_string against CRLF text.
    let (old, new) = if !original.contains(&req.old_string)
        && original.contains("\r\n")
        && req.old_string.contains('\n')
    {
        (
            req.old_string.replace("\r\n", "\n").replace('\n', "\r\n"),
            req.new_string.replace("\r\n", "\n").replace('\n', "\r\n"),
        )
    } else {
        (req.old_string.clone(), req.new_string.clone())
    };
    let matches = original.matches(old.as_str()).count();
    if matches == 0 {
        if changed_since_read {
            return Err(MODIFIED_SINCE_READ.to_owned());
        }
        return Err(format!(
            "String to replace not found in file.\nString: {}",
            req.old_string
        ));
    }
    if matches > 1 && !req.replace_all {
        return Err(format!(
            "Found {matches} matches of the string to replace, but replace_all is false. To replace all occurrences, set replace_all to true. To replace only one occurrence, please provide more context to uniquely identify the instance.\nString: {}",
            req.old_string
        ));
    }
    let first_at = original.find(old.as_str()).unwrap_or(0);
    let updated = if req.replace_all {
        original.replace(old.as_str(), new.as_str())
    } else {
        original.replacen(old.as_str(), new.as_str(), 1)
    };
    write_file(path, &updated)?;
    engine.record_read(conversation, path, stamp_of(&updated));
    let diff = unified_diff(&display, &original, &updated);
    let mut text = if req.replace_all {
        format!(
            "The file {display} has been updated. All occurrences of '{}' were successfully replaced with '{}'.",
            req.old_string, req.new_string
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
    Ok((ToolOutput::ok(text), Some(diff)))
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

pub struct WriteRequest {
    pub file_path: String,
    pub content: String,
}

pub fn write(engine: &Arc<Engine>, conversation: &str, req: WriteRequest) -> ToolOutput {
    let path = engine.resolve_path(conversation, &req.file_path);
    let handle = engine.recorder.begin(
        conversation,
        "Write",
        &path.to_string_lossy(),
        None,
        &json!({"file_path": req.file_path, "content": req.content}),
        None,
    );
    let (out, diff) = match write_inner(engine, conversation, &path, &req) {
        Ok(pair) => pair,
        Err(message) => (ToolOutput::error(message), None),
    };
    let status = if out.is_error {
        Status::Error
    } else {
        Status::Ok
    };
    handle.finish(status, Some(out.text.clone()), |inv| inv.diff = diff);
    out
}

fn write_inner(
    engine: &Engine,
    conversation: &str,
    path: &Path,
    req: &WriteRequest,
) -> Result<(ToolOutput, Option<String>), String> {
    let display = path.display().to_string();
    if path.is_dir() {
        return Err(format!("EISDIR: {display} is a directory, not a file."));
    }
    if !path.exists() {
        write_file(path, &req.content)?;
        engine.record_read(conversation, path, stamp_of(&req.content));
        return Ok((
            ToolOutput::ok(format!("File created successfully at: {display}")),
            Some(unified_diff(&display, "", &req.content)),
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Error reading {display}: {e}"))?;
    let stamp = match engine.read_stamp(conversation, path) {
        Some(stamp) if !stamp.partial => stamp,
        _ => return Err(NOT_READ.to_owned()),
    };
    if stamp.hash != hash_bytes(&bytes) {
        return Err(MODIFIED_SINCE_READ.to_owned());
    }
    let old = String::from_utf8(bytes);
    if old.is_err() && req.content.contains('\u{FFFD}') {
        return Err("The new content contains U+FFFD replacement characters from reading a non-UTF-8 file; writing it would corrupt the file. Write the intended text instead.".to_owned());
    }
    write_file(path, &req.content)?;
    engine.record_read(conversation, path, stamp_of(&req.content));
    let diff = old
        .ok()
        .map(|old| unified_diff(&display, &old, &req.content));
    Ok((
        ToolOutput::ok(format!("The file {display} has been updated successfully.")),
        diff,
    ))
}

fn stamp_of(content: &str) -> ReadStamp {
    ReadStamp {
        hash: hash_bytes(content.as_bytes()),
        partial: false,
    }
}

/// Write in place (like Claude Code), so symlinks, hard links, ownership and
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
