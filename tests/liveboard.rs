//! The Liveboard observer API against a real runtime: two claude.ai chats
//! become two agents, Bash output streams live over SSE and is readable as
//! numbered chunks, and SetAgentAlias labels a chat's column.
#![cfg(unix)]

mod common;

use std::time::Duration;

use clodex::daemon::{ServeOptions, start_runtime};
use clodex::paths::Paths;
use clodex::tools::label_for;
use common::*;
use serde_json::{Value, json};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn call(port: u16, name: &str, args: Value, session: &str) -> Value {
    client()
        .post(format!("http://127.0.0.1:{port}/mcp"))
        .header("host", HOST)
        .header("accept", "application/json, text/event-stream")
        .header("cf-access-jwt-assertion", sign(good_claims()))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                      "params":{"name": name, "arguments": args,
                                "_meta": {"com.anthropic/session": session}}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

struct Viewer {
    base: String,
    cookie: String,
}

impl Viewer {
    async fn sign_in(liveboard_port: u16, control_token: &str) -> Self {
        let base = format!("http://127.0.0.1:{liveboard_port}");
        let code: Value = client()
            .post(format!("{base}/control/login-code"))
            .bearer_auth(control_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let login = client()
            .get(format!(
                "{base}/login?code={}",
                code["code"].as_str().unwrap()
            ))
            .send()
            .await
            .unwrap();
        let cookie = login.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        Self { base, cookie }
    }

    async fn get(&self, path: &str) -> Value {
        let r = client()
            .get(format!("{}{path}", self.base))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{path}");
        r.json().await.unwrap()
    }
}

/// Collect SSE `data:` payloads until `done` is satisfied or time runs out.
async fn read_events(
    mut response: reqwest::Response,
    done: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    let mut events = Vec::new();
    let mut buffer = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !done(&events) {
        let chunk = tokio::time::timeout_at(deadline, response.chunk())
            .await
            .expect("timed out waiting for events")
            .unwrap()
            .expect("stream ended");
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find("\n\n") {
            let frame: String = buffer.drain(..end + 2).collect();
            for line in frame.lines() {
                if let Some(data) = line.strip_prefix("data:") {
                    events.push(serde_json::from_str(data.trim()).unwrap());
                }
            }
        }
    }
    events
}

#[tokio::test]
async fn two_chats_stream_live_to_the_liveboard() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let config = test_config();
    let runtime = start_runtime(
        paths,
        config.clone(),
        verifier(),
        ServeOptions {
            start_dir: home.path().to_path_buf(),
            ttl: None,
            tunnel: None,
        },
    )
    .await
    .unwrap();
    let rt = runtime.runtime_file.clone();
    let viewer = Viewer::sign_in(rt.liveboard_port, &rt.control_token).await;
    let (a, b) = (label_for("v1.chat-a"), label_for("v1.chat-b"));

    // Subscribe before the calls, with live output for chat A.
    let events = client()
        .get(format!(
            "{}/api/events?output_agent_ids={a}&diffs=full",
            viewer.base
        ))
        .header("cookie", &viewer.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(events.status(), 200);

    let first = call(
        config.mcp_port,
        "Bash",
        json!({"command": "echo one; sleep 0.3; echo two", "description": "Print two lines"}),
        "v1.chat-a",
    )
    .await;
    assert_eq!(first["result"]["content"][0]["text"], "one\ntwo");
    call(
        config.mcp_port,
        "Bash",
        json!({"command": "pwd"}),
        "v1.chat-b",
    )
    .await;
    let alias = call(
        config.mcp_port,
        "SetAgentAlias",
        json!({"alias": "Release checklist"}),
        "v1.chat-a",
    )
    .await;
    assert!(
        alias["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Release checklist")
    );

    let seen = read_events(events, |events| {
        events
            .iter()
            .any(|e| e["event_type"] == "preferences_changed")
    })
    .await;
    let types: Vec<&str> = seen
        .iter()
        .map(|e| e["event_type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"agent_first_seen"), "{types:?}");
    assert!(types.contains(&"presentation_updated"));
    assert!(types.contains(&"output_complete"));
    let streamed: String = seen
        .iter()
        .filter(|e| e["event_type"] == "output")
        .flat_map(|e| e["payload"]["chunks"].as_array().unwrap().clone())
        .map(|c| c["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(streamed, "one\ntwo\n");
    assert!(
        seen.iter()
            .filter(|e| e["event_type"] == "output")
            .all(|e| e["agent_id"] == a.as_str()),
        "chat B's output was not requested"
    );
    assert!(seen.iter().all(|e| e["schema_version"] == 4));

    let agents = viewer.get("/api/agents?runtime=current").await;
    let mut ids: Vec<&str> = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap())
        .collect();
    ids.sort();
    let mut expected = vec![a.as_str(), b.as_str()];
    expected.sort();
    assert_eq!(ids, expected, "each chat is its own agent");

    let page = viewer
        .get(&format!("/api/timeline?agent_id={a}&limit=20"))
        .await;
    let record = &page["records"][0];
    assert_eq!(record["kind"], "command");
    assert_eq!(record["status"], "completed");
    assert_eq!(record["exit_code"], 0);
    let inv = record["primary_invocation_id"].as_i64().unwrap();
    let meta = viewer
        .get(&format!("/api/invocations/{inv}/output-metadata"))
        .await;
    assert_eq!(meta["output"]["available"], true);
    assert_eq!(meta["output"]["capture_state"], "complete");
    let first_cursor = meta["output"]["first_cursor"].as_u64().unwrap();
    let out = viewer
        .get(&format!(
            "/api/invocations/{inv}/output?cursor={first_cursor}&limit=64&view=display"
        ))
        .await;
    let text: String = out["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "one\ntwo\n");

    let prefs = viewer.get("/preferences").await;
    assert_eq!(prefs["agents"][a.as_str()]["alias"], "Release checklist");

    // Preference writes need JSON and a session.
    let c = client();
    let plain = c
        .patch(format!("{}/preferences", viewer.base))
        .header("cookie", &viewer.cookie)
        .header("content-type", "text/plain")
        .body(r#"{"theme":"dark"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), 415);
    let anonymous = c
        .patch(format!("{}/preferences", viewer.base))
        .header("content-type", "application/json")
        .body(r#"{"theme":"dark"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    let ok = c
        .patch(format!("{}/preferences", viewer.base))
        .header("cookie", &viewer.cookie)
        .header("content-type", "application/json")
        .body(r#"{"theme":"dark","max_visible_agents":2}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(viewer.get("/preferences").await["theme"], "dark");

    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}
