use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use clodex_auth_spike::access::{AccessPolicy, AccessVerifier};
use clodex_auth_spike::{build_app, require_loopback};

/// clodex auth spike: a loopback-only MCP server that trusts only
/// Cloudflare Access-signed requests.
#[derive(Parser, Debug)]
struct Args {
    /// Loopback address to listen on.
    #[arg(long, default_value = "127.0.0.1:8787")]
    bind: SocketAddr,
    /// Cloudflare Access team domain, e.g. myteam.cloudflareaccess.com.
    #[arg(long, env = "CLODEX_TEAM_DOMAIN")]
    team_domain: String,
    /// Access application AUD tag.
    #[arg(long, env = "CLODEX_ACCESS_AUD")]
    aud: String,
    /// The single email allowed to use the server.
    #[arg(long, env = "CLODEX_ALLOWED_EMAIL")]
    allowed_email: String,
    /// Public hostname the tunnel serves, accepted in the Host header.
    #[arg(long, env = "CLODEX_PUBLIC_HOST")]
    public_host: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,clodex_auth_spike=info".into()),
        )
        .init();
    let args = Args::parse();
    require_loopback(&args.bind)?;
    let policy = AccessPolicy::new(&args.team_domain, &args.aud, &args.allowed_email);
    let verifier = Arc::new(AccessVerifier::new(policy)?);
    let keys = verifier
        .refresh()
        .await
        .context("initial Access JWKS fetch")?;
    tracing::info!(
        issuer = %verifier.policy().issuer,
        keys,
        public_host = %args.public_host,
        "loaded Access signing keys"
    );
    let app = build_app(verifier, &args.public_host);
    let listener = tokio::net::TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("bind {}", args.bind))?;
    tracing::info!(bind = %args.bind, "clodex spike listening on /mcp");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
