//! The clodex runtime: MCP server, Liveboard, tunnel connector, TTL and
//! shutdown, all owned by one long-lived process (`clodex serve`, started in
//! the background by `clodex start`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::access::AccessVerifier;
use crate::config::Config;
use crate::duration::now_ms;
use crate::history::{History, RuntimeRecord};
use crate::liveboard::{LiveboardState, build_liveboard_app};
use crate::mcp::{build_mcp_app, require_loopback};
use crate::paths::Paths;
use crate::recorder::{Recorder, new_id, new_secret};
use crate::redact::Redactor;
use crate::runtime_file::RuntimeFile;
use crate::shell::Shell;
use crate::tools::Engine;
use crate::tunnel::{TunnelSpec, TunnelState, TunnelStatus};

pub struct ServeOptions {
    pub start_dir: PathBuf,
    pub ttl: Option<Duration>,
    /// The tunnel connector to supervise. Tests run without one.
    pub tunnel: Option<TunnelSpec>,
}

/// Handle for a runtime started with [`start_runtime`].
pub struct Runtime {
    pub runtime_file: RuntimeFile,
    pub shutdown: CancellationToken,
    pub engine: Arc<Engine>,
    done: tokio::task::JoinHandle<Result<String>>,
}

impl Runtime {
    /// Wait until the runtime has stopped; returns the stop reason.
    pub async fn wait(self) -> Result<String> {
        self.done.await.context("runtime task panicked")?
    }
}

