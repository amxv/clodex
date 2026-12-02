//! Supervises `cloudflared`, the outbound-only Cloudflare Tunnel connector.
//!
//! The connector token is handed over in the `TUNNEL_TOKEN` environment
//! variable of the child only, never on a command line or in a log.
//! Readiness comes from cloudflared's `/ready` metrics endpoint on loopback.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::process::Command;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    Starting,
    Ready,
    Reconnecting,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TunnelStatus {
    pub state: TunnelState,
    pub detail: String,
    pub restarts: u32,
}

impl TunnelStatus {
    pub fn new(state: TunnelState, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
            restarts: 0,
        }
    }
}

pub struct TunnelSpec {
    pub cloudflared: PathBuf,
    pub token: String,
    pub log_file: PathBuf,
}

pub fn find_cloudflared(configured: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = configured {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "cloudflared not found at {} (config: cloudflared)",
            path.display()
        );
    }
    if let Some(path) = crate::shell::which("cloudflared") {
        return Ok(path);
    }
    for candidate in [
        "/opt/homebrew/bin/cloudflared",
        "/usr/local/bin/cloudflared",
        "/usr/bin/cloudflared",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    bail!(
        "cloudflared is not installed. Install it (macOS: `brew install cloudflared`; Linux/Windows: \
         https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/) \
         or set `cloudflared = \"/path/to/cloudflared\"` in config.toml"
    )
}

fn free_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Run cloudflared until `cancel` fires, restarting it with backoff if it exits.
pub fn supervise(spec: TunnelSpec, cancel: CancellationToken) -> watch::Receiver<TunnelStatus> {
    let (tx, rx) = watch::channel(TunnelStatus::new(
        TunnelState::Starting,
        "starting cloudflared",
    ));
    tokio::spawn(async move {
        let mut restarts = 0u32;
        let mut backoff = Duration::from_secs(2);
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let outcome = run_once(&spec, &cancel, &tx, restarts).await;
            if cancel.is_cancelled() {
                break;
            }
            let detail = match outcome {
                Ok(code) => format!("cloudflared exited ({code}); restarting"),
                Err(e) => format!("cloudflared failed: {e:#}; retrying"),
            };
            tracing::warn!(%detail, "tunnel connector stopped");
            restarts += 1;
            let _ = tx.send(TunnelStatus {
                state: TunnelState::Reconnecting,
                detail,
                restarts,
            });
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = cancel.cancelled() => break,
            }
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
        let _ = tx.send(TunnelStatus {
            state: TunnelState::Stopped,
            detail: "stopped".into(),
            restarts,
        });
    });
    rx
}

async fn run_once(
    spec: &TunnelSpec,
    cancel: &CancellationToken,
    tx: &watch::Sender<TunnelStatus>,
    restarts: u32,
) -> Result<String> {
    let metrics_port = free_loopback_port()?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&spec.log_file)
        .with_context(|| format!("open {}", spec.log_file.display()))?;
    let log_err = log.try_clone()?;
    let mut cmd = Command::new(&spec.cloudflared);
    cmd.args([
        "tunnel",
        "--no-autoupdate",
        "--metrics",
        &format!("127.0.0.1:{metrics_port}"),
        "run",
    ])
    .env("TUNNEL_TOKEN", &spec.token)
    .stdin(Stdio::null())
    .stdout(Stdio::from(log))
    .stderr(Stdio::from(log_err))
    .kill_on_drop(true);
    crate::shell::new_process_group(&mut cmd);
    let mut child = cmd.spawn().context("start cloudflared")?;
    let pid = child.id();
    tracing::info!(pid, metrics_port, "cloudflared started");
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let ready_url = format!("http://127.0.0.1:{metrics_port}/ready");
    let mut last_ready = None;
    loop {
        tokio::select! {
            status = child.wait() => {
                let status = status?;
                return Ok(status.to_string());
            }
            _ = cancel.cancelled() => {
                stop_child(&mut child).await;
                return Ok("stopped".into());
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                let ready = matches!(http.get(&ready_url).send().await, Ok(r) if r.status().is_success());
                if last_ready != Some(ready) {
                    last_ready = Some(ready);
                    let status = if ready {
                        TunnelStatus { state: TunnelState::Ready, detail: "connected to Cloudflare".into(), restarts }
                    } else {
                        TunnelStatus { state: TunnelState::Starting, detail: "connecting to Cloudflare".into(), restarts }
                    };
                    tracing::info!(state = ?status.state, "tunnel");
                    let _ = tx.send(status);
                }
            }
        }
    }
}

async fn stop_child(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        crate::shell::terminate_tree(pid);
        if tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .is_ok()
        {
            return;
        }
        crate::shell::kill_tree(pid);
    }
    let _ = child.kill().await;
}
