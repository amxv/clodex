//! Finding, downloading and checking a release: the GitHub "latest release"
//! lookup, the archive and `SHA256SUMS` (the files the install scripts use),
//! unpacking, and asking the unpacked binary what it is.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{asset_name, binary_name, parse_version};

const LATEST_URL: &str = "https://api.github.com/repos/amxv/clodex/releases/latest";
const DOWNLOAD_URL: &str = "https://github.com/amxv/clodex/releases/download";

/// Where releases come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// GitHub's "latest release" API (JSON with `tag_name`).
    pub latest_url: String,
    /// Base of `<base>/v<version>/<asset>` and `<base>/v<version>/SHA256SUMS`.
    pub download_url: String,
}

impl Source {
    /// GitHub Releases of amxv/clodex. `CLODEX_UPDATE_LATEST_URL` and
    /// `CLODEX_UPDATE_DOWNLOAD_URL` point elsewhere (tests and dry runs).
    pub fn from_env() -> Self {
        Self {
            latest_url: std::env::var("CLODEX_UPDATE_LATEST_URL")
                .unwrap_or_else(|_| LATEST_URL.to_owned()),
            download_url: std::env::var("CLODEX_UPDATE_DOWNLOAD_URL")
                .unwrap_or_else(|_| DOWNLOAD_URL.to_owned()),
        }
    }
}

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("clodex/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?)
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// The latest published release.
pub async fn latest(client: &reqwest::Client, source: &Source) -> Result<Version> {
    let response = client
        .get(&source.latest_url)
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .context("could not reach GitHub to check for updates")?;
    let status = response.status();
    if !status.is_success() {
        bail!("the latest-release lookup failed (HTTP {status})");
    }
    let release: GithubRelease = response
        .json()
        .await
        .context("could not read the latest release")?;
    if release.draft || release.prerelease {
        bail!(
            "the latest release {} is a draft or prerelease",
            release.tag_name
        );
    }
    parse_version(&release.tag_name)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let mut last = String::new();
    for attempt in 1..=3u64 {
        match client.get(url).send().await {
            Ok(r) if r.status().is_success() => match r.bytes().await {
                Ok(bytes) => return Ok(bytes.to_vec()),
                Err(e) => last = format!("download interrupted: {e}"),
            },
            Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => {
                bail!("{url} was not found (HTTP 404)")
            }
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_secs(attempt * 2)).await;
        }
    }
    bail!("could not download {url}: {last}")
}

/// The checksum `SHA256SUMS` lists for `asset`.
pub fn expected_sum(sums: &str, asset: &str) -> Result<String> {
    sums.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let sum = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            (name == asset).then(|| sum.to_ascii_lowercase())
        })
        .next()
        .with_context(|| format!("{asset} is not listed in SHA256SUMS"))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Download the release archive for `target` into `dir` and check it against
/// the release's `SHA256SUMS`. A previous download is reused if it matches.
pub async fn download(
    client: &reqwest::Client,
    source: &Source,
    version: &Version,
    target: &str,
    dir: &Path,
) -> Result<PathBuf> {
    let asset = asset_name(target);
    let base = format!("{}/v{version}", source.download_url.trim_end_matches('/'));
    let sums = fetch(client, &format!("{base}/SHA256SUMS")).await?;
    let sums = String::from_utf8(sums).context("SHA256SUMS is not text")?;
    let expected = expected_sum(&sums, &asset)?;
    crate::paths::create_private_dir(dir)?;
    let archive = dir.join(&asset);
    if archive.is_file() && sha256_file(&archive)? == expected {
        return Ok(archive);
    }
    let bytes = fetch(client, &format!("{base}/{asset}")).await?;
    let partial = dir.join(format!("{asset}.partial"));
    std::fs::write(&partial, &bytes).with_context(|| format!("write {}", partial.display()))?;
    let actual = sha256_file(&partial)?;
    if actual != expected {
        let _ = std::fs::remove_file(&partial);
        bail!(
            "checksum mismatch for {asset}: SHA256SUMS says {expected}, the download is {actual}"
        );
    }
    std::fs::rename(&partial, &archive)?;
    Ok(archive)
}

