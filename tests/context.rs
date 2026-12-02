//! What a conversation learns about this computer on its first calls: the
//! user's CLAUDE.md and skills once, a project's CLAUDE.md and skills the
//! first time it works there, and a hook (the Liveboard link copy) once.
//! Drives Bash, so Unix only, like tests/bash.rs.
#![cfg(unix)]

mod common;

use std::sync::{Arc, Mutex};

use clodex::context::ContextProvider;
use common::*;
use serde_json::{Value, json};

fn texts(reply: &Value) -> Vec<String> {
    reply["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["text"].as_str().map(str::to_owned))
        .collect()
}

fn skill(dir: &std::path::Path, name: &str, description: &str) {
    let dir = dir.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nsteps\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn first_calls_carry_claude_md_and_skills_once() {
    let claude = tempfile::tempdir().unwrap();
    std::fs::write(claude.path().join("CLAUDE.md"), "Never use em dashes.\n").unwrap();
    skill(&claude.path().join("skills"), "deploy", "Ship the site.");
    let t = engine_with_context(Some(ContextProvider::new(
        Some(claude.path().to_path_buf()),
        None,
    )));
    if t.engine.shell.is_err() {
        return;
    }
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    let _ = t.engine.on_first_call.set(Box::new(move |agent: &str| {
        record.lock().unwrap().push(agent.to_owned());
    }));
    let project = t.path("app");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("CLAUDE.md"), "project rules").unwrap();
    skill(&project.join(".claude/skills"), "release", "Cut a release.");
    let mcp = clodex::mcp::McpServer::new(t.engine.clone());

    let first = call_tool(&mcp, "Bash", json!({"command": "echo one"}), "v1.ctx").await;
    let all = texts(&first).join("\n");
    assert!(all.contains("one"), "{all}");
    assert!(all.contains("Never use em dashes."), "{all}");
    assert!(all.contains("- deploy: Ship the site."), "{all}");
    assert!(!all.contains("project rules"), "the global file only");

    // Moving into the project: told about its CLAUDE.md and skills, once.
    let cd = call_tool(&mcp, "Bash", json!({"command": "cd app"}), "v1.ctx").await;
    let all = texts(&cd).join("\n");
    assert!(
        !all.contains("Never use em dashes."),
        "global context is sent once"
    );
    assert!(all.contains("contains `CLAUDE.md`"), "{all}");
    assert!(all.contains("- release: Cut a release."), "{all}");
    let again = call_tool(&mcp, "Bash", json!({"command": "echo two"}), "v1.ctx").await;
    assert_eq!(texts(&again).len(), 1, "{again}");

    // Another chat gets its own first call.
    let other = call_tool(&mcp, "Bash", json!({"command": "echo x"}), "v1.other").await;
    assert!(texts(&other).join("\n").contains("Never use em dashes."));
    let agents = seen.lock().unwrap().clone();
    assert_eq!(
        agents,
        [
            clodex::tools::label_for("v1.ctx"),
            clodex::tools::label_for("v1.other")
        ]
    );
}
