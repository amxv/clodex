//! `clodex start | stop | status | watch`: the CLI side of the runtime.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::config::Config;
use crate::duration::{format_duration, now_ms};
use crate::paths::Paths;
use crate::runtime_file::RuntimeFile;

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .expect("http client")
}

/// The running runtime, if `runtime.json` points at a live one.
pub async fn running(paths: &Paths) -> Result<Option<RuntimeFile>> {
    let Some(rt) = RuntimeFile::read(paths)? else {
        return Ok(None);
    };
    let alive = http()
        .get(rt.control_url("/healthz"))
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success());
    match alive {
        Some(response) => {
            let body: Value = response.json().await.unwrap_or_default();
            if body["runtime_id"] == rt.runtime_id {
                Ok(Some(rt))
            } else {
                Ok(None)
            }
        }
        None => Ok(None),
    }
}

async fn control_get(rt: &RuntimeFile, path: &str) -> Result<Value> {
    let response = http()
        .get(rt.control_url(path))
        .bearer_auth(&rt.control_token)
        .send()
        .await?
        .error_for_status()?;
    Ok(response.json().await?)
}

async fn control_post(rt: &RuntimeFile, path: &str) -> Result<Value> {
    let response = http()
        .post(rt.control_url(path))
        .bearer_auth(&rt.control_token)
        .send()
        .await?
        .error_for_status()?;
    Ok(response.json().await?)
}

pub async fn start(
    paths: &Paths,
    config: &Config,
    dir: Option<PathBuf>,
    ttl: Option<Duration>,
) -> Result<()> {
    if let Some(rt) = running(paths).await? {
        bail!(
            "clodex is already running (started in {}). Run `clodex stop` first.",
            rt.start_dir
        );
    }
    paths.ensure()?;
    if !lock_is_free(paths) {
        bail!("another clodex runtime is still shutting down; try again in a moment");
    }
    let dir = match dir {
        Some(d) => d,
        None => std::env::current_dir()?,
    };
    if !dir.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    // Nothing runs, so this is the moment to finish a move to ~/Applications.
    let moved = crate::layout::adopt_or_warn();
    let exe = match &moved {
        Some(moved) => moved.cli(),
        None => std::env::current_exe().context("locate the clodex binary")?,
    };
    let result = launch(paths, config, &exe, &dir, ttl).await;
    if let Some(moved) = moved {
        moved.reopen_menubar();
    }
    result
}

