//! claude.ai and Gemini through one MCP server: Gemini's legacy (2025-11-25)
//! handshake answered statelessly, each call recorded with the chat app the
//! relay named in `x-clodex-client`, and tool annotations that say truthfully
//! which tools change things.

mod common;

use std::collections::BTreeMap;

use clodex::client::ChatApp;
use clodex::mcp::McpServer;
use common::*;
use serde_json::{Value, json};

/// The headers the relay passes on for a Gemini request: Gemini speaks the
/// 2025-11-25 protocol with `initialize`, and the relay adds the chat app.
fn gemini_headers() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("mcp-protocol-version".to_owned(), "2025-11-25".to_owned()),
        (
            "accept".to_owned(),
            "application/json, text/event-stream".to_owned(),
        ),
        ("content-type".to_owned(), "application/json".to_owned()),
        ("x-clodex-client".to_owned(), "gemini".to_owned()),
    ])
}

async fn gemini(mcp: &McpServer, body: Value) -> (u16, Value) {
    let reply = mcp
        .handle(&gemini_headers(), body.to_string().into_bytes())
        .await;
    let value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    (reply.status, value)
}

async fn gemini_tool(mcp: &McpServer, name: &str, arguments: Value) -> Value {
    let (status, value) = gemini(
        mcp,
        json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}}),
    )
    .await;
    assert_eq!(status, 200, "{value}");
    value
}

#[tokio::test]
async fn gemini_handshake_and_tools_work_statelessly() {
    let t = engine();
    let mcp = McpServer::new(t.engine.clone());

    let (status, init) = gemini(
        &mcp,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "Google", "version": "1"}}}),
    )
    .await;
    assert_eq!(status, 200, "{init}");
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("OWN computer")
    );

    let (status, _) = gemini(
        &mcp,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(status, 202);

    let (status, list) = gemini(
        &mcp,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, 200, "{list}");
    let tools: BTreeMap<&str, &Value> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap(), &t["annotations"]))
        .collect();
    // Gemini asks for confirmation before tools that are destructive or open-world.
    let hints = |name: &str| {
        let a = tools[name];
        (
            a["readOnlyHint"].as_bool().unwrap(),
            a["destructiveHint"].as_bool().unwrap(),
            a["openWorldHint"].as_bool().unwrap(),
        )
    };
    assert_eq!(hints("Bash"), (false, true, true));
    assert_eq!(hints("Edit"), (false, true, false));
    assert_eq!(hints("ReceiveFile"), (false, true, false));
    assert_eq!(hints("Read"), (true, false, false));
    assert_eq!(hints("TaskStop"), (false, true, false));
    assert_eq!(hints("SetAgentAlias"), (false, false, false));

    // Read, then Edit (read-before-edit holds across Gemini's calls), then Bash.
    std::fs::write(t.path("note.txt"), "one\ntwo\n").unwrap();
    let path = t.path("note.txt").display().to_string();
    let read = gemini_tool(&mcp, "Read", json!({"file_path": path})).await;
    assert_eq!(read["result"]["isError"], false, "{read}");
    let edit = gemini_tool(
        &mcp,
        "Edit",
        json!({"file_path": path, "old_string": "two", "new_string": "two (Gemini)"}),
    )
    .await;
    assert_eq!(edit["result"]["isError"], false, "{edit}");
    assert_eq!(
        std::fs::read_to_string(t.path("note.txt")).unwrap(),
        "one\ntwo (Gemini)\n"
    );
    let bash = gemini_tool(&mcp, "Bash", json!({"command": "echo from-gemini"})).await;
    assert_eq!(bash["result"]["content"][0]["text"], "from-gemini");
}

#[tokio::test]
async fn each_call_records_its_chat_app() {
    let t = engine();
    let mcp = McpServer::new(t.engine.clone());

    gemini_tool(&mcp, "Bash", json!({"command": "echo g"})).await;
    // claude.ai's request, as relays before Gemini support pass it on: no header.
    call_tool(&mcp, "Bash", json!({"command": "echo c"}), "v1.claude-chat").await;

    let gemini_agent = clodex::tools::GEMINI_CONVERSATION;
    let claude_agent = clodex::tools::label_for("v1.claude-chat");
    let agents = t.engine.recorder.agents();
    let app_of = |id: &str| agents.iter().find(|a| a.id == id).map(|a| a.app);
    assert_eq!(app_of(gemini_agent), Some(ChatApp::Gemini));
    assert_eq!(app_of(&claude_agent), Some(ChatApp::Claude));

    let history = t
        .history
        .list(&clodex::history::Query {
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    let recorded: Vec<(String, ChatApp)> = history
        .iter()
        .map(|i| (i.conversation.clone(), i.app))
        .collect();
    assert!(recorded.contains(&(gemini_agent.to_owned(), ChatApp::Gemini)));
    assert!(recorded.contains(&(claude_agent, ChatApp::Claude)));
}

#[tokio::test]
async fn a_gemini_session_key_does_not_join_a_claude_conversation() {
    let t = engine();
    let mcp = McpServer::new(t.engine.clone());
    // Even if a Gemini call carried claude.ai's session key, it stays in Gemini's conversation.
    let mut headers = gemini_headers();
    headers.insert("mcp-protocol-version".into(), "2026-07-28".into());
    headers.insert("mcp-method".into(), "tools/call".into());
    headers.insert("mcp-name".into(), "Bash".into());
    let reply = mcp
        .handle(
            &headers,
            tool_call_body("Bash", json!({"command": "echo x"}), "v1.claude-chat"),
        )
        .await;
    assert_eq!(reply.status, 200);
    let ids: Vec<String> = t
        .engine
        .recorder
        .agents()
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(ids, [clodex::tools::GEMINI_CONVERSATION]);
}

#[tokio::test]
async fn gemini_gets_a_note_instead_of_an_image() {
    let t = engine();
    let mcp = McpServer::new(t.engine.clone());
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    std::fs::write(t.path("pic.png"), png).unwrap();
    let path = t.path("pic.png").display().to_string();

    let read = gemini_tool(&mcp, "Read", json!({"file_path": path})).await;
    let content = &read["result"]["content"];
    assert_eq!(content[0]["type"], "text", "{read}");
    assert!(
        content[0]["text"]
            .as_str()
            .unwrap()
            .contains("image (image/png")
    );

    // claude.ai still gets the image itself.
    let read = call_tool(&mcp, "Read", json!({"file_path": path}), "v1.claude-chat").await;
    assert_eq!(read["result"]["content"][0]["type"], "image", "{read}");
    assert_eq!(read["result"]["content"][0]["mimeType"], "image/png");
}
