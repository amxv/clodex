//! The file tools an agent works with (Read, Edit and Write, with Claude
//! Code's messages and read-before-edit rules) and the shaping of command
//! output, for any program that offers them.
//!
//! The library keeps no state. A caller resolves the path itself, keeps one
//! [`ReadLog`] per conversation, and passes in what the log says about the
//! file; it gets back the result for the agent, what to add to the log, and
//! for a change also a diff:
//!
//! ```
//! use agent_tools::{Edit, ReadLog, ReadOutput, ReadRange, edit, read};
//!
//! # let folder = tempfile::tempdir().unwrap();
//! # let (cwd, path) = (folder.path(), folder.path().join("notes.txt"));
//! # std::fs::write(&path, "hello world\n").unwrap();
//! let mut log = ReadLog::default();
//!
//! let shown = read(&path, cwd, ReadRange::default());
//! log.record(&path, shown.stamp);
//! let ReadOutput::Text(text) = shown.output else { panic!("an image") };
//! assert_eq!(text.text, "     1\thello world");
//!
//! let change = Edit { old_string: "world", new_string: "there", replace_all: false };
//! let changed = edit(&path, cwd, log.seen(&path), change);
//! log.record(&path, changed.stamp);
//! assert!(!changed.output.is_error);
//! assert!(changed.diff.unwrap().contains("+hello there"));
//! ```
//!
//! Every function that touches files blocks, so async callers run it on a
//! thread where that is allowed.

#![forbid(unsafe_code)]

mod change;
mod edit;
mod output;
mod read;
mod read_log;
pub mod text;
mod write;

pub use change::{Change, MODIFIED_SINCE_READ, NOT_READ};
pub use edit::{Edit, edit};
pub use output::{CommandEnd, ToolOutput, clamp_timeout, collect_output, compose_result};
pub use read::{
    DEFAULT_READ_LINES, MAX_IMAGE_BYTES, MAX_LINE_CHARS, MAX_READ_CHARS, MAX_WHOLE_FILE_BYTES,
    ReadOutput, ReadRange, ReadResult, read,
};
pub use read_log::{ReadLog, ReadStamp};
pub use write::write;
