//! The Liveboard's read-only observer API (same contract as Zodex Local's,
//! so the ported Liveboard works unchanged): status, agents, timeline pages,
//! bounded command output, audit detail, live SSE events, and preferences.
//! Every route requires the Liveboard session cookie (see `liveboard`).

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_stream::StreamExt;

use crate::events::{EventKind, Invocation, LiveEvent, OutputChunk, Status};
use crate::history::Cursor;
use crate::liveboard::LiveboardState;
use crate::prefs::{PreferencesPatch, validate_agent_id};
use crate::presentation::{
    Diffs, LIVE_EVENT_VERSION, OBSERVER_API_VERSION, PRESENTATION_VERSION, capture_state, record,
};
use crate::tools::text::strip_ansi;

type ApiResult = Result<Response, Response>;

pub fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn internal(e: impl std::fmt::Display) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

fn authorize(state: &LiveboardState, headers: &HeaderMap) -> Result<(), Response> {
    if state.has_session(headers) {
        Ok(())
    } else {
        Err(error(
            StatusCode::UNAUTHORIZED,
            "not signed in; run `clodex watch`",
        ))
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(internal)?
        .map_err(internal)
}

fn runtime_id(state: &LiveboardState) -> String {
    state.engine.recorder.runtime_id.clone()
}

/// The freshest view of an invocation: in memory while running, else history.
fn freshest(state: &LiveboardState, inv: Invocation) -> Invocation {
    match state.engine.recorder.live(inv.seq) {
        Some(handle) => handle.snapshot(),
        None => inv,
    }
}

pub async fn status(State(state): State<Arc<LiveboardState>>, headers: HeaderMap) -> ApiResult {
    authorize(&state, &headers)?;
    let recorder = &state.engine.recorder;
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "api_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": recorder.runtime_id,
        "current_runtime_agent_count": recorder.agents().len(),
        "active_process_count": recorder.active_process_count(),
    }))
    .into_response())
}

pub async fn agents(State(state): State<Arc<LiveboardState>>, headers: HeaderMap) -> ApiResult {
    authorize(&state, &headers)?;
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "runtime_id": runtime_id(&state),
        "agents": state.engine.recorder.agents(),
    }))
    .into_response())
}

pub async fn agent(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authorize(&state, &headers)?;
    validate_agent_id(&id).map_err(|e| error(StatusCode::BAD_REQUEST, e.to_string()))?;
    let agent = match state.engine.recorder.agent(&id) {
        Some(agent) => serde_json::to_value(agent).map_err(internal)?,
        None => json!({
            "id": id, "first_seen_at_ms": 0, "last_seen_at_ms": 0,
            "seen_in_current_runtime": false, "active_process_count": 0, "workdirs": [],
        }),
    };
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "runtime_id": runtime_id(&state),
        "agent": agent,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct TimelineQuery {
    agent_id: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    before_ms: Option<i64>,
    recovery_since_ms: Option<i64>,
    diffs: Option<String>,
}

fn encode_cursor(mode: char, inv: &Invocation) -> String {
    format!("{mode}{}.{}", inv.started_at, inv.seq)
}

fn decode_cursor(mode: char, cursor: Option<&str>) -> Result<Option<Cursor>, Response> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let bad = || error(StatusCode::BAD_REQUEST, "invalid cursor for this query");
    let rest = cursor.strip_prefix(mode).ok_or_else(bad)?;
    let (at, seq) = rest.split_once('.').ok_or_else(bad)?;
    Ok(Some((
        at.parse().map_err(|_| bad())?,
        seq.parse().map_err(|_| bad())?,
    )))
}

pub async fn timeline(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Query(q): Query<TimelineQuery>,
) -> ApiResult {
    authorize(&state, &headers)?;
    if let Some(agent) = q.agent_id.as_deref() {
        validate_agent_id(agent).map_err(|e| error(StatusCode::BAD_REQUEST, e.to_string()))?;
    }
    if q.before_ms.is_some() && q.recovery_since_ms.is_some() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "before_ms and recovery_since_ms cannot be combined",
        ));
    }
    let limit = q.limit.unwrap_or(20);
    if limit == 0 || limit > 100 {
        return Err(error(StatusCode::BAD_REQUEST, "limit must be 1-100"));
    }
    let diffs = Diffs::parse(q.diffs.as_deref());
    let history = state
        .engine
        .recorder
        .history()
        .cloned()
        .ok_or_else(|| error(StatusCode::SERVICE_UNAVAILABLE, "history unavailable"))?;
    let agent = q.agent_id.clone();
    let (mode, list) = match q.recovery_since_ms {
        Some(since) => {
            let cursor = decode_cursor('r', q.cursor.as_deref())?;
            let list =
                blocking(move || history.agent_recovery(agent.as_deref(), since, cursor, limit))
                    .await?;
            ('r', list)
        }
        None => {
            let cursor = decode_cursor('h', q.cursor.as_deref())?;
            let before = q.before_ms.unwrap_or(i64::MAX);
            let list =
                blocking(move || history.agent_history(agent.as_deref(), before, cursor, limit))
                    .await?;
            ('h', list)
        }
    };
    let has_more = list.len() == limit;
    let next_cursor = if has_more {
        list.last().map(|inv| encode_cursor(mode, inv))
    } else {
        None
    };
    let records: Vec<Value> = list
        .into_iter()
        .map(|inv| record(&freshest(&state, inv), diffs))
        .collect();
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": runtime_id(&state),
        "records": records,
        "has_more": has_more,
        "next_cursor": next_cursor,
    }))
    .into_response())
}

