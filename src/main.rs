use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use clodex::access::{AccessPolicy, AccessVerifier};
use clodex::config::Config;
use clodex::daemon::{ServeOptions, serve};
use clodex::duration::parse_duration;
use clodex::history_cli::{self, HistoryArgs};
use clodex::paths::Paths;
use clodex::setup::{self, SetupOptions};
use clodex::tunnel::{TunnelSpec, find_cloudflared};
use clodex::{autostart, lifecycle, menubar};

/// Give claude.ai Claude Code style tools (Bash, Read, Edit, Write) on this computer.
#[derive(Parser, Debug)]
#[command(name = "clodex", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Provision or reuse the Cloudflare Tunnel, DNS and Access app (run once).
    Setup {
        /// Public hostname for the connector, e.g. clodex.example.com.
        #[arg(long)]
        hostname: Option<String>,
        /// The one email address allowed to sign in.
        #[arg(long)]
        email: Option<String>,
        /// Named Cloudflare Tunnel to create or reuse.
        #[arg(long)]
        tunnel_name: Option<String>,
        /// Name for a newly created Access application.
        #[arg(long, default_value = "clodex")]
        app_name: String,
        /// Loopback port of the MCP server (the tunnel routes here).
        #[arg(long)]
        mcp_port: Option<u16>,
        /// Loopback port of the Liveboard.
        #[arg(long)]
        liveboard_port: Option<u16>,
        /// Read the Cloudflare API token from stdin instead of CLOUDFLARE_API_TOKEN.
        #[arg(long)]
        api_token_stdin: bool,
        /// macOS: don't open the menu bar app or add it to login items.
        #[arg(long)]
        no_menu_bar: bool,
    },
    /// Start clodex in the background; claude.ai can reach this computer until it stops.
    Start {
        /// Initial working directory for Bash (default: the current directory).
        dir: Option<PathBuf>,
        /// Stop automatically after this long, e.g. 30m, 4h, 2d.
        #[arg(long)]
        ttl: Option<String>,
        /// Run in this terminal instead of the background (Ctrl-C stops it).
        #[arg(long)]
        foreground: bool,
    },
    /// Stop clodex, its tunnel connector and every command it started.
    Stop,
    /// Show whether clodex is running, its tunnel, TTL and background tasks.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Open the Liveboard (live commands, output and file changes) in a browser.
    Watch {
        /// Print a one-time Liveboard link instead of opening a browser.
        #[arg(long)]
        print: bool,
    },
    /// Show recorded activity (kept across restarts).
    History {
        /// How many entries to show.
        #[arg(long, default_value_t = 30)]
        last: usize,
        /// Only this conversation (the 4-character label).
        #[arg(long)]
        conversation: Option<String>,
        /// Show one entry in full, with its output and diff.
        #[arg(long)]
        id: Option<String>,
        /// List runtimes (start/stop times and reasons) instead.
        #[arg(long)]
        runs: bool,
        #[arg(long)]
        json: bool,
    },
    /// Start folder and launch-at-login settings used by the macOS menu bar app.
    Autostart {
        #[command(subcommand)]
        action: AutostartAction,
    },
    /// Open the macOS menu bar app (Clodex.app, installed next to clodex).
    Menu,
    /// Show where clodex keeps its files.
    Paths,
    /// Run the runtime in this process (used by `clodex start`).
    #[command(hide = true)]
    Serve {
        #[arg(long)]
        start_dir: PathBuf,
        #[arg(long)]
        ttl_secs: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
enum AutostartAction {
    /// Show the settings.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Set the folder the menu bar's Start uses.
    Folder { path: PathBuf },
    /// Start clodex when the menu bar app launches at login.
    Enable { path: Option<PathBuf> },
    /// Don't start clodex at login (the default).
    Disable,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(cli))
}

fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .with_ansi(false)
        .init();
}

