//! The device link: one outbound WebSocket from clodex to its relay, kept
//! open while clodex runs. The relay sends each claude.ai MCP request down it
//! as a call frame; clodex answers it in process and sends the reply back.
//!
//! - Authenticated with the device secret in the upgrade request's
//!   `Authorization` header (never in the URL, never logged).
//! - clodex sends a `ping` text message every 20 s; the relay's runtime
//!   answers `pong` without waking the Durable Object. A link with no traffic
//!   for 60 s is treated as dead and reopened.
//! - Reconnects with backoff (1 s doubling to 30 s) until clodex stops.
//! - Before connecting, clodex uploads its tool list snapshot, which the
//!   relay serves while clodex is off.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::{self, Message, client::IntoClientRequest};
use tokio_util::sync::CancellationToken;

use super::frame::{self, CallId, Inbound};
use super::{
    DeviceApi, MIN_RELAY_PROTOCOL, RELAY_PROTOCOL, build_id, connect_url, relay_notice,
    require_secret, speaks_relay_protocol,
};
use crate::mcp::McpServer;
use crate::paths::Paths;
use crate::tools::{Engine, receive};

const PING_EVERY: Duration = Duration::from_secs(20);
const DEAD_AFTER: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Retry interval when the relay itself needs `clodex setup` (wrong secret, old relay).
const SETUP_BACKOFF: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Connecting,
    Connected,
    Reconnecting,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkStatus {
    pub state: LinkState,
    pub detail: String,
    pub reconnects: u32,
    /// Set when the deployed relay should be updated with `clodex setup`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_notice: Option<String>,
}

impl LinkStatus {
    pub fn new(state: LinkState, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
            reconnects: 0,
            relay_notice: None,
        }
    }
}

pub struct LinkSpec {
    pub relay_url: String,
    pub paths: Paths,
    pub server: McpServer,
    /// Collects the files that arrive for ReceiveFile.
    pub engine: Arc<Engine>,
}

/// Why a connection attempt or session ended.
enum Ended {
    /// clodex is stopping.
    Cancelled,
    /// Was connected, then the link dropped: reconnect quickly.
    Dropped(String),
    /// Could not connect: back off.
    Failed(String),
    /// The relay needs `clodex setup` (secret refused, protocol mismatch).
    NeedsSetup(String),
}

/// Keep the link open until `cancel` fires.
pub fn supervise(spec: LinkSpec, cancel: CancellationToken) -> watch::Receiver<LinkStatus> {
    let (tx, rx) = watch::channel(LinkStatus::new(
        LinkState::Connecting,
        "connecting to the relay",
    ));
    tokio::spawn(async move {
        let mut reconnects = 0u32;
        let mut backoff = Duration::from_secs(1);
        let mut snapshot_sent = false;
        let mut notice = None;
        loop {
            let ended = run_once(
                &spec,
                &cancel,
                &tx,
                reconnects,
                &mut snapshot_sent,
                &mut notice,
            )
            .await;
            let mut setup_needed = None;
            let (detail, wait) = match ended {
                Ended::Cancelled => break,
                Ended::Dropped(detail) => {
                    backoff = Duration::from_secs(1);
                    (detail, backoff)
                }
                Ended::Failed(detail) => {
                    let wait = backoff;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    (detail, wait)
                }
                Ended::NeedsSetup(detail) => {
                    setup_needed = Some(detail.clone());
                    (detail, SETUP_BACKOFF)
                }
            };
            tracing::warn!(%detail, retry_secs = wait.as_secs(), "relay link down");
            reconnects += 1;
            let _ = tx.send(LinkStatus {
                state: LinkState::Reconnecting,
                detail,
                reconnects,
                relay_notice: setup_needed.or_else(|| notice.clone()),
            });
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => break,
            }
        }
        let _ = tx.send(LinkStatus {
            state: LinkState::Stopped,
            detail: "stopped".into(),
            reconnects,
            relay_notice: None,
        });
    });
    rx
}

