//! Loopback-only Liveboard and control API (never reachable through the relay:
//! the relay link only carries MCP requests to the in-process MCP server).
//!
//! The Liveboard needs no sign-in: `http://127.0.0.1:<port>/` opens it. It
//! shows full command output and file contents, so it must stay readable only
//! from this computer, and never by a web page open in the user's browser:
//!
//! - It listens on loopback only (127.0.0.1).
//! - Every request must name this listener in `Host` (`127.0.0.1:<port>` or
//!   `localhost:<port>`), which defeats DNS rebinding: a page on
//!   `evil.example` that resolves to 127.0.0.1 still sends its own name.
//! - A request with an `Origin` must come from the Liveboard's own origin,
//!   and one with `Sec-Fetch-Site` must be same-origin or typed by the user
//!   (`none`). Browsers set both on cross-origin fetches and form posts, so a
//!   page elsewhere (including another port on 127.0.0.1, which counts as
//!   same-site) can neither call the API nor read it. No CORS headers are
//!   ever sent, and responses forbid framing.
//! - `/control/*` (stop, status, update) also needs the per-run control token
//!   from `runtime.json` (0600).

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::duration::now_ms;
use crate::observer;
use crate::relay::link::LinkStatus;
use crate::tools::Engine;

/// The built Liveboard (`liveboard/dist`), embedded by build.rs.
mod assets {
    include!(concat!(env!("OUT_DIR"), "/liveboard_assets.rs"));
}

pub struct LiveboardState {
    pub engine: Arc<Engine>,
    pub port: u16,
    pub control_token: String,
    pub runtime: serde_json::Value,
    pub link: watch::Receiver<LinkStatus>,
    pub shutdown: CancellationToken,
    pub stop_reason: Arc<Mutex<Option<String>>>,
}

impl LiveboardState {
    pub fn new(
        engine: Arc<Engine>,
        port: u16,
        control_token: String,
        runtime: serde_json::Value,
        link: watch::Receiver<LinkStatus>,
        shutdown: CancellationToken,
        stop_reason: Arc<Mutex<Option<String>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            port,
            control_token,
            runtime,
            link,
            shutdown,
            stop_reason,
        })
    }

    pub fn state_json(&self) -> serde_json::Value {
        let tasks: Vec<_> = self
            .engine
            .tasks
            .running()
            .into_iter()
            .map(|j| json!({"id": j.id, "label": self.engine.recorder.redactor.redact(&j.label()), "conversation": j.conversation}))
            .collect();
        let mut state = self.runtime.clone();
        state["now"] = json!(now_ms());
        state["relay"] = serde_json::to_value(&*self.link.borrow()).unwrap_or_default();
        state["background_tasks"] = json!(tasks);
        state["activity"] =
            serde_json::to_value(self.engine.activity_snapshot()).unwrap_or_default();
        state
    }

    fn has_control_token(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|t| constant_time_eq(t.as_bytes(), self.control_token.as_bytes()))
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn build_liveboard_app(state: Arc<LiveboardState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/assets/{*path}", get(asset))
        .route("/healthz", get(healthz))
        .route("/api/status", get(observer::status))
        .route("/api/agents", get(observer::agents))
        .route("/api/agents/{id}", get(observer::agent))
        .route("/api/timeline", get(observer::timeline))
        .route("/api/timeline/diffs", get(observer::timeline_diffs))
        .route("/api/timeline/{id}", get(observer::timeline_detail))
        .route(
            "/api/timeline/{id}/checkpoints",
            get(observer::timeline_checkpoints),
        )
        .route("/api/invocations/{seq}", get(observer::invocation_detail))
        .route(
            "/api/invocations/{seq}/output-metadata",
            get(observer::output_metadata),
        )
        .route("/api/invocations/{seq}/output", get(observer::output))
        .route("/api/events", get(observer::events))
        .route("/api/open-file", post(observer::open_file))
        .route(
            "/preferences",
            get(observer::get_preferences).patch(observer::patch_preferences),
        )
        .route("/control/status", get(control_status))
        .route("/control/stop", post(control_stop))
        .route("/control/update-stop", post(control_update_stop))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            loopback_host_only,
        ))
        .with_state(state)
}