async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::resolve()?;
    match cli.command {
        Command::Setup {
            hostname,
            email,
            tunnel_name,
            app_name,
            mcp_port,
            liveboard_port,
            api_token_stdin,
            no_menu_bar,
        } => {
            let (d_host, d_email, d_tunnel, d_mcp, d_lb) = setup::defaults(&paths);
            let hostname = hostname
                .or(d_host)
                .context("--hostname is required, e.g. --hostname clodex.example.com")?;
            let email = email
                .or(d_email)
                .context("--email is required: the one address allowed to sign in")?;
            let api_token = read_api_token(api_token_stdin)?;
            setup::run(
                &paths,
                SetupOptions {
                    hostname,
                    email,
                    tunnel_name: tunnel_name.unwrap_or(d_tunnel),
                    app_name,
                    mcp_port: mcp_port.unwrap_or(d_mcp),
                    liveboard_port: liveboard_port.unwrap_or(d_lb),
                    api_token,
                },
            )
            .await?;
            if let Err(e) = find_cloudflared(None) {
                println!("\nNote: {e}");
            }
            if cfg!(target_os = "macos") && !no_menu_bar {
                match menubar::enable() {
                    Ok(true) => println!(
                        "\nThe clodex menu bar app is open and starts at login (clodex itself stays off until you start it)."
                    ),
                    Ok(false) => {}
                    Err(e) => println!("\nNote: could not set up the menu bar app: {e:#}"),
                }
            }
            Ok(())
        }
        Command::Autostart { action } => {
            let prefs = match action {
                AutostartAction::Status { json } => {
                    let prefs = autostart::load(&paths)?;
                    if json {
                        println!("{}", serde_json::to_string(&prefs)?);
                        return Ok(());
                    }
                    prefs
                }
                AutostartAction::Folder { path } => autostart::set_folder(&paths, &path)?,
                AutostartAction::Enable { path } => {
                    autostart::set_enabled(&paths, true, path.as_deref())?
                }
                AutostartAction::Disable => autostart::set_enabled(&paths, false, None)?,
            };
            println!(
                "start folder:            {}",
                prefs.start_folder.as_deref().unwrap_or("(home)")
            );
            println!(
                "launch tunnel at login:  {}",
                if prefs.launch_tunnel_at_login {
                    "on"
                } else {
                    "off"
                }
            );
            Ok(())
        }
        Command::Menu => menubar::open(),
        Command::Start {
            dir,
            ttl,
            foreground,
        } => {
            let config = Config::load(&paths)?;
            let ttl = ttl.as_deref().map(parse_duration).transpose()?;
            if foreground {
                init_logging();
                let dir = match dir {
                    Some(d) => d,
                    None => std::env::current_dir()?,
                };
                let reason = serve_runtime(paths, config, dir, ttl).await?;
                eprintln!("clodex stopped: {reason}");
                Ok(())
            } else {
                lifecycle::start(&paths, &config, dir, ttl).await
            }
        }
        Command::Stop => lifecycle::stop(&paths).await,
        Command::Status { json } => lifecycle::status(&paths, json).await,
        Command::Watch { print } => lifecycle::watch(&paths, print).await,
        Command::History {
            last,
            conversation,
            id,
            runs,
            json,
        } => history_cli::run(
            &paths,
            HistoryArgs {
                last,
                conversation,
                id,
                runs,
                json,
            },
        ),
        Command::Paths => {
            println!("config: {}", paths.config_dir.display());
            println!("state:  {}", paths.state_dir.display());
            println!("history: {}", paths.history_db().display());
            println!("log:    {}", paths.daemon_log().display());
            Ok(())
        }
        Command::Serve {
            start_dir,
            ttl_secs,
        } => {
            init_logging();
            let config = Config::load(&paths)?;
            let ttl = ttl_secs.map(std::time::Duration::from_secs);
            let reason = serve_runtime(paths, config, start_dir, ttl).await?;
            tracing::info!(%reason, "exiting");
            Ok(())
        }
    }
}

async fn serve_runtime(
    paths: Paths,
    config: Config,
    start_dir: PathBuf,
    ttl: Option<std::time::Duration>,
) -> Result<String> {
    let token = std::fs::read_to_string(paths.tunnel_token_file())
        .with_context(|| {
            format!(
                "read {} (run `clodex setup`)",
                paths.tunnel_token_file().display()
            )
        })?
        .trim()
        .to_owned();
    let cloudflared = find_cloudflared(config.cloudflared.as_deref())?;
    let policy = AccessPolicy::new(
        &config.team_domain,
        &config.access_aud,
        &config.allowed_email,
    );
    let verifier = Arc::new(AccessVerifier::new(policy)?);
    let keys = verifier
        .refresh()
        .await
        .context("fetch the Cloudflare Access signing keys")?;
    tracing::info!(issuer = %verifier.policy().issuer, keys, "loaded Access signing keys");
    let tunnel = TunnelSpec {
        cloudflared,
        token,
        log_file: paths.cloudflared_log(),
    };
    serve(
        paths,
        config,
        verifier,
        ServeOptions {
            start_dir,
            ttl,
            tunnel: Some(tunnel),
        },
    )
    .await
}

/// The Cloudflare API token never travels on the command line.
fn read_api_token(from_stdin: bool) -> Result<String> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let token = line.trim().to_owned();
        if token.is_empty() {
            bail!("no API token on stdin");
        }
        return Ok(token);
    }
    if let Ok(token) = std::env::var("CLOUDFLARE_API_TOKEN")
        && !token.trim().is_empty()
    {
        return Ok(token.trim().to_owned());
    }
    if std::io::stdin().is_terminal() {
        eprintln!(
            "clodex setup needs a Cloudflare API token (see README: Setup for the permissions)."
        );
        let token = rpassword::prompt_password("Cloudflare API token (input hidden): ")?;
        if !token.trim().is_empty() {
            return Ok(token.trim().to_owned());
        }
    }
    bail!("provide a Cloudflare API token in CLOUDFLARE_API_TOKEN or with --api-token-stdin")
}
