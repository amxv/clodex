use std::time::Instant;

use clodex_auth_spike::tools::{MAX_TIMEOUT_MS, clamp_timeout, run_bash, truncate_output};

#[tokio::test]
async fn captures_stdout_stderr_and_exit_code() {
    let outcome = run_bash("echo out; echo err >&2; exit 3", None).await;
    assert_eq!(outcome.text, "out\nerr");
    assert_eq!(outcome.exit_code, Some(3));
    assert!(!outcome.timed_out);
}

#[tokio::test]
async fn runs_in_home_directory() {
    let outcome = run_bash("pwd", None).await;
    assert_eq!(outcome.text, std::env::var("HOME").unwrap());
}

#[tokio::test]
async fn kills_the_process_group_on_timeout() {
    let started = Instant::now();
    let outcome = run_bash("sleep 30 & sleep 30; echo never", Some(300)).await;
    assert!(outcome.timed_out);
    assert!(!outcome.text.contains("never"));
    assert!(started.elapsed().as_secs() < 5);
}

#[test]
fn timeout_is_capped_under_claude_ai_limit() {
    assert_eq!(clamp_timeout(None).as_millis(), 120_000);
    assert_eq!(
        clamp_timeout(Some(10_000_000)).as_millis(),
        u128::from(MAX_TIMEOUT_MS)
    );
}

#[test]
fn truncation_keeps_head_and_tail() {
    let text = format!("{}{}", "a".repeat(100), "b".repeat(100));
    let short = truncate_output(&text, 20);
    assert!(short.starts_with("aaaaaaaaaa\n"));
    assert!(short.ends_with("\nbbbbbbbbbb"));
    assert!(short.contains("[180 characters truncated]"));
    assert_eq!(truncate_output("hi", 20), "hi");
}