fn tar_program() -> PathBuf {
    // Windows' own bsdtar unpacks zip archives; a Git for Windows tar on
    // PATH would not.
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let tar = PathBuf::from(root).join("System32").join("tar.exe");
        if tar.is_file() {
            return tar;
        }
    }
    PathBuf::from("tar")
}

/// What a checked, unpacked release contains.
#[derive(Debug, Clone)]
pub struct Staged {
    pub version: Version,
    pub binary: PathBuf,
    /// `Clodex.app` (macOS releases).
    pub app: Option<PathBuf>,
    pub compat: Compat,
}

/// Unpack a verified archive into a fresh `into` and check the binary in it
/// runs here and is the release it claims to be.
pub fn unpack(archive: &Path, target: &str, version: &Version, into: &Path) -> Result<Staged> {
    if into.exists() {
        std::fs::remove_dir_all(into).with_context(|| format!("clear {}", into.display()))?;
    }
    crate::paths::create_private_dir(into)?;
    let output = Command::new(tar_program())
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .stdin(Stdio::null())
        .output()
        .context("run tar to unpack the release")?;
    if !output.status.success() {
        bail!(
            "could not unpack {}: {}",
            archive.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let root = into.join(format!("clodex-{target}"));
    let binary = root.join(binary_name());
    if !binary.is_file() {
        bail!("the release archive has no {}", binary_name());
    }
    let reported = run_capture(&binary, &["--version"])?;
    let reported_version = reported
        .split_whitespace()
        .nth(1)
        .and_then(|v| parse_version(v).ok());
    if reported_version.as_ref() != Some(version) {
        bail!(
            "the downloaded binary reports {:?}, expected clodex {version}",
            reported.trim()
        );
    }
    let app = Some(root.join("Clodex.app")).filter(|p| p.is_dir());
    let compat = Compat::of(&binary);
    Ok(Staged {
        version: version.clone(),
        binary,
        app,
        compat,
    })
}

fn run_capture(binary: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("run {}", binary.display()))?;
    if !output.status.success() {
        bail!(
            "{} {} failed: {}",
            binary.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What a clodex binary needs from the relay (`clodex __relay-compat`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Compat {
    pub min_relay_protocol: u32,
    pub relay_protocol: u32,
    /// The build id of the relay code the binary deploys; empty if unknown.
    #[serde(default)]
    pub relay_build: String,
}

impl Compat {
    /// This binary's own.
    pub fn local() -> Self {
        Self {
            min_relay_protocol: crate::relay::MIN_RELAY_PROTOCOL,
            relay_protocol: crate::relay::RELAY_PROTOCOL,
            relay_build: crate::relay::build_id(),
        }
    }

    /// Ask a downloaded binary. Releases up to 0.2.0 predate the command and
    /// speak relay link protocol 1 only.
    pub fn of(binary: &Path) -> Self {
        run_capture(binary, &["__relay-compat"])
            .ok()
            .and_then(|out| serde_json::from_str(out.trim()).ok())
            .unwrap_or(Self {
                min_relay_protocol: 1,
                relay_protocol: 1,
                relay_build: String::new(),
            })
    }

    pub fn protocols(&self) -> std::ops::RangeInclusive<u32> {
        self.min_relay_protocol..=self.relay_protocol
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_asset_in_sha256sums() {
        let sums = "aaa  clodex-x86_64-pc-windows-gnu.zip\nBBB  clodex-aarch64-apple-darwin.tar.gz\nccc *clodex-x.tar.gz\n";
        assert_eq!(
            expected_sum(sums, "clodex-aarch64-apple-darwin.tar.gz").unwrap(),
            "bbb"
        );
        assert_eq!(expected_sum(sums, "clodex-x.tar.gz").unwrap(), "ccc");
        assert!(expected_sum(sums, "clodex-aarch64-apple-darwin.tar").is_err());
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn binaries_without_the_compat_command_speak_protocol_one() {
        let compat = Compat::of(Path::new("/nonexistent/clodex"));
        assert_eq!(compat.protocols(), 1..=1);
        let local = Compat::local();
        assert!(local.protocols().contains(&crate::relay::RELAY_PROTOCOL));
        assert_eq!(local.relay_build, crate::relay::build_id());
    }
}
