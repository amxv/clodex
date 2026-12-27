//! Bash and TaskStop. Needs a POSIX shell, so Unix only (Windows uses Git
//! Bash, which the cross-built Windows test run cannot provide).
#![cfg(unix)]

mod common;

use std::time::{Duration, Instant};

use agent_tools::ToolOutput;
use clodex::events::Status;
use clodex::tools::bash::{BashRequest, run_bash, task_stop};
use common::*;

fn req(command: &str) -> BashRequest {
    BashRequest {
        app: Default::default(),
        command: command.to_owned(),
        timeout_ms: None,
        description: None,
        run_in_background: false,
    }
}

async fn bash(t: &TestEngine, conv: &str, command: &str) -> ToolOutput {
    run_bash(&t.engine, conv, req(command)).await
}

#[tokio::test]
async fn captures_output_in_order_and_exit_codes() {
    let t = engine();
    let out = bash(&t, "c", "echo out; echo err >&2; echo again").await;
    assert_eq!(out, ToolOutput::ok("out\nerr\nagain"));
    let fail = bash(&t, "c", "echo broke >&2; exit 3").await;
    assert_eq!(fail, ToolOutput::error("Exit code 3\nbroke"));
    let empty = bash(&t, "c", "true").await;
    assert_eq!(empty, ToolOutput::ok("Tool ran without output or errors"));
    let grep = bash(&t, "c", "echo abc | grep zzz").await;
    assert!(!grep.is_error, "grep exit 1 is a normal result: {grep:?}");
}

#[tokio::test]
async fn working_directory_persists_per_conversation() {
    let t = engine();
    std::fs::create_dir_all(t.path("sub")).unwrap();
    let start = t.work().display().to_string();
    assert_eq!(bash(&t, "a", "pwd").await.text, start);
    bash(&t, "a", "cd sub").await;
    let sub = std::fs::canonicalize(t.path("sub")).unwrap();
    assert_eq!(bash(&t, "a", "pwd").await.text, sub.display().to_string());
    // Another conversation keeps its own directory.
    assert_eq!(bash(&t, "b", "pwd").await.text, start);
    // A failing command does not move the directory.
    let failed = bash(&t, "b", "cd sub && false").await;
    assert!(failed.is_error && failed.text.contains("Shell cwd remains"));
    assert_eq!(bash(&t, "b", "pwd").await.text, start);
    // Environment variables do not persist.
    bash(&t, "a", "export CLODEX_TEST_VAR=1").await;
    assert_eq!(
        bash(&t, "a", "echo ${CLODEX_TEST_VAR:-unset}").await.text,
        "unset"
    );
}

#[tokio::test]
async fn long_output_goes_to_a_file_with_a_preview() {
    let t = engine();
    let out = bash(&t, "c", "for i in $(seq 1 8000); do echo line-$i; done").await;
    assert!(!out.is_error);
    assert!(
        out.text.starts_with("Output too large ("),
        "{}",
        &out.text[..80]
    );
    let path = out
        .text
        .split("Full output saved to: ")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let full = std::fs::read_to_string(path).unwrap();
    assert!(full.contains("line-8000"));
}

