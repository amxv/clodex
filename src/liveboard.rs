//! Loopback-only Liveboard and control API (never reachable through the tunnel:
//! it listens on its own port, which the tunnel ingress does not route to).
//!
//! - Browser routes need a session cookie obtained from a one-time login code
//!   (`clodex watch` asks for one with the control token). The session secret
//!   lives only in memory, so it dies with the runtime.
//! - `/control/*` needs the per-run control token from `runtime.json` (0600).
//! - Every request must name the loopback host in `Host`, which blocks DNS
//!   rebinding from web pages.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::duration::now_ms;
use crate::observer;
use crate::recorder::new_secret;
use crate::tools::Engine;
use crate::tunnel::TunnelStatus;

/// The built Liveboard (`liveboard/dist`), embedded by build.rs.
mod assets {
    include!(concat!(env!("OUT_DIR"), "/liveboard_assets.rs"));
}

const LOGIN_CODE_TTL: Duration = Duration::from_secs(120);

pub struct LiveboardState {
    pub engine: Arc<Engine>,
    pub port: u16,
    pub control_token: String,
    pub runtime: serde_json::Value,
    pub tunnel: watch::Receiver<TunnelStatus>,
    pub shutdown: CancellationToken,
    pub stop_reason: Arc<Mutex<Option<String>>>,
    session_secret: String,
    login_codes: Mutex<HashMap<String, Instant>>,
}

impl LiveboardState {
    pub fn new(
        engine: Arc<Engine>,
        port: u16,
        control_token: String,
        runtime: serde_json::Value,
        tunnel: watch::Receiver<TunnelStatus>,
        shutdown: CancellationToken,
        stop_reason: Arc<Mutex<Option<String>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            port,
            control_token,
            runtime,
            tunnel,
            shutdown,
            stop_reason,
            session_secret: new_secret(),
            login_codes: Mutex::new(HashMap::new()),
        })
    }

    fn cookie_name(&self) -> String {
        format!("clodex_lb_{}", self.port)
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
        state["tunnel"] = serde_json::to_value(&*self.tunnel.borrow()).unwrap_or_default();
        state["background_tasks"] = json!(tasks);
        state
    }

    fn issue_login_code(&self) -> String {
        let code = new_secret();
        let mut codes = self.login_codes.lock().unwrap_or_else(|p| p.into_inner());
        codes.retain(|_, issued| issued.elapsed() < LOGIN_CODE_TTL);
        codes.insert(code.clone(), Instant::now());
        code
    }

    fn redeem_login_code(&self, code: &str) -> bool {
        let mut codes = self.login_codes.lock().unwrap_or_else(|p| p.into_inner());
        match codes.remove(code) {
            Some(issued) => issued.elapsed() < LOGIN_CODE_TTL,
            None => false,
        }
    }

    pub fn has_session(&self, headers: &HeaderMap) -> bool {
        let name = self.cookie_name();
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(k, v)| {
                k == name && constant_time_eq(v.as_bytes(), self.session_secret.as_bytes())
            })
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
        .route("/login", get(login))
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
        .route("/control/login-code", post(control_login_code))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            loopback_host_only,
        ))
        .with_state(state)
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
    let allowed = [
        format!("127.0.0.1:{}", state.port),
        format!("localhost:{}", state.port),
        format!("[::1]:{}", state.port),
    ];
    if !allowed.iter().any(|a| a == host) {
        return (StatusCode::FORBIDDEN, "clodex: unexpected Host\n").into_response();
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

async fn index(State(state): State<Arc<LiveboardState>>, headers: HeaderMap) -> Response {
    if !state.has_session(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Html("<!doctype html><title>clodex Liveboard</title><body style=\"font-family:system-ui;padding:2rem\"><h1>clodex Liveboard</h1><p>Open the Liveboard with <code>clodex watch</code>.</p></body>"),
        )
            .into_response();
    }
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

#[derive(Deserialize)]
struct LoginQuery {
    code: String,
}

async fn login(State(state): State<Arc<LiveboardState>>, Query(q): Query<LoginQuery>) -> Response {
    if !state.redeem_login_code(&q.code) {
        return (
            StatusCode::UNAUTHORIZED,
            "clodex: this Liveboard link expired or was already used; run `clodex watch` again\n",
        )
            .into_response();
    }
    let cookie = format!(
        "{}={}; HttpOnly; SameSite=Strict; Path=/",
        state.cookie_name(),
        state.session_secret
    );
    let mut response = Redirect::to("/").into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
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

async fn control_login_code(
    State(state): State<Arc<LiveboardState>>,
    headers: HeaderMap,
) -> Response {
    if !state.has_control_token(&headers) {
        return unauthorized();
    }
    let code = state.issue_login_code();
    axum::Json(json!({ "code": code })).into_response()
}