async fn load(state: &LiveboardState, presentation_id: &str) -> Result<Invocation, Response> {
    if let Some(handle) = state.engine.recorder.live_by_id(presentation_id) {
        return Ok(handle.snapshot());
    }
    let history = state
        .engine
        .recorder
        .history()
        .cloned()
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown presentation"))?;
    let id = presentation_id.to_owned();
    blocking(move || history.get(&id))
        .await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown presentation"))
}

async fn load_seq(state: &LiveboardState, seq: i64) -> Result<Invocation, Response> {
    if let Some(handle) = state.engine.recorder.live(seq) {
        return Ok(handle.snapshot());
    }
    let history = state
        .engine
        .recorder
        .history()
        .cloned()
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown invocation"))?;
    blocking(move || history.get_by_seq(seq))
        .await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown invocation"))
}

pub async fn timeline_detail(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let inv = load(&state, &id).await?;
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": runtime_id(&state),
        "record": record(&inv, Diffs::Full),
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct DiffBatchQuery {
    presentation_ids: String,
}

pub async fn timeline_diffs(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Query(q): Query<DiffBatchQuery>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let ids: Vec<&str> = q
        .presentation_ids
        .split(',')
        .filter(|s| !s.is_empty())
        .collect();
    if ids.len() > 100 {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "at most 100 presentation ids",
        ));
    }
    let mut records = Vec::new();
    for id in ids {
        if let Ok(inv) = load(&state, id).await {
            records.push(record(&inv, Diffs::Full));
        }
    }
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": runtime_id(&state),
        "records": records,
    }))
    .into_response())
}

pub async fn timeline_checkpoints(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let inv = load(&state, &id).await?;
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": runtime_id(&state),
        "presentation_id": inv.id,
        "checkpoints": [{
            "invocation_id": inv.seq,
            "checkpoint_kind": "initial",
            "agent_id": inv.conversation,
            "started_at_ms": inv.started_at,
            "completed_at_ms": inv.finished_at,
            "status": inv.status.as_str(),
            "cross_agent": Value::Null,
            "evidence_state": if inv.status == Status::Interrupted { "incomplete" } else { "complete" },
            "capture_state": capture_state(&inv),
        }],
        "has_more": false,
        "next_cursor": Value::Null,
    }))
    .into_response())
}

async fn output_metadata_value(
    state: &LiveboardState,
    inv: &Invocation,
) -> Result<Value, Response> {
    let (count, size, first, last, incomplete) = match state.engine.recorder.live(inv.seq) {
        Some(handle) => handle.chunk_stats(),
        None => {
            let history = state.engine.recorder.history().cloned();
            let seq = inv.seq;
            match history {
                Some(history) => {
                    let stats = blocking(move || history.output_stats(seq)).await?;
                    (
                        stats.chunk_count,
                        stats.size_bytes,
                        stats.first,
                        stats.last,
                        inv.output_incomplete,
                    )
                }
                None => (0, 0, None, None, false),
            }
        }
    };
    let capture = capture_state(inv);
    Ok(json!({
        "available": count > 0,
        "chunk_count": count,
        "size_bytes": size,
        "capture_state": capture,
        "capture_reason": (incomplete && capture == "incomplete")
            .then_some("output larger than the history limit; the start is kept"),
        "first_cursor": first,
        "last_cursor": last,
    }))
}

