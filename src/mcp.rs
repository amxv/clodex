//! The loopback MCP endpoint behind the Cloudflare Tunnel. Every request, on
//! every path, must carry a valid Cloudflare Access assertion.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use crate::access::{ASSERTION_HEADER, AccessVerifier};
use crate::tools::Engine;
use crate::tools::service::ClodexTools;

/// Refuse anything but a loopback bind: the tunnel connector is the only way in.
pub fn require_loopback(addr: &SocketAddr) -> Result<()> {
    if !addr.ip().is_loopback() {
        bail!("refusing to bind {addr}: clodex only listens on loopback (127.0.0.1 / ::1)");
    }
    Ok(())
}

pub fn build_mcp_app(
    engine: Arc<Engine>,
    verifier: Arc<AccessVerifier>,
    public_host: &str,
) -> Router {
    // claude.ai speaks stateless MCP (protocol 2026-07-28): no session ids,
    // plain JSON responses.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts([public_host, "localhost", "127.0.0.1"]);
    let mcp = StreamableHttpService::new(
        move || Ok(ClodexTools::new(engine.clone())),
        LocalSessionManager::default().into(),
        config,
    );
    Router::new()
        .route_service("/mcp", mcp)
        .layer(middleware::from_fn_with_state(verifier, require_access))
}

/// Verify the Access JWT. Logs carry no token, cookie or request body.
async fn require_access(
    State(verifier): State<Arc<AccessVerifier>>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let headers = request.headers();
    let cf_ray = header_str(headers, "cf-ray");
    let mcp_method = header_str(headers, "mcp-method");
    let tool = header_str(headers, "mcp-name");
    let client = header_str(headers, "x-anthropic-client");
    let token = headers
        .get(ASSERTION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    match verifier.verify(token.as_deref()).await {
        Ok(identity) => {
            request.extensions_mut().insert(identity);
            let response = next.run(request).await;
            tracing::info!(
                %method, %path, status = response.status().as_u16(), %mcp_method, %tool,
                %client, %cf_ray, origin_ms = started.elapsed().as_millis() as u64,
                "request"
            );
            response
        }
        Err(error) => {
            tracing::warn!(%method, %path, %error, %cf_ray, "rejected");
            (StatusCode::FORBIDDEN, format!("clodex: {error}\n")).into_response()
        }
    }
}

fn header_str(headers: &http::HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .chars()
        .take(80)
        .collect()
}
