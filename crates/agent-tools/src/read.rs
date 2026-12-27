//! Read, with Claude Code's formats and limits.

use std::path::Path;

use base64::Engine as _;

use crate::ToolOutput;
use crate::read_log::{ReadStamp, hash_bytes};
use crate::text::{number_lines, take_chars};

pub const DEFAULT_READ_LINES: usize = 2000;
pub const MAX_LINE_CHARS: usize = 2000;
/// About 25,000 tokens, Claude Code's default per-Read limit.
pub const MAX_READ_CHARS: usize = 100_000;
/// A whole-file read (no offset/limit) is refused above this size.
pub const MAX_WHOLE_FILE_BYTES: u64 = 256 * 1024;
/// Images are returned as image content up to this size.
pub const MAX_IMAGE_BYTES: u64 = 3_750_000;

/// What Read shows: text, or an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOutput {
    Text(ToolOutput),
    Image { mime: &'static str, base64: String },
}

/// The lines to read. Numbers are as the agent sent them, so fractions and
/// negative ones are accepted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReadRange {
    /// First line, from 1.
    pub offset: Option<f64>,
    /// How many lines; [`DEFAULT_READ_LINES`] when missing.
    pub limit: Option<f64>,
}

/// What Read did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResult {
    pub output: ReadOutput,
    /// What was seen, for [`ReadLog::record`](crate::ReadLog::record); `None`
    /// when the call does not count as reading the file.
    pub stamp: Option<ReadStamp>,
}

impl ReadResult {
    fn text(text: String) -> Self {
        Self {
            output: ReadOutput::Text(ToolOutput::ok(text)),
            stamp: None,
        }
    }

    fn error(message: String) -> Self {
        Self {
            output: ReadOutput::Text(ToolOutput::error(message)),
            stamp: None,
        }
    }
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

pub(crate) fn missing_file_message(cwd: &Path) -> String {
    format!(
        "File does not exist. Note: your current working directory is {}.",
        cwd.display()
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

/// Read the file at `path`, a resolved path. `cwd` is only named in the
/// message about a missing file.
pub fn read(path: &Path, cwd: &Path, range: ReadRange) -> ReadResult {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ReadResult::error(missing_file_message(cwd));
        }
        Err(e) => return ReadResult::error(format!("Error reading {}: {e}", path.display())),
    };
    if meta.is_dir() {
        return ReadResult::error(format!(
            "EISDIR: illegal operation on a directory, read '{}'. Read only reads files; list a directory with Bash (ls).",
            path.display()
        ));
    }
    if let Some(mime) = image_mime(path) {
        if meta.len() > MAX_IMAGE_BYTES {
            return ReadResult::error(format!(
                "Image is too large to read ({} bytes; limit {MAX_IMAGE_BYTES}). Make a smaller copy with Bash (e.g. `sips -Z 1600` on macOS or ImageMagick `magick in.png -resize 1600x1600 out.png`) and read that.",
                meta.len()
            ));
        }
        return match std::fs::read(path) {
            Ok(bytes) => ReadResult {
                output: ReadOutput::Image {
                    mime,
                    base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
                stamp: None,
            },
            Err(e) => ReadResult::error(format!("Error reading {}: {e}", path.display())),
        };
    }
    if let Some(ext) = binary_extension(path) {
        let hint = if ext == "pdf" {
            "Use Bash to extract text, e.g. `pdftotext file.pdf -`."
        } else {
            "Use a Bash command or script that understands the format."
        };
        return ReadResult::error(format!(
            "This tool cannot read binary files. The file appears to be a binary .{ext} file. {hint}"
        ));
    }
    let explicit_range = range.offset.is_some() || range.limit.is_some();
    if !explicit_range && meta.len() > MAX_WHOLE_FILE_BYTES {
        return ReadResult::error(format!(
            "File content ({}KB) exceeds maximum allowed size ({}KB). Please use offset and limit parameters to read specific portions of the file, or use Bash (grep) to search for specific content.",
            meta.len() / 1024,
            MAX_WHOLE_FILE_BYTES / 1024
        ));
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return ReadResult::error(format!("Error reading {}: {e}", path.display())),
    };
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return ReadResult::error(
            "This tool cannot read binary files. The file contains NUL bytes; inspect it with Bash (e.g. `file`, `xxd | head`)."
                .to_owned(),
        );
    }
    let hash = hash_bytes(&bytes);
    let text = decode(&bytes);
    if text.is_empty() {
        return ReadResult {
            stamp: Some(ReadStamp {
                hash,
                partial: false,
            }),
            ..ReadResult::text(
                "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>"
                    .to_owned(),
            )
        };
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len();
    let start = positive(range.offset).unwrap_or(1).max(1);
    let limit = positive(range.limit)
        .filter(|l| *l > 0)
        .unwrap_or(DEFAULT_READ_LINES);
    if start > total {
        return ReadResult::text(format!(
            "<system-reminder>Warning: the file exists but is shorter than the provided offset ({start}). The file has {total} lines.</system-reminder>"
        ));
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
            return ReadResult::error(format!(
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
    ReadResult {
        stamp: Some(ReadStamp { hash, partial }),
        ..ReadResult::text(body)
    }
}