pub async fn invocation_detail(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(seq): Path<i64>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let inv = load_seq(&state, seq).await?;
    let output = output_metadata_value(&state, &inv).await?;
    let failed = matches!(inv.status, Status::Error | Status::Killed);
    let target_agent = inv.extra["agent"].as_str().map(str::to_owned);
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "presentation_version": PRESENTATION_VERSION,
        "runtime_id": runtime_id(&state),
        "invocation": {
            "id": inv.seq,
            "correlation_id": inv.id,
            "agent_id": inv.conversation,
            "provider_kind": "claude.ai",
            "tool_name": inv.tool,
            "arguments": inv.input,
            "declared_workdir_exact": inv.cwd,
            "declared_workdir_normalized": inv.cwd,
            "is_new_workdir": false,
            "started_at_ms": inv.started_at,
            "completed_at_ms": inv.finished_at,
            "duration_ms": inv.finished_at.map(|f| f - inv.started_at),
            "outcome_kind": inv.status.as_str(),
            "result": if failed { Value::Null } else { json!(inv.result) },
            "error": if failed { json!(inv.result) } else { Value::Null },
            "evidence_state": if inv.status == Status::Interrupted { "incomplete" } else { "complete" },
            "evidence_reason": Value::Null,
            "capture_state": capture_state(&inv),
            "capture_reason": Value::Null,
            "target_session_handle": inv.task_id.clone().or_else(|| inv.extra["task_id"].as_str().map(str::to_owned)),
            "target_created_by_agent_id": target_agent,
            "cross_agent": inv.extra["agent"].as_str().map(|a| a != inv.conversation),
        },
        "output": output,
    }))
    .into_response())
}

