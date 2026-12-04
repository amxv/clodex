//! A Bash call that claude.ai cancels or abandons, against a real runtime on
//! a device link to a stand-in relay: the shell and everything it started are
//! stopped, and the call shows as cancelled in history and on the Liveboard.
//! A command moved to the background at its timeout keeps running.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use clodex::daemon::{Runtime, ServeOptions, start_runtime};
use clodex::paths::Paths;
use clodex::relay::frame::CallId;
use clodex::tools::bash::{BashRequest, run_bash};
use clodex::tools::label_for;
use common::relay::FakeRelay;
use common::*;
use serde_json::{Value, json};

const SECRET: &str = "test-device-secret-0123456789";

/// Like the reported command: a loop whose every iteration runs a child that
/// takes a while. The shell and each child write their pids.
const LOOP: &str =
    "echo $$ > shell.pid; for n in 1 2 3; do sh -c 'echo $$ >> kids.pid; exec sleep 30'; done";

async fn start(home: &Path, relay: &FakeRelay) -> Runtime {
    let paths = Paths::under(home);
    paths.ensure().unwrap();
    std::fs::write(paths.relay_secret_file(), SECRET).unwrap();
    let mut config = test_config();
    config.relay_url = relay.url.clone();
    let runtime = start_runtime(
        paths,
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
    relay.wait_connected().await;
    runtime
}

/// Send a Bash call down the link without waiting for its reply.
fn send_bash(relay: &FakeRelay, id: CallId, args: Value, session: &str) {
    let mut headers = mcp_headers("tools/call");
    headers.insert("mcp-name".into(), "Bash".into());
    let body = tool_call_body("Bash", args, session);
    relay.send_raw(clodex::relay::frame::encode_call(&id, &headers, &body));
}

fn pids(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Wait until the loop's shell and its first child have written their pids.
async fn running_tree(dir: &Path) -> (String, String) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let (Some(shell), Some(kid)) = (
                pids(&dir.join("shell.pid")).first().cloned(),
                pids(&dir.join("kids.pid")).first().cloned(),
            ) {
                return (shell, kid);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the command started")
}

/// Which of `pids` still exist, asked through the shell (so the pids mean the
/// same thing on Windows, where Git Bash has its own).
async fn alive(runtime: &Runtime, pids: &[String]) -> Vec<String> {
    let mut command = String::new();
    for pid in pids {
        command.push_str(&format!("kill -0 {pid} 2>/dev/null && echo {pid}; "));
    }
    command.push_str("true");
    let out = run_bash(
        &runtime.engine,
        "checker",
        BashRequest {
            app: Default::default(),
            command,
            timeout_ms: None,
            description: None,
            run_in_background: false,
        },
    )
    .await;
    out.text
        .split_whitespace()
        .filter(|w| pids.iter().any(|p| p == w))
        .map(str::to_owned)
        .collect()
}

async fn wait_all_gone(runtime: &Runtime, pids: &[String]) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = alive(runtime, pids).await;
        if left.is_empty() || tokio::time::Instant::now() > deadline {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The conversation's recorded Bash call once it has finished.
async fn recorded(runtime: &Runtime, session: &str) -> clodex::events::Invocation {
    let history = runtime.engine.recorder.history().unwrap();
    let agent = label_for(session);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let done = history
                .list(&Default::default())
                .unwrap()
                .into_iter()
                .find(|i| i.conversation == agent && i.tool == "Bash" && !i.status.is_live());
            if let Some(inv) = done {
                return inv;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the call is recorded as finished")
}

async fn liveboard_record(runtime: &Runtime, session: &str) -> Value {
    let url = format!(
        "http://127.0.0.1:{}/api/timeline?agent_id={}&limit=20",
        runtime.runtime_file.liveboard_port,
        label_for(session)
    );
    let page: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    page["records"][0].clone()
}

async fn assert_cancelled(runtime: &Runtime, dir: &Path, session: &str, stop: impl FnOnce()) {
    let (shell, kid) = running_tree(dir).await;
    assert!(
        alive(runtime, &[shell.clone(), kid.clone()]).await.len() == 2,
        "the shell and its child run before the cancel"
    );
    stop();
    let left = wait_all_gone(runtime, &[shell.clone(), kid.clone()]).await;
    assert!(
        left.is_empty(),
        "still running 10 s after the call was cancelled: {left:?} (shell {shell}, child {kid}); \
         kids.pid holds {:?}",
        pids(&dir.join("kids.pid"))
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        pids(&dir.join("kids.pid")).len(),
        1,
        "the loop must not move on to its next iteration"
    );
    let inv = recorded(runtime, session).await;
    assert_eq!(inv.status.as_str(), "cancelled", "{inv:?}");
    let record = liveboard_record(runtime, session).await;
    assert_eq!(record["termination_reason"], "cancelled", "{record}");
    assert!(runtime.engine.tasks.running().is_empty());
}

/// Commands run in the start directory, so their pid files land here.
fn start_dir(home: &Path) -> PathBuf {
    clodex::paths::canonical_path(home).unwrap()
}

#[tokio::test]
async fn a_cancelled_call_stops_the_shell_and_everything_it_started() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let runtime = start(home.path(), &relay).await;
    let id = [7u8; 8];
    send_bash(&relay, id, json!({ "command": LOOP }), "v1.cancel");
    assert_cancelled(&runtime, &start_dir(home.path()), "v1.cancel", || {
        relay.cancel(&id)
    })
    .await;
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}

#[tokio::test]
async fn a_dropped_relay_link_stops_the_running_command() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let runtime = start(home.path(), &relay).await;
    send_bash(&relay, [8u8; 8], json!({ "command": LOOP }), "v1.drop");
    assert_cancelled(&runtime, &start_dir(home.path()), "v1.drop", || {
        relay.disconnect()
    })
    .await;
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}

#[tokio::test]
async fn a_command_moved_to_the_background_at_its_timeout_keeps_running() {
    let home = tempfile::tempdir().unwrap();
    let relay = FakeRelay::start(SECRET).await;
    let runtime = start(home.path(), &relay).await;
    let reply = relay
        .call_tool(
            "Bash",
            json!({ "command": LOOP, "timeout": 1500 }),
            "v1.timeout",
        )
        .await;
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("moved to the background with ID: "), "{text}");
    let task = text
        .split("with ID: ")
        .nth(1)
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .to_owned();
    let (shell, kid) = running_tree(&start_dir(home.path())).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        alive(&runtime, &[shell.clone(), kid.clone()]).await.len(),
        2,
        "Claude was told the task ID, so the command keeps running"
    );
    let stopped = relay
        .call_tool("TaskStop", json!({ "task_id": task }), "v1.timeout")
        .await;
    assert_eq!(stopped["result"]["isError"], false, "{stopped}");
    assert!(wait_all_gone(&runtime, &[shell, kid]).await.is_empty());
    runtime.shutdown.cancel();
    runtime.wait().await.unwrap();
}