/// Start the runtime from `exe` and wait until it is connected.
async fn launch(
    paths: &Paths,
    config: &Config,
    exe: &Path,
    dir: &Path,
    ttl: Option<Duration>,
) -> Result<()> {
    let secret = crate::relay::require_secret(paths)?;
    if let Some(warning) = crate::relay::link::preflight(&config.relay_url, secret).await? {
        eprintln!("clodex: {warning}");
    }
    paths.ensure()?;
    RuntimeFile::remove(paths);

    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.daemon_log())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("serve").arg("--start-dir").arg(dir);
    if let Some(ttl) = ttl {
        cmd.arg("--ttl-secs").arg(ttl.as_secs().to_string());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    detach(&mut cmd);
    let mut child = cmd.spawn().context("start the clodex runtime")?;

    let deadline = Instant::now() + Duration::from_secs(45);
    let mut announced = false;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!(
                "the clodex runtime exited during startup ({status}). Last log lines from {}:\n{}",
                paths.daemon_log().display(),
                tail_file(&paths.daemon_log(), 12)
            );
        }
        if let Some(rt) = running(paths).await? {
            let state = control_get(&rt, "/control/status")
                .await
                .unwrap_or_default();
            let link = state["relay"]["state"].as_str().unwrap_or("");
            if link == "connected" {
                print_started(&rt, config);
                return Ok(());
            }
            if !announced {
                eprintln!("clodex: runtime up, connecting to the relay...");
                announced = true;
            }
        }
        if Instant::now() > deadline {
            eprintln!(
                "clodex: started, but the relay link has not connected yet. Check `clodex status` and {}",
                paths.daemon_log().display()
            );
            if let Some(rt) = running(paths).await? {
                print_started(&rt, config);
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// True when no runtime holds `daemon.lock`.
pub fn lock_is_free(paths: &Paths) -> bool {
    use fs2::FileExt;
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock_file())
    else {
        return true;
    };
    let free = file.try_lock_exclusive().is_ok();
    if free {
        let _ = FileExt::unlock(&file);
    }
    free
}

fn print_started(rt: &RuntimeFile, config: &Config) {
    println!("clodex is running.");
    println!("  connector URL: {}", config.mcp_url());
    println!("  start dir:     {}", rt.start_dir);
    match rt.expires_at {
        Some(at) => println!(
            "  stops in:      {}",
            format_duration(Duration::from_millis((at - now_ms()).max(0) as u64))
        ),
        None => println!("  stops:         when you run `clodex stop`"),
    }
    println!(
        "  watch:         clodex watch   (Liveboard at http://127.0.0.1:{}/)",
        rt.liveboard_port
    );
}

/// Run `cmd` in its own session (Unix) or detached process group (Windows),
/// so it outlives the terminal or process that started it.
pub fn detach(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid(2) is async-signal-safe; it detaches the runtime from
        // the terminal's session so closing the terminal does not stop it.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

pub async fn stop(paths: &Paths) -> Result<()> {
    let Some(rt) = RuntimeFile::read(paths)? else {
        println!("clodex is not running.");
        return Ok(());
    };
    if running(paths).await?.is_none() {
        RuntimeFile::remove(paths);
        println!("clodex is not running.");
        return Ok(());
    }
    control_post(&rt, "/control/stop")
        .await
        .context("ask clodex to stop")?;
    // Stopped means the process is gone: it holds the runtime lock until it exits.
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if running(paths).await?.is_none() && lock_is_free(paths) {
            println!(
                "clodex stopped. claude.ai and Gemini can no longer reach this computer; their tool calls now get a \"clodex is off\" reply."
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    eprintln!(
        "clodex: the runtime did not stop in time; killing process {}",
        rt.pid
    );
    crate::process_tree::kill_pid_tree(rt.pid);
    RuntimeFile::remove(paths);
    Ok(())
}

pub async fn status(paths: &Paths, json: bool) -> Result<()> {
    let config = Config::load(paths).ok();
    let rt = running(paths).await?;
    let state = match &rt {
        Some(rt) => Some(control_get(rt, "/control/status").await?),
        None => None,
    };
    let live_relay_notice = state
        .as_ref()
        .and_then(|s| s["relay"]["relay_notice"].as_str())
        .map(str::to_owned);
    let automatic = crate::autostart::load(paths)
        .map(|p| p.automatic_updates)
        .unwrap_or(true);
    let update = crate::update::summary(
        &crate::update::UpdateState::load(paths),
        automatic,
        live_relay_notice,
        &paths.update_log(),
    );
    if json {
        let out = serde_json::json!({
            "running": rt.is_some(),
            "connector_url": config.as_ref().map(Config::mcp_url),
            "state": state,
            "update": update,
            "notices": update.notices,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    match &config {
        Some(c) => println!("connector URL: {}", c.mcp_url()),
        None => println!("not set up: run `clodex setup`"),
    }
    let (Some(rt), Some(state)) = (rt, state) else {
        println!("status:        stopped");
        print_update(&update);
        return Ok(());
    };
    let relay = &state["relay"];
    println!(
        "status:        running (pid {}, version {})",
        rt.pid, rt.version
    );
    println!("start dir:     {}", rt.start_dir);
    println!(
        "relay link:    {} ({})",
        relay["state"].as_str().unwrap_or("?"),
        relay["detail"].as_str().unwrap_or("")
    );
    println!(
        "up for:        {}",
        format_duration(Duration::from_millis(
            (now_ms() - rt.started_at).max(0) as u64
        ))
    );
    match rt.expires_at {
        Some(at) => println!(
            "stops in:      {}",
            format_duration(Duration::from_millis((at - now_ms()).max(0) as u64))
        ),
        None => println!("TTL:           none"),
    }
    if let Some(tasks) = state["background_tasks"]
        .as_array()
        .filter(|t| !t.is_empty())
    {
        println!("background tasks:");
        for task in tasks {
            println!(
                "  {}  [{}] {}",
                task["id"].as_str().unwrap_or(""),
                task["conversation"].as_str().unwrap_or(""),
                task["label"].as_str().unwrap_or("")
            );
        }
    }
    println!(
        "liveboard:     http://127.0.0.1:{}/ (clodex watch)",
        rt.liveboard_port
    );
    print_update(&update);
    Ok(())
}

fn print_update(update: &crate::update::Summary) {
    let mode = if update.automatic {
        "automatic"
    } else {
        "manual (`clodex update --auto on` to automate)"
    };
    println!(
        "version:       v{} ({}; updates {mode})",
        update.current_version, update.line
    );
    for notice in &update.notices {
        println!("note:          {notice}");
    }
}

/// `clodex liveboard-port [PORT]`: show or change the Liveboard's port.
pub async fn liveboard_port(paths: &Paths, port: Option<u16>) -> Result<()> {
    let mut config = Config::load(paths)?;
    let Some(port) = port else {
        println!("{}", config.liveboard_port);
        return Ok(());
    };
    if port == 0 {
        bail!("choose a port from 1 to 65535");
    }
    config.liveboard_port = port;
    config.save(paths)?;
    println!("The Liveboard will be at http://127.0.0.1:{port}/");
    if let Some(rt) = running(paths).await?
        && rt.liveboard_port != port
    {
        println!(
            "clodex is running on port {} now; the new port applies the next time it starts.",
            rt.liveboard_port
        );
    }
    Ok(())
}

pub async fn watch(paths: &Paths, print_only: bool) -> Result<()> {
    let Some(rt) = running(paths).await? else {
        bail!(
            "clodex is not running. Start it with `clodex start`; past activity is in `clodex history`."
        );
    };
    let url = format!("http://127.0.0.1:{}/", rt.liveboard_port);
    if print_only {
        println!("{url}");
        return Ok(());
    }
    if open_browser(&url).is_err() {
        println!("Open the Liveboard at {url}");
    } else {
        println!("Opened the Liveboard in your browser.");
    }
    Ok(())
}

pub fn open_browser(url: &str) -> Result<()> {
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).status()
    } else if cfg!(windows) {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .status()
    } else {
        std::process::Command::new("xdg-open")
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    }?;
    if !status.success() {
        bail!("browser opener failed");
    }
    Ok(())
}

pub fn tail_file(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}
