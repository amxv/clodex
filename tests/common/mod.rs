#![allow(dead_code)]

pub mod relay;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use clodex::config::Config;
use clodex::history::History;
use clodex::mcp::McpServer;
use clodex::recorder::Recorder;
use clodex::redact::Redactor;
use clodex::shell::Shell;
use clodex::tools::Engine;
use serde_json::{Value, json};

/// The headers claude.ai sends with a stateless (2026-07-28) MCP request.
pub fn mcp_headers(method: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("mcp-protocol-version".to_owned(), "2026-07-28".to_owned()),
        ("mcp-method".to_owned(), method.to_owned()),
        (
            "accept".to_owned(),
            "application/json, text/event-stream".to_owned(),
        ),
        ("content-type".to_owned(), "application/json".to_owned()),
    ])
}

pub fn tool_call_body(name: &str, args: Value, session: &str) -> Vec<u8> {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
           "params":{"name": name, "arguments": args,
                     "_meta": {"com.anthropic/session": session,
                               "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                               "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                               "io.modelcontextprotocol/clientCapabilities": {}}}})
    .to_string()
    .into_bytes()
}

/// A tool call answered by the in-process MCP server, as the relay link does it.
pub async fn call_tool(mcp: &McpServer, name: &str, args: Value, session: &str) -> Value {
    let mut headers = mcp_headers("tools/call");
    headers.insert("mcp-name".into(), name.into());
    let reply = mcp
        .handle(&headers, tool_call_body(name, args, session))
        .await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    serde_json::from_slice(&reply.body).unwrap()
}

pub struct TestEngine {
    pub engine: Arc<Engine>,
    pub history: History,
    pub dir: tempfile::TempDir,
    /// The engine's start directory, canonicalized the way `clodex start`
    /// does it (macOS temp dirs live under the `/var` -> `/private/var` link,
    /// and Windows ones can use 8.3 short names).
    work: PathBuf,
}

impl TestEngine {
    pub fn path(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }
    pub fn work(&self) -> PathBuf {
        self.work.clone()
    }
}

pub fn engine() -> TestEngine {
    engine_with_context(None)
}

pub fn engine_with_context(context: Option<clodex::context::ContextProvider>) -> TestEngine {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    let tasks = dir.path().join("tasks");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&tasks).unwrap();
    let work = clodex::paths::canonical_path(&work).unwrap();
    let history = History::in_memory().unwrap();
    let recorder = Recorder::new("rt-test".into(), Some(history.clone()), Redactor::new());
    let shell = Shell::detect().map_err(|e| e.to_string());
    let prefs = clodex::prefs::PreferencesStore::new(dir.path().join("prefs.json"));
    let engine = Engine::new(recorder, work.clone(), shell, tasks, prefs, context);
    TestEngine {
        engine,
        history,
        dir,
        work,
    }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn test_config() -> Config {
    Config {
        relay_url: "http://127.0.0.1:9".into(),
        account_id: "acct".into(),
        worker_name: "clodex-test".into(),
        liveboard_port: free_port(),
        history_retention_days: 60,
    }
}