/// The browser-facing checks described at the top of this module.
pub fn same_origin_only(headers: &HeaderMap, host: &str, port: u16) -> Result<(), &'static str> {
    let allowed = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !allowed.iter().any(|a| a == host) {
        return Err("unexpected Host");
    }
    if let Some(origin) = headers.get(header::ORIGIN)
        && origin.to_str().ok() != Some(format!("http://{host}").as_str())
    {
        return Err("cross-origin request refused");
    }
    if let Some(site) = headers.get("sec-fetch-site") {
        let site = site.to_str().unwrap_or("");
        if site != "same-origin" && site != "none" {
            return Err("cross-site request refused");
        }
    }
    Ok(())
}

async fn loopback_host_only(
    State(state): State<Arc<LiveboardState>>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Err(reason) = same_origin_only(request.headers(), host, state.port) {
        return (StatusCode::FORBIDDEN, format!("clodex: {reason}\n")).into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; worker-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
    );
    response
}

fn find_asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    assets::ASSETS
        .iter()
        .find(|(name, _, _)| *name == path)
        .map(|(_, mime, body)| (*mime, *body))
}

async fn asset(Path(path): Path<String>) -> Response {
    match find_asset(&format!("assets/{path}")) {
        // Vite file names are content-hashed, so they can be cached for good.
        Some((mime, body)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn index() -> Response {
    match find_asset("index.html") {
        Some((mime, body)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn healthz(State(state): State<Arc<LiveboardState>>) -> Response {
    axum::Json(json!({
        "ok": true,
        "runtime_id": state.runtime["runtime_id"],
        "pid": std::process::id(),
    }))
    .into_response()
}

fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "clodex: not signed in\n").into_response()
}

async fn control_status(State(state): State<Arc<LiveboardState>>, headers: HeaderMap) -> Response {
    if !state.has_control_token(&headers) {
        return unauthorized();
    }
    axum::Json(state.state_json()).into_response()
}

async fn control_stop(State(state): State<Arc<LiveboardState>>, headers: HeaderMap) -> Response {
    if !state.has_control_token(&headers) {
        return unauthorized();
    }
    {
        let mut reason = state.stop_reason.lock().unwrap_or_else(|p| p.into_inner());
        reason.get_or_insert_with(|| "stopped with clodex stop".to_owned());
    }
    state.shutdown.cancel();
    axum::Json(json!({"stopping": true})).into_response()
}

#[derive(Deserialize)]
struct UpdateStop {
    /// Stop only after this long with no tool call or command.
    min_idle_ms: i64,
    /// The version being installed, for the stop reason.
    version: String,
}

/// Stop for an update, but only if clodex is idle: checked and closed
/// atomically, so a tool call arriving now is told to retry instead of being
/// cut off.
async fn control_update_stop(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
    axum::Json(request): axum::Json<UpdateStop>,
) -> Response {
    if !state.has_control_token(&headers) {
        return unauthorized();
    }
    let engine = &state.engine;
    let closed = engine
        .activity
        .close_if_idle(now_ms(), request.min_idle_ms, || {
            engine.tasks.running_count()
        });
    if let Err(reason) = closed {
        return axum::Json(json!({"stopping": false, "reason": reason})).into_response();
    }
    {
        let mut reason = state.stop_reason.lock().unwrap_or_else(|p| p.into_inner());
        reason.get_or_insert_with(|| {
            format!(
                "restarting to install clodex v{}",
                request.version.chars().take(40).collect::<String>()
            )
        });
    }
    tracing::info!(version = %request.version, "stopping to install an update");
    state.shutdown.cancel();
    axum::Json(json!({"stopping": true})).into_response()
}
