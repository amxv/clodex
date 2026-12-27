//! Read and Edit calls: `agent_tools` does the work, and this adds the
//! conversation's working directory, what it has read, and the history.

use std::sync::Arc;

use agent_tools::{Edit, ReadOutput, ReadRange, ToolOutput};
use serde_json::json;

use super::Engine;
use crate::events::Status;

pub struct ReadRequest {
    pub file_path: String,
    pub offset: Option<f64>,
    pub limit: Option<f64>,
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
    let range = ReadRange {
        offset: req.offset,
        limit: req.limit,
    };
    let result = agent_tools::read(&path, &engine.cwd(conversation), range);
    engine.record_read(conversation, &path, result.stamp);
    let (status, summary) = match &result.output {
        ReadOutput::Text(text) if text.is_error => (Status::Error, text.text.clone()),
        ReadOutput::Text(text) => (Status::Ok, format!("{} lines", text.text.lines().count())),
        ReadOutput::Image { mime, base64 } => (
            Status::Ok,
            format!("{mime} image, {} base64 characters", base64.len()),
        ),
    };
    handle.finish(status, Some(summary), |_| {});
    result.output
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
    let change = agent_tools::edit(
        &path,
        &engine.cwd(conversation),
        engine.read_stamp(conversation, &path),
        Edit {
            old_string: &req.old_string,
            new_string: &req.new_string,
            replace_all: req.replace_all,
        },
    );
    engine.record_read(conversation, &path, change.stamp);
    let status = if change.output.is_error {
        Status::Error
    } else {
        Status::Ok
    };
    handle.finish(status, Some(change.output.text.clone()), |inv| {
        inv.diff = change.diff
    });
    change.output
}