pub async fn output_metadata(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(seq): Path<i64>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let inv = load_seq(&state, seq).await?;
    let output = output_metadata_value(&state, &inv).await?;
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "runtime_id": runtime_id(&state),
        "invocation_id": seq,
        "output": output,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct OutputQuery {
    cursor: Option<u64>,
    limit: Option<usize>,
    view: Option<String>,
}

pub async fn output(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Path(seq): Path<i64>,
    Query(q): Query<OutputQuery>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let view = q.view.unwrap_or_else(|| "display".into());
    if view != "display" && view != "raw" {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "view must be raw or display",
        ));
    }
    let limit = q.limit.unwrap_or(64);
    if limit == 0 || limit > 256 {
        return Err(error(StatusCode::BAD_REQUEST, "limit must be 1-256"));
    }
    let cursor = q.cursor.unwrap_or(0);
    let inv = load_seq(&state, seq).await?;
    let mut chunks: Vec<OutputChunk> = match state.engine.recorder.live(inv.seq) {
        Some(handle) => handle.chunks_from(cursor, limit + 1),
        None => match state.engine.recorder.history().cloned() {
            Some(history) => blocking(move || history.output_page(seq, cursor, limit + 1)).await?,
            None => Vec::new(),
        },
    };
    let next_cursor = (chunks.len() > limit).then(|| chunks[limit].sequence);
    chunks.truncate(limit);
    if view == "display" {
        for chunk in &mut chunks {
            chunk.text = strip_ansi(&chunk.text);
        }
    }
    Ok(Json(json!({
        "schema_version": OBSERVER_API_VERSION,
        "runtime_id": runtime_id(&state),
        "invocation_id": seq,
        "view": view,
        "chunks": chunks,
        "next_cursor": next_cursor,
        "display_state": "available",
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct EventsQuery {
    agent_id: Option<String>,
    output_agent_ids: Option<String>,
    diffs: Option<String>,
}

struct Subscription {
    focused: Option<String>,
    output_agents: HashSet<String>,
    diffs: Diffs,
}

impl Subscription {
    fn wants(&self, event: &LiveEvent) -> bool {
        if matches!(event.kind, EventKind::PreferencesChanged) {
            return true;
        }
        if let Some(focused) = &self.focused
            && event.agent.as_deref() != Some(focused.as_str())
        {
            return false;
        }
        match event.kind {
            EventKind::Output { .. } | EventKind::OutputComplete { .. } => {
                event.agent.as_ref().is_some_and(|a| {
                    self.output_agents.contains(a) || self.focused.as_ref() == Some(a)
                })
            }
            _ => true,
        }
    }
}

fn live_json(runtime: &str, event: &LiveEvent, diffs: Diffs) -> Value {
    let (invocation, presentation, payload) = match &event.kind {
        EventKind::AgentFirstSeen => (None, None, json!({})),
        EventKind::AgentWorkdirAdded { workdir } => (None, None, json!({ "workdir": workdir })),
        EventKind::InvocationStarted(inv) | EventKind::InvocationCompleted(inv) => (
            Some(inv.seq),
            Some(inv.id.clone()),
            json!({ "tool_name": inv.tool, "status": inv.status.as_str() }),
        ),
        EventKind::PresentationUpdated(inv) => (
            Some(inv.seq),
            Some(inv.id.clone()),
            json!({ "record": record(inv, diffs) }),
        ),
        EventKind::Output {
            invocation,
            presentation,
            chunks,
        } => (
            Some(*invocation),
            Some(presentation.clone()),
            json!({
                "chunks": chunks
                    .iter()
                    .map(|c| json!({ "sequence": c.sequence, "text": strip_ansi(&c.text) }))
                    .collect::<Vec<_>>(),
                "output_sequence": chunks.last().map(|c| c.sequence),
                "display_state": "available",
            }),
        ),
        EventKind::OutputComplete {
            invocation,
            presentation,
        } => (
            Some(*invocation),
            Some(presentation.clone()),
            json!({ "display_state": "available" }),
        ),
        EventKind::ProcessStarted { active } | EventKind::ProcessEnded { active } => {
            (None, None, json!({ "agent_active_process_count": active }))
        }
        EventKind::PreferencesChanged => (None, None, json!({})),
    };
    json!({
        "schema_version": LIVE_EVENT_VERSION,
        "runtime_id": runtime,
        "sequence": event.sequence,
        "emitted_at_ms": event.emitted_at_ms,
        "event_type": event.event_type(),
        "agent_id": event.agent,
        "invocation_id": invocation,
        "presentation_id": presentation,
        "presentation_revision": matches!(event.kind, EventKind::PresentationUpdated(_)).then_some(event.sequence),
        "payload": payload,
    })
}

pub async fn events(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> ApiResult {
    authorize(&state, &headers)?;
    let output_agents: HashSet<String> = q
        .output_agent_ids
        .as_deref()
        .unwrap_or("")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if output_agents.len() > 32 || output_agents.iter().any(|a| validate_agent_id(a).is_err()) {
        return Err(error(StatusCode::BAD_REQUEST, "invalid output_agent_ids"));
    }
    let sub = Subscription {
        focused: q.agent_id.filter(|a| !a.is_empty()),
        output_agents,
        diffs: Diffs::parse(q.diffs.as_deref()),
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<SseEvent>(512);
    let mut bus = state.engine.recorder.subscribe();
    let shutdown = state.shutdown.clone();
    let runtime = runtime_id(&state);
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tx.closed() => break,
                received = bus.recv() => match received {
                    Ok(event) => {
                        if !sub.wants(&event) {
                            continue;
                        }
                        SseEvent::default()
                            .id(event.sequence.to_string())
                            .event(event.event_type())
                            .data(live_json(&runtime, &event, sub.diffs).to_string())
                    }
                    // The viewer fell behind; it recovers from the timeline API.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        let gap = json!({
                            "schema_version": LIVE_EVENT_VERSION, "runtime_id": runtime,
                            "sequence": crate::duration::now_ms(), "emitted_at_ms": crate::duration::now_ms(),
                            "event_type": "gap", "agent_id": Value::Null, "invocation_id": Value::Null,
                            "presentation_id": Value::Null, "presentation_revision": Value::Null,
                            "payload": { "missed": missed },
                        });
                        SseEvent::default().event("gap").data(gap.to_string())
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            };
            if tx.send(event).await.is_err() {
                break;
            }
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response())
}

pub async fn get_preferences(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
) -> ApiResult {
    authorize(&state, &headers)?;
    let prefs = state.engine.prefs.clone();
    Ok(Json(blocking(move || prefs.load()).await?).into_response())
}

fn require_json(headers: &HeaderMap) -> Result<(), Response> {
    let ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if ok {
        Ok(())
    } else {
        Err(error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        ))
    }
}

pub async fn patch_preferences(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    authorize(&state, &headers)?;
    require_json(&headers)?;
    let patch: PreferencesPatch = serde_json::from_slice(&body)
        .map_err(|e| error(StatusCode::BAD_REQUEST, format!("invalid preferences: {e}")))?;
    let prefs = state.engine.prefs.clone();
    let updated = tokio::task::spawn_blocking(move || prefs.mutate(&patch))
        .await
        .map_err(internal)?
        .map_err(|e| error(StatusCode::BAD_REQUEST, e.to_string()))?;
    state
        .engine
        .recorder
        .publish(None, EventKind::PreferencesChanged);
    Ok(Json(updated).into_response())
}

#[derive(Deserialize)]
pub struct OpenFile {
    path: String,
}

pub async fn open_file(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    authorize(&state, &headers)?;
    require_json(&headers)?;
    let request: OpenFile = serde_json::from_slice(&body)
        .map_err(|e| error(StatusCode::BAD_REQUEST, format!("invalid request: {e}")))?;
    let path = std::path::PathBuf::from(&request.path);
    if !path.is_absolute() || !path.exists() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "path must be an existing absolute path",
        ));
    }
    let prefs = state.engine.prefs.clone();
    tokio::task::spawn_blocking(move || {
        let editor = prefs.load()?.editor_command;
        crate::editor::launch_editor(&editor, &path)
    })
    .await
    .map_err(internal)?
    .map_err(|e| error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "opened": true })).into_response())
}
