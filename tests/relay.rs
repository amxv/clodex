//! The device link against a stand-in relay on loopback: snapshot upload,
//! tool calls as raw frames, reconnecting after a drop, cancellation, and
//! refusing a relay that needs `clodex setup`.

mod common;

use std::time::Duration;

use clodex::daemon::{Runtime, ServeOptions, start_runtime};
use clodex::paths::Paths;
use common::relay::FakeRelay;
use common::*;
use serde_json::{Value, json};

const SECRET: &str = "test-device-secret-0123456789";

async fn start(home: &std::path::Path, relay: &FakeRelay) -> (Runtime, Paths) {
    let paths = Paths::under(home);
    paths.ensure().unwrap();
    std::fs::write(paths.relay_secret_file(), SECRET).unwrap();
    let mut config = test_config();
    config.relay_url = relay.url.clone();
    let runtime = start_runtime(
        paths.clone(),
        config,
        ServeOptions {
            start_dir: home.to_path_buf(),
            ttl: None,
            relay_url: Some(relay.url.clone()),
            automatic_updates: false,
            copy_liveboard_links: false,
        },
    )
    .await
    .unwrap();
    (runtime, paths)
}

async fn control_status(runtime: &Runtime) -> Value {
    let rt = &runtime.runtime_file;
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(rt.control_url("/control/status"))
        .bearer_auth(&rt.control_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn wait_for_link(runtime: &Runtime, state: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let status = control_status(runtime).await;
            if status["relay"]["state"] == state {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("relay link never became {state}"))
}

#[tokio::test]
async fn calls_travel_over_the_link_and_the_snapshot_is_uploaded() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let (runtime, _paths) = start(home.path(), &relay).await;
    relay.wait_connected().await;
    wait_for_link(&runtime, "connected").await;

    let snapshot = relay
        .snapshot()
        .expect("snapshot uploaded before connecting");
    assert_eq!(snapshot["clodex_version"], env!("CARGO_PKG_VERSION"));
    let discover = &snapshot["modern"]["server/discover"];
    assert!(
        discover["instructions"]
            .as_str()
            .unwrap()
            .contains("230 seconds")
    );
    let mut names: Vec<&str> = snapshot["modern"]["tools/list"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["Bash", "Edit", "Read", "SetAgentAlias", "TaskStop"]);
    assert_eq!(snapshot["modern"]["tools/list"]["resultType"], "complete");
    assert!(snapshot["legacy"]["initialize"]["protocolVersion"].is_string());
    assert!(snapshot["legacy"]["tools/list"]["tools"].is_array());
    assert!(snapshot["legacy"]["tools/list"].get("resultType").is_none());
    assert!(
        snapshot["legacy_versions"]
            .as_array()
            .unwrap()
            .contains(&json!("2025-11-25"))
    );

    let target = home.path().join("from-relay.txt");
    let result = relay
        .call_tool(
            "Bash",
            json!({"command": "printf 'over the link\\n' > from-relay.txt"}),
            "v1.link",
        )
        .await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "over the link\n");

    // A large result passes through intact.
    let big = relay
        .call_tool(
            "Bash",
            json!({"command": "printf 'x%.0s' $(seq 1 25000)"}),
            "v1.link",
        )
        .await;
    let text = big["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(text.len(), 25000, "{}", &text[..text.len().min(200)]);

    // The relay drops the link; clodex reconnects and keeps serving.
    relay.disconnect();
    tokio::time::timeout(Duration::from_secs(15), async {
        while relay.connects() < 2 || !relay.connected() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("clodex reconnects after the relay drops the link");
    let again = relay
        .call_tool("Bash", json!({"command": "echo back"}), "v1.link")
        .await;
    assert_eq!(again["result"]["content"][0]["text"], "back");

    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while relay.connected() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("stopping clodex closes the link");
}

#[tokio::test]
async fn a_cancelled_call_moves_bash_to_the_background() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let (runtime, _paths) = start(home.path(), &relay).await;
    relay.wait_connected().await;

    let id = [7u8; 8];
    let mut headers = mcp_headers("tools/call");
    headers.insert("mcp-name".into(), "Bash".into());
    let body = tool_call_body("Bash", json!({"command": "true && sleep 20"}), "v1.cancel");
    // Send the call without waiting for its reply, then cancel it.
    relay.send_raw(clodex::relay::frame::encode_call(&id, &headers, &body));
    tokio::time::sleep(Duration::from_millis(800)).await;
    relay.cancel(&id);
    tokio::time::timeout(Duration::from_secs(10), async {
        while runtime.engine.tasks.running().is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the cancelled command keeps running as a background task");
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}

#[tokio::test]
async fn a_refused_secret_asks_for_setup() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start("a-different-secret").await;
    let (runtime, _paths) = start(home.path(), &relay).await;
    let status = wait_for_link(&runtime, "reconnecting").await;
    let detail = status["relay"]["detail"].as_str().unwrap();
    assert!(detail.contains("clodex setup"), "{detail}");
    assert!(!relay.connected());
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}

#[tokio::test]
async fn preflight_refuses_a_relay_with_another_link_protocol() {
    let relay = FakeRelay::start(SECRET).await;
    assert_eq!(
        clodex::relay::link::preflight(&relay.url, SECRET.into())
            .await
            .unwrap(),
        None
    );
    // An unreachable relay only warns: the runtime keeps retrying.
    let warning = clodex::relay::link::preflight("http://127.0.0.1:9", SECRET.into())
        .await
        .unwrap()
        .expect("a warning");
    assert!(warning.contains("keep trying"), "{warning}");
    relay.set_protocol(clodex::relay::RELAY_PROTOCOL + 1);
    let err = clodex::relay::link::preflight(&relay.url, SECRET.into())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("clodex setup"), "{err}");
    relay.set_secret("rotated");
    let err = clodex::relay::link::preflight(&relay.url, SECRET.into())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("did not accept"), "{err}");
}