async fn run_once(
    spec: &LinkSpec,
    cancel: &CancellationToken,
    tx: &watch::Sender<LinkStatus>,
    reconnects: u32,
    snapshot_sent: &mut bool,
    notice: &mut Option<String>,
) -> Ended {
    // The secret is read on every attempt, so re-running setup takes effect
    // without restarting clodex.
    let secret = match require_secret(&spec.paths) {
        Ok(secret) => secret,
        Err(e) => return Ended::NeedsSetup(format!("{e:#}")),
    };
    if !*snapshot_sent {
        match prepare(spec, &secret).await {
            Ok(found) => {
                *snapshot_sent = true;
                *notice = found;
            }
            Err(Prepare::NeedsSetup(detail)) => return Ended::NeedsSetup(detail),
            Err(Prepare::Failed(detail)) => return Ended::Failed(detail),
        }
    }
    let connect = tokio::select! {
        result = connect(&spec.relay_url, &secret) => result,
        _ = cancel.cancelled() => return Ended::Cancelled,
    };
    let socket = match connect {
        Ok(socket) => socket,
        Err(ConnectError::Unauthorized) => {
            return Ended::NeedsSetup(
                "the relay did not accept this computer's secret; run `clodex setup`".into(),
            );
        }
        Err(ConnectError::Other(e)) => return Ended::Failed(format!("{e:#}")),
    };
    tracing::info!("relay link connected");
    let _ = tx.send(LinkStatus {
        state: LinkState::Connected,
        detail: "connected to the relay".into(),
        reconnects,
        relay_notice: notice.clone(),
    });
    serve(spec, socket, cancel).await
}

enum Prepare {
    NeedsSetup(String),
    Failed(String),
}

/// Check the relay speaks this link protocol, then upload the snapshot it
/// serves while clodex is off. Returns a notice when the relay works but
/// should be updated with `clodex setup`.
async fn prepare(spec: &LinkSpec, secret: &str) -> std::result::Result<Option<String>, Prepare> {
    let api = DeviceApi::new(&spec.relay_url, secret.to_owned())
        .map_err(|e| Prepare::Failed(format!("{e:#}")))?;
    let status = api.status().await.map_err(|e| {
        let text = format!("{e:#}");
        if text.contains("clodex setup") {
            Prepare::NeedsSetup(text)
        } else {
            Prepare::Failed(text)
        }
    })?;
    let notice = relay_notice(&status, MIN_RELAY_PROTOCOL..=RELAY_PROTOCOL, &build_id())
        .map_err(Prepare::NeedsSetup)?;
    if notice.is_some() {
        tracing::warn!(
            relay = %status.relay_build, local = %build_id(),
            "the relay was deployed by a different clodex version; `clodex setup` updates it"
        );
    }
    let snapshot = spec
        .server
        .snapshot()
        .await
        .map_err(|e| Prepare::Failed(format!("build the tool list: {e:#}")))?;
    api.upload_snapshot(&snapshot)
        .await
        .map_err(|e| Prepare::Failed(format!("{e:#}")))?;
    Ok(notice)
}

enum ConnectError {
    Unauthorized,
    Other(anyhow::Error),
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(relay_url: &str, secret: &str) -> std::result::Result<Socket, ConnectError> {
    let mut request = connect_url(relay_url)
        .into_client_request()
        .map_err(|e| ConnectError::Other(anyhow!(e).context("relay address")))?;
    let headers = request.headers_mut();
    let auth = format!("Bearer {secret}")
        .parse()
        .map_err(|_| ConnectError::Other(anyhow!("the relay secret is not valid header text")))?;
    headers.insert("authorization", auth);
    headers.insert(
        "x-clodex-version",
        http::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    let attempt = tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .map_err(|_| ConnectError::Other(anyhow!("timed out connecting to the relay")))?;
    match attempt {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response)) if response.status() == 401 => {
            Err(ConnectError::Unauthorized)
        }
        Err(tungstenite::Error::Http(response)) => Err(ConnectError::Other(anyhow!(
            "the relay refused the link (HTTP {})",
            response.status()
        ))),
        Err(e) => Err(ConnectError::Other(
            anyhow!(e).context("connect to the relay"),
        )),
    }
}