/// Run until stopped (control API, signal or TTL).
pub async fn serve(
    paths: Paths,
    config: Config,
    verifier: Arc<AccessVerifier>,
    options: ServeOptions,
) -> Result<String> {
    let runtime = start_runtime(paths, config, verifier, options).await?;
    let shutdown = runtime.shutdown.clone();
    tokio::spawn(async move {
        wait_for_signal().await;
        shutdown.cancel();
    });
    runtime.wait().await
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut hup = signal(SignalKind::hangup()).expect("SIGHUP handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub async fn start_runtime(
    paths: Paths,
    config: Config,
    verifier: Arc<AccessVerifier>,
    options: ServeOptions,
) -> Result<Runtime> {
    paths.ensure()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock_file())
        .context("open daemon lock")?;
    if lock.try_lock_exclusive().is_err() {
        bail!(
            "clodex is already running (lock held on {})",
            paths.lock_file().display()
        );
    }
    let start_dir = std::fs::canonicalize(&options.start_dir)
        .with_context(|| format!("start directory {}", options.start_dir.display()))?;
    let start_dir = strip_verbatim(start_dir);
    if !start_dir.is_dir() {
        bail!("{} is not a directory", start_dir.display());
    }

    let mcp_addr: SocketAddr = ([127, 0, 0, 1], config.mcp_port).into();
    let liveboard_addr: SocketAddr = ([127, 0, 0, 1], config.liveboard_port).into();
    require_loopback(&mcp_addr)?;
    require_loopback(&liveboard_addr)?;
    let mcp_listener = tokio::net::TcpListener::bind(mcp_addr)
        .await
        .with_context(|| {
            format!(
                "bind {mcp_addr} (is another program using port {}?)",
                config.mcp_port
            )
        })?;
    let liveboard_listener = tokio::net::TcpListener::bind(liveboard_addr)
        .await
        .with_context(|| {
            format!(
                "bind {liveboard_addr} (is another program using port {}?)",
                config.liveboard_port
            )
        })?;

    let runtime_id = new_id(10);
    let started_at = now_ms();
    let expires_at = options.ttl.map(|ttl| started_at + ttl.as_millis() as i64);
    let control_token = new_secret();

    let history = History::open(&paths.history_db())?;
    let retention_ms = i64::from(config.history_retention_days) * 86_400_000;
    let pruned = history.prune(started_at - retention_ms)?;
    let interrupted = history.interrupt_stale(&runtime_id, started_at)?;
    prune_task_files(
        &paths,
        Duration::from_secs(u64::from(config.history_retention_days.min(7)) * 86_400),
    );
    history.start_runtime(&RuntimeRecord {
        id: runtime_id.clone(),
        started_at,
        expires_at,
        stopped_at: None,
        stop_reason: None,
        start_dir: start_dir.to_string_lossy().into_owned(),
    })?;
    tracing::info!(%runtime_id, pruned, interrupted, "history ready");

    let redactor = Redactor::new();
    redactor.add_secret(&control_token);
    if let Some(tunnel) = &options.tunnel {
        redactor.add_secret(&tunnel.token);
    }
    let recorder = Recorder::new(runtime_id.clone(), Some(history.clone()), redactor);
    let shell = Shell::detect().map_err(|e| e.to_string());
    if let Err(e) = &shell {
        tracing::warn!(error = %e, "Bash is unavailable");
    }
    let prefs = crate::prefs::PreferencesStore::new(paths.liveboard_preferences());
    let engine = Engine::new(recorder, start_dir.clone(), shell, paths.tasks_dir(), prefs);

    let shutdown = CancellationToken::new();
    let stop_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let tunnel_rx = match options.tunnel {
        Some(spec) => crate::tunnel::supervise(spec, shutdown.child_token()),
        None => {
            watch::channel(TunnelStatus::new(
                TunnelState::Stopped,
                "no tunnel (test runtime)",
            ))
            .1
        }
    };

    let runtime_file = RuntimeFile {
        pid: std::process::id(),
        runtime_id: runtime_id.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        started_at,
        expires_at,
        start_dir: start_dir.to_string_lossy().into_owned(),
        public_host: config.public_host.clone(),
        mcp_port: config.mcp_port,
        liveboard_port: config.liveboard_port,
        control_token: control_token.clone(),
    };
    let public_state = json!({
        "runtime_id": runtime_id,
        "version": runtime_file.version,
        "pid": runtime_file.pid,
        "started_at": started_at,
        "expires_at": expires_at,
        "start_dir": runtime_file.start_dir,
        "public_url": config.mcp_url(),
        "mcp_port": config.mcp_port,
    });
    let live_state = LiveboardState::new(
        engine.clone(),
        config.liveboard_port,
        control_token,
        public_state,
        tunnel_rx,
        shutdown.clone(),
        stop_reason.clone(),
    );

    let mcp_app = build_mcp_app(engine.clone(), verifier, &config.public_host);
    let liveboard_app = build_liveboard_app(live_state);
    let mcp_shutdown = shutdown.clone();
    let mcp_server = tokio::spawn(async move {
        axum::serve(mcp_listener, mcp_app)
            .with_graceful_shutdown(async move { mcp_shutdown.cancelled().await })
            .await
    });
    let lb_shutdown = shutdown.clone();
    let liveboard_server = tokio::spawn(async move {
        axum::serve(liveboard_listener, liveboard_app)
            .with_graceful_shutdown(async move { lb_shutdown.cancelled().await })
            .await
    });

    if let Some(expires_at) = expires_at {
        let ttl_shutdown = shutdown.clone();
        let ttl_reason = stop_reason.clone();
        tokio::spawn(async move {
            // Compare against the wall clock so time asleep counts toward the TTL.
            loop {
                let left = expires_at - now_ms();
                if left <= 0 {
                    ttl_reason
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .get_or_insert_with(|| "TTL expired".to_owned());
                    tracing::info!("TTL expired; stopping");
                    ttl_shutdown.cancel();
                    break;
                }
                let step = Duration::from_millis(left.clamp(10, 5_000) as u64);
                tokio::select! {
                    _ = tokio::time::sleep(step) => {}
                    _ = ttl_shutdown.cancelled() => break,
                }
            }
        });
    }

    runtime_file.write(&paths)?;
    tracing::info!(
        %runtime_id, mcp = %mcp_addr, liveboard = %liveboard_addr, start_dir = %start_dir.display(),
        "clodex running"
    );

    let done_paths = paths.clone();
    let done_engine = engine.clone();
    let done_shutdown = shutdown.clone();
    let done_runtime_id = runtime_id.clone();
    let done = tokio::spawn(async move {
        let _lock = lock;
        done_shutdown.cancelled().await;
        let reason = stop_reason
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| "stopped by signal".to_owned());
        tracing::info!(%reason, "stopping");
        done_engine.shutdown().await;
        let _ = tokio::time::timeout(Duration::from_secs(10), async {
            let _ = mcp_server.await;
            let _ = liveboard_server.await;
        })
        .await;
        history.stop_runtime(&done_runtime_id, now_ms(), &reason)?;
        RuntimeFile::remove(&done_paths);
        tracing::info!(%reason, "stopped");
        Ok(reason)
    });

    Ok(Runtime {
        runtime_file,
        shutdown,
        engine,
        done,
    })
}

/// Windows canonical paths start with `\\?\`; show and use the plain form.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// Remove background-command output files older than `max_age`.
fn prune_task_files(paths: &Paths, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(paths.tasks_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
