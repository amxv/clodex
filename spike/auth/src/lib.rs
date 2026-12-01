pub mod access;
pub mod tools;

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

use access::{ASSERTION_HEADER, AccessVerifier};
use tools::ClodexTools;

/// Refuse anything but a loopback bind: the tunnel connector is the only way in.
pub fn require_loopback(addr: &SocketAddr) -> Result<()> {
    if !addr.ip().is_loopback() {
        bail!("refusing to bind {addr}: clodex only listens on loopback (127.0.0.1 / ::1)");
    }
    Ok(())
}

pub fn build_app(verifier: Arc<AccessVerifier>, public_host: &str) -> Router {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts([public_host, "localhost", "127.0.0.1"]);
    let mcp = StreamableHttpService::new(
        || Ok(ClodexTools::default()),
        LocalSessionManager::default().into(),
        config,
    );
    Router::new()
        .route_service("/mcp", mcp)
        .layer(middleware::from_fn_with_state(verifier, require_access))
}

/// Every request, on every path, must carry a valid Access JWT.
async fn require_access(
    State(verifier): State<Arc<AccessVerifier>>,
    mut request: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let headers = request.headers();
    let has_authorization = headers.contains_key(http::header::AUTHORIZATION);
    let has_cookie = headers.contains_key(http::header::COOKIE);
    let user_agent = header_str(headers, "user-agent");
    let cf_ray = header_str(headers, "cf-ray");
    let rpc_version = header_str(headers, "mcp-protocol-version");
    let token = headers
        .get(ASSERTION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    match verifier.verify(token.as_deref()).await {
        Ok(identity) => {
            let email = identity.email.clone();
            request.extensions_mut().insert(identity);
            let response = next.run(request).await;
            tracing::info!(
                %method, %path, status = response.status().as_u16(), %email,
                has_authorization, has_cookie, %user_agent, %cf_ray, %rpc_version,
                origin_ms = started.elapsed().as_millis() as u64,
                "request"
            );
            response
        }
        Err(error) => {
            tracing::warn!(
                %method, %path, %error, has_authorization, has_cookie, %user_agent, %cf_ray,
                "rejected"
            );
            (StatusCode::FORBIDDEN, format!("clodex: {error}\n")).into_response()
        }
    }
}

fn header_str(headers: &http::HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_owned()
}