async fn serve(spec: &LinkSpec, socket: Socket, cancel: &CancellationToken) -> Ended {
    let (mut sink, mut stream) = socket.split();
    let (done_tx, mut done_rx) = mpsc::channel::<(CallId, Vec<u8>)>(64);
    let mut inflight: HashMap<CallId, AbortHandle> = HashMap::new();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_heard = Instant::now();
    let ended = loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = sink.send(Message::Close(None)).await;
                break Ended::Cancelled;
            }
            _ = ping.tick() => {
                if last_heard.elapsed() > DEAD_AFTER {
                    break Ended::Dropped("the relay stopped answering pings".into());
                }
                if let Err(e) = sink.send(Message::text("ping")).await {
                    break Ended::Dropped(format!("send to the relay: {e}"));
                }
            }
            Some((id, reply)) = done_rx.recv() => {
                inflight.remove(&id);
                if let Err(e) = sink.send(Message::binary(reply)).await {
                    break Ended::Dropped(format!("send to the relay: {e}"));
                }
            }
            message = stream.next() => {
                last_heard = Instant::now();
                match message {
                    None => break Ended::Dropped("the relay closed the link".into()),
                    Some(Err(e)) => break Ended::Dropped(format!("relay link error: {e}")),
                    Some(Ok(Message::Binary(bytes))) => match frame::decode(&bytes) {
                        Ok(Inbound::Call { id, headers, body }) => {
                            let server = spec.server.clone();
                            let done = done_tx.clone();
                            let task = tokio::spawn(async move {
                                let reply = server.handle(&headers, body).await;
                                let frame = frame::encode_reply(&id, reply.status, &reply.content_type, &reply.body);
                                let _ = done.send((id, frame)).await;
                            });
                            inflight.insert(id, task.abort_handle());
                        }
                        Ok(Inbound::Cancel { id }) => {
                            if let Some(task) = inflight.remove(&id) {
                                tracing::info!("claude.ai or the relay cancelled a call; stopping it");
                                task.abort();
                            }
                        }
                        Ok(Inbound::Upload { id }) => {
                            // Runs apart from the link: the bytes come over
                            // their own HTTPS request, so a dropped link does
                            // not interrupt them.
                            let transfer = receive::accept(spec.engine.clone(), id);
                            let cancel = cancel.clone();
                            tokio::spawn(async move { cancel.run_until_cancelled(transfer).await });
                        }
                        Err(e) => tracing::warn!(error = %e, "ignored a malformed frame from the relay"),
                    },
                    Some(Ok(Message::Close(frame))) => {
                        let reason = frame.map(|f| {
                            if u16::from(f.code) == 4000 {
                                "another clodex connected to this relay and replaced this one".to_owned()
                            } else {
                                format!("the relay closed the link ({}: {})", f.code, f.reason)
                            }
                        });
                        break Ended::Dropped(reason.unwrap_or_else(|| "the relay closed the link".into()));
                    }
                    Some(Ok(_)) => {} // pong, ping and text replies only prove the link is alive
                }
            }
        }
    };
    // Replies can no longer be delivered, so the calls are abandoned: dropping
    // them stops their commands, as when claude.ai cancels a call. When clodex
    // itself is stopping, its shutdown stops every command and records it as
    // killed instead.
    if !matches!(ended, Ended::Cancelled) {
        for task in inflight.into_values() {
            task.abort();
        }
    }
    ended
}

/// Fail fast with a clear message when the relay cannot be used at all
/// (`clodex start` runs this before starting the background runtime). A relay
/// that cannot be reached right now is not fatal: the runtime keeps retrying,
/// so that case returns a warning to show instead.
pub async fn preflight(relay_url: &str, secret: String) -> Result<Option<String>> {
    let api = DeviceApi::new(relay_url, secret)?;
    let status = match api.status().await {
        Ok(status) => status,
        Err(e) if format!("{e:#}").contains("clodex setup") => return Err(e),
        Err(e) => {
            return Ok(Some(format!("{e:#}; clodex will keep trying to connect")));
        }
    };
    if !speaks_relay_protocol(status.relay_protocol) {
        bail!(
            "the relay at {relay_url} is from a different clodex version (link protocol {}, need {MIN_RELAY_PROTOCOL}..={RELAY_PROTOCOL}). Run `clodex setup` to update it.",
            status.relay_protocol
        );
    }
    Ok(None)
}
