//! The MCP server, run in process: the relay passes each claude.ai or Gemini request
//! through the device link as raw bytes, and clodex answers it here with
//! rmcp's streamable HTTP handler. Nothing listens on a network port; the
//! only way in is the authenticated link that clodex opens to its relay.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use axum::body::Body;
use rmcp::model::ProtocolVersion;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::{Value, json};

use crate::activity::Activity;
use crate::tools::Engine;
use crate::tools::service::ClodexTools;

/// Largest MCP request body accepted (the relay enforces the same limit).
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// Replies larger than this are refused rather than sent over the link.
const MAX_REPLY_BYTES: usize = 24 * 1024 * 1024;

/// One MCP HTTP exchange, as carried over the device link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpReply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub struct McpServer {
    service: StreamableHttpService<ClodexTools, LocalSessionManager>,
    activity: Arc<Activity>,
}

/// The JSON-RPC method and id of a request body, if it is one, and the names
/// (never the values) of its `_meta` keys, for the request log.
fn rpc_method(headers: &BTreeMap<String, String>, body: &[u8]) -> (Option<String>, Value, String) {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let method = headers
        .get("mcp-method")
        .cloned()
        .or_else(|| parsed["method"].as_str().map(str::to_owned));
    let meta_keys = parsed["params"]["_meta"]
        .as_object()
        .map(|meta| {
            meta.keys()
                .take(12)
                .map(|k| k.chars().take(60).collect::<String>())
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    (method, parsed["id"].clone(), meta_keys)
}

/// The tool result for a call that arrives while clodex closes for an update.
fn restarting_reply(id: Value) -> McpReply {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{"type": "text", "text": "clodex is restarting to install an update and did not run this call. Try it again in a few seconds."}],
            "isError": true,
        },
    });
    McpReply {
        status: 200,
        content_type: "application/json".into(),
        body: body.to_string().into_bytes(),
    }
}

impl McpServer {
    pub fn new(engine: Arc<Engine>) -> Self {
        let activity = engine.activity.clone();
        // claude.ai speaks stateless MCP (protocol 2026-07-28); Gemini speaks
        // 2025-11-25 or older, with `initialize`, which is answered statelessly
        // too: no session ids, plain JSON responses. There is no listener, so
        // the Host check that guards against DNS rebinding does not apply.
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(MAX_REQUEST_BYTES)
            .disable_allowed_hosts();
        let service = StreamableHttpService::new(
            move || Ok(ClodexTools::new(engine.clone())),
            LocalSessionManager::default().into(),
            config,
        );
        Self { service, activity }
    }

    /// Answer one POST /mcp request. Logs carry no token or body.
    pub async fn handle(&self, headers: &BTreeMap<String, String>, body: Vec<u8>) -> McpReply {
        let started = Instant::now();
        let (method, id, meta_keys) = rpc_method(headers, &body);
        // Only tool calls are work; discovery and tool lists are not.
        let _call = if method.as_deref() == Some("tools/call") {
            match self.activity.begin_call() {
                Some(guard) => Some(guard),
                None => return restarting_reply(id),
            }
        } else {
            None
        };
        let reply = match self.exchange(headers, body).await {
            Ok(reply) => reply,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "MCP request failed");
                McpReply {
                    status: 500,
                    content_type: "text/plain".into(),
                    body: b"clodex could not handle this request".to_vec(),
                }
            }
        };
        let field = |name: &str| -> String {
            headers
                .get(name)
                .map_or("-", String::as_str)
                .chars()
                .take(80)
                .collect()
        };
        tracing::info!(
            status = reply.status, rpc_method = %method.as_deref().unwrap_or("-"), tool = %field("mcp-name"),
            app = %field(crate::client::CLIENT_HEADER), client = %field("x-anthropic-client"),
            protocol = %field("mcp-protocol-version"), meta_keys = %meta_keys, cf_ray = %field("cf-ray"),
            origin_ms = started.elapsed().as_millis() as u64,
            "request"
        );
        reply
    }

    async fn exchange(
        &self,
        headers: &BTreeMap<String, String>,
        body: Vec<u8>,
    ) -> Result<McpReply> {
        let mut request = http::Request::post("/mcp").header("host", "relay");
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if !headers.contains_key("content-type") {
            request = request.header("content-type", "application/json");
        }
        if !headers.contains_key("accept") {
            request = request.header("accept", "application/json, text/event-stream");
        }
        let request = request.body(Body::from(body)).context("build request")?;
        let response = self.service.handle(request).await;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let body = axum::body::to_bytes(Body::new(response.into_body()), MAX_REPLY_BYTES)
            .await
            .context("read the MCP reply")?;
        Ok(McpReply {
            status,
            content_type,
            body: body.to_vec(),
        })
    }

    async fn result_of(&self, headers: &[(&str, &str)], request: Value) -> Result<Value> {
        let headers: BTreeMap<String, String> = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let method = request["method"].as_str().unwrap_or("").to_owned();
        let reply = self
            .exchange(&headers, request.to_string().into_bytes())
            .await?;
        let value: Value = serde_json::from_slice(&reply.body)
            .with_context(|| format!("{method}: reply was not JSON (HTTP {})", reply.status))?;
        if reply.status != 200 || value.get("result").is_none() {
            bail!("{method} failed (HTTP {}): {value}", reply.status);
        }
        Ok(value["result"].clone())
    }

    /// What the relay answers with while clodex is off: this server's own
    /// replies to the handshake and tool list, for current and older clients.
    pub async fn snapshot(&self) -> Result<Value> {
        let modern = ProtocolVersion::LATEST.as_str().to_owned();
        let meta = json!({
            "io.modelcontextprotocol/protocolVersion": modern,
            "io.modelcontextprotocol/clientInfo": {"name": "clodex-relay", "version": env!("CARGO_PKG_VERSION")},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let modern_headers = |method: &'static str| {
            vec![
                ("mcp-protocol-version", modern.as_str()),
                ("mcp-method", method),
            ]
        };
        let discover = self
            .result_of(
                &modern_headers("server/discover"),
                json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": meta}}),
            )
            .await?;
        let modern_tools = self
            .result_of(
                &modern_headers("tools/list"),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": meta}}),
            )
            .await?;
        let legacy = ProtocolVersion::LATEST_WITH_INITIALIZE.as_str();
        let initialize = self
            .result_of(
                &[],
                json!({"jsonrpc": "2.0", "id": 3, "method": "initialize", "params": {
                    "protocolVersion": legacy, "capabilities": {},
                    "clientInfo": {"name": "clodex-relay", "version": env!("CARGO_PKG_VERSION")},
                }}),
            )
            .await?;
        let legacy_tools = self
            .result_of(
                &[("mcp-protocol-version", legacy)],
                json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
            )
            .await?;
        let legacy_versions: Vec<&str> = ProtocolVersion::KNOWN_VERSIONS
            .iter()
            .map(ProtocolVersion::as_str)
            .filter(|v| *v < ProtocolVersion::NO_INITIALIZE.as_str())
            .collect();
        Ok(json!({
            "clodex_version": env!("CARGO_PKG_VERSION"),
            "modern": {"server/discover": discover, "tools/list": modern_tools},
            "legacy": {"initialize": initialize, "tools/list": legacy_tools},
            "legacy_versions": legacy_versions,
        }))
    }
}