#[tokio::test]
async fn sleep_commands_are_stopped_at_their_timeout() {
    let t = engine();
    let started = Instant::now();
    let out = run_bash(
        &t.engine,
        "c",
        BashRequest {
            app: Default::default(),
            command: "sleep 30".into(),
            timeout_ms: Some(300.0),
            description: None,
            run_in_background: false,
        },
    )
    .await;
    assert!(
        out.is_error && out.text.starts_with("Command timed out after"),
        "{out:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn other_commands_move_to_the_background_at_their_timeout() {
    let t = engine();
    let out = run_bash(
        &t.engine,
        "c",
        BashRequest {
            app: Default::default(),
            command: "echo started; sleep 2; echo finished".into(),
            timeout_ms: Some(500.0),
            description: Some("Slow job".into()),
            run_in_background: false,
        },
    )
    .await;
    assert!(!out.is_error);
    assert!(out.text.starts_with(
        "Command did not complete within its 0.5s timeout and was moved to the background with ID: "
    ));
    let path = out
        .text
        .split("Output is being written to: ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    tokio::time::sleep(Duration::from_secs(4)).await;
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("started") && text.contains("finished"));
    assert!(text.contains("[clodex] background command exited with code 0"));
    // The conversation is told on its next call.
    let next = clodex::tools::Engine::take_notices(&t.engine, "c");
    assert_eq!(next.len(), 1);
    assert!(next[0].contains("Slow job") && next[0].contains("exited with code 0"));
}

#[tokio::test]
async fn background_tasks_run_and_stop() {
    let t = engine();
    let out = run_bash(
        &t.engine,
        "c",
        BashRequest {
            app: Default::default(),
            command: "sleep 60 & sleep 60; echo never".into(),
            timeout_ms: None,
            description: Some("Long sleeper".into()),
            run_in_background: true,
        },
    )
    .await;
    assert!(
        out.text
            .starts_with("Command running in background with ID: ")
    );
    let id = out.text["Command running in background with ID: ".len()..]
        .split('.')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(t.engine.tasks.running().len(), 1);
    let started = Instant::now();
    let stopped = task_stop(&t.engine, "c", &id).await;
    assert_eq!(
        stopped,
        ToolOutput::ok(format!("Successfully stopped task: {id} (Long sleeper)"))
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(t.engine.tasks.running().is_empty());
    let again = task_stop(&t.engine, "c", &id).await;
    assert!(again.is_error && again.text.contains("is not running"));
    let unknown = task_stop(&t.engine, "c", "nope").await;
    assert!(unknown.is_error && unknown.text.starts_with("No task found with ID: nope"));
    let list = t.history.list(&Default::default()).unwrap();
    let bash = list.iter().find(|i| i.tool == "Bash").unwrap();
    assert_eq!(bash.status, Status::Killed);
}

#[tokio::test]
async fn shutdown_kills_running_commands() {
    let t = engine();
    let engine = t.engine.clone();
    let job = tokio::spawn(async move { run_bash(&engine, "c", req("sleep 60")).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    t.engine.shutdown().await;
    let out = job.await.unwrap();
    assert!(out.is_error, "{out:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn output_is_recorded_for_history_and_liveboard() {
    let t = engine();
    let mut events = t.engine.recorder.subscribe();
    bash(&t, "c", "echo visible-output").await;
    let list = t.history.list(&Default::default()).unwrap();
    let inv = t.history.get(&list[0].id).unwrap().unwrap();
    assert_eq!(inv.status, Status::Ok);
    assert_eq!(inv.exit_code, Some(0));
    assert_eq!(t.history.output_text(inv.seq).unwrap(), "visible-output\n");
    let mut saw_chunk = false;
    while let Ok(event) = events.try_recv() {
        if let clodex::events::EventKind::Output { chunks, .. } = event.kind {
            saw_chunk |= chunks.iter().any(|c| c.text.contains("visible-output"));
        }
    }
    assert!(saw_chunk);
}

#[tokio::test]
async fn a_background_command_nobody_waits_for_stops_counting_as_running() {
    let t = engine();
    let mut request = req("sleep 1");
    request.run_in_background = true;
    let started = run_bash(&t.engine, "c", request).await;
    assert!(!started.is_error, "{started:?}");
    assert_eq!(t.engine.tasks.running_count(), 1);
    let before = t.engine.activity_snapshot().last_activity_ms;
    let deadline = Instant::now() + Duration::from_secs(10);
    while t.engine.tasks.running_count() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Ended with no one subscribed to its end: it must not stay "running"
    // (that would block automatic updates and make shutdown kill a stale pid).
    assert_eq!(t.engine.tasks.running_count(), 0);
    assert!(t.engine.tasks.running().is_empty());
    let after = t.engine.activity_snapshot();
    assert!(!after.busy());
    assert!(
        after.last_activity_ms > before,
        "its end counts as activity"
    );
}

fn exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// TaskStop (and every other stop) reaches children that ignore SIGTERM and
/// children that moved to a process group of their own.
#[tokio::test]
async fn stopping_reaches_children_that_ignore_sigterm_or_leave_the_group() {
    let t = engine();
    let mut request = req(
        "sh -c 'trap \"\" TERM; echo $$ > stubborn.pid; while :; do sleep 1; done' & \
         perl -e 'setpgrp(0, 0); open(F, \">escaped.pid\"); print F $$; close(F); exec \"sleep\", \"60\"' & \
         wait",
    );
    request.run_in_background = true;
    let out = run_bash(&t.engine, "c", request).await;
    let id = out.text["Command running in background with ID: ".len()..]
        .split('.')
        .next()
        .unwrap()
        .to_owned();
    let read = |name: &str| -> Option<i32> {
        std::fs::read_to_string(t.path(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while (read("stubborn.pid").is_none() || read("escaped.pid").is_none())
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (stubborn, escaped) = (read("stubborn.pid").unwrap(), read("escaped.pid").unwrap());
    assert!(exists(stubborn) && exists(escaped));
    // SAFETY: getpgid only reads the target's process group.
    assert_eq!(unsafe { libc::getpgid(escaped) }, escaped, "left the group");

    let stopped = task_stop(&t.engine, "c", &id).await;
    assert!(!stopped.is_error, "{stopped:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while (exists(stubborn) || exists(escaped)) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!exists(stubborn), "a child that ignores SIGTERM survived");
    assert!(
        !exists(escaped),
        "a child in its own process group survived"
    );
}
