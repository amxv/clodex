//! ReceiveFile: get a file from the chat app's sandbox onto this computer.
//!
//! An MCP call can only carry what the model writes out, so files do not fit
//! in one. Instead the tool registers a one-time upload link with the relay
//! and returns its URL; Claude sends the file there from its sandbox with
//! curl, the relay tells clodex over the device link, and clodex collects the
//! bytes over HTTPS while they are being sent (see `relay/upload.js`).
//!
//! A link is bound to one path, size and SHA-256, so whoever holds it can
//! only deliver the file Claude announced. The file is written next to its
//! destination and moved into place once size and hash match.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;

use super::Engine;
use super::bash::ToolOutput;
use crate::events::Status;
use crate::paths::Paths;
use crate::recorder::{InvocationHandle, new_secret};
use crate::relay::{DeviceApi, require_secret};

/// Cloudflare refuses request bodies over 100 MB on its Free and Pro plans.
pub const MAX_FILE_BYTES: u64 = 100_000_000;
/// Automatic updates restart clodex only after 10 idle minutes, so a link
/// expires before an update could forget it.
pub const LINK_TTL: Duration = Duration::from_secs(10 * 60);

/// SHA-256 of a link's token: what clodex and the relay call the link.
pub type LinkId = [u8; 32];

pub struct ReceiveRequest {
    pub file_path: String,
    pub size: u64,
    pub sha256: String,
    pub overwrite: bool,
}

struct Link {
    target: PathBuf,
    size: u64,
    sha256: [u8; 32],
    overwrite: bool,
    expires: Instant,
    /// The tool call, open on the Liveboard until the file is here.
    handle: InvocationHandle,
}

struct Entry {
    link: Arc<Link>,
    receiving: bool,
}

struct RelayAccess {
    relay_url: String,
    paths: Paths,
}

/// The upload links that are waiting for their file.
#[derive(Default)]
pub struct Uploads {
    relay: OnceLock<RelayAccess>,
    links: Mutex<HashMap<LinkId, Entry>>,
}

enum Claim {
    Link(Arc<Link>),
    Busy,
    Unknown,
}

impl Uploads {
    /// Tell the tool which relay to register links with.
    pub fn connect(&self, relay_url: String, paths: Paths) {
        let _ = self.relay.set(RelayAccess { relay_url, paths });
    }

    /// The secret is read each time, so re-running setup takes effect at once.
    fn api(&self) -> anyhow::Result<DeviceApi> {
        let relay = self
            .relay
            .get()
            .ok_or_else(|| anyhow::anyhow!("clodex is not connected to a relay"))?;
        DeviceApi::new(&relay.relay_url, require_secret(&relay.paths)?)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<LinkId, Entry>> {
        self.links.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn claim(&self, id: &LinkId) -> Claim {
        match self.lock().get_mut(id) {
            None => Claim::Unknown,
            Some(entry) if entry.receiving => Claim::Busy,
            Some(entry) => {
                entry.receiving = true;
                Claim::Link(entry.link.clone())
            }
        }
    }

    /// Give a link back after a failed transfer, unless it expired meanwhile.
    fn release(&self, id: &LinkId, error: &str) {
        let mut links = self.lock();
        let Some(entry) = links.get_mut(id) else {
            return;
        };
        entry.receiving = false;
        if entry.link.expires <= Instant::now() {
            let entry = links.remove(id).expect("entry is present");
            drop(links);
            entry
                .link
                .handle
                .finish(Status::Error, Some(error.to_owned()), |_| {});
        }
    }

    /// Forget a link that ran out of time, unless its file is arriving now.
    fn expire(&self, id: &LinkId) {
        let mut links = self.lock();
        if links.get(id).is_some_and(|entry| !entry.receiving) {
            let entry = links.remove(id).expect("entry is present");
            drop(links);
            let message = "The upload link expired before the file arrived.";
            entry
                .link
                .handle
                .finish(Status::Error, Some(message.to_owned()), |_| {});
        }
    }

    /// clodex is stopping: no waiting link can be used any more.
    pub fn close(&self) {
        let links = std::mem::take(&mut *self.lock());
        for entry in links.into_values() {
            let message = "clodex stopped before the file arrived.";
            entry
                .link
                .handle
                .finish(Status::Interrupted, Some(message.to_owned()), |_| {});
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// The ReceiveFile tool: returns the upload link, or why there is none.
pub async fn receive_file(
    engine: &Arc<Engine>,
    conversation: &str,
    req: ReceiveRequest,
) -> ToolOutput {
    let target = engine.resolve_path(conversation, &req.file_path);
    let handle = engine.recorder.begin(
        conversation,
        "ReceiveFile",
        &target.to_string_lossy(),
        None,
        &json!({
            "file_path": req.file_path, "size": req.size,
            "sha256": req.sha256, "overwrite": req.overwrite,
        }),
        None,
    );
    match offer(engine, &target, &req, &handle).await {
        Ok(text) => ToolOutput::ok(text),
        Err(message) => {
            handle.finish(Status::Error, Some(message.clone()), |_| {});
            ToolOutput::error(message)
        }
    }
}

async fn offer(
    engine: &Arc<Engine>,
    target: &Path,
    req: &ReceiveRequest,
    handle: &InvocationHandle,
) -> Result<String, String> {
    let Some(sha256) = parse_sha256(&req.sha256) else {
        return Err("sha256 must be the file's SHA-256 as 64 hexadecimal characters, as `sha256sum` prints it.".to_owned());
    };
    if req.size > MAX_FILE_BYTES {
        return Err(format!(
            "The file is too large ({} bytes): Cloudflare accepts at most {MAX_FILE_BYTES} bytes per upload. Compress it, or split it in your sandbox (split -b 95000000), send each part with ReceiveFile, then join the parts with Bash (cat) and check the result's SHA-256.",
            req.size
        ));
    }
    if req
        .file_path
        .trim()
        .ends_with(['/', std::path::MAIN_SEPARATOR])
    {
        return Err(format!(
            "{} is a directory. Give the full path of the file to create.",
            target.display()
        ));
    }
    check_target(target, req.overwrite)?;

    let api = engine.uploads.api().map_err(|e| format!("{e:#}"))?;
    let token = new_secret();
    let id: LinkId = Sha256::digest(token.as_bytes()).into();
    api.register_upload(&hex(&id), req.size, LINK_TTL)
        .await
        .map_err(|e| format!("Could not create an upload link: {e:#}"))?;
    // Recorded as waiting before the link exists here: once it does, the
    // file may arrive and finish the record.
    handle.finish(
        Status::Background,
        Some("Waiting for the file.".to_owned()),
        |_| {},
    );
    engine.uploads.lock().insert(
        id,
        Entry {
            link: Arc::new(Link {
                target: target.to_path_buf(),
                size: req.size,
                sha256,
                overwrite: req.overwrite,
                expires: Instant::now() + LINK_TTL,
                handle: handle.clone(),
            }),
            receiving: false,
        },
    );
    let expiring = engine.clone();
    tokio::spawn(async move {
        tokio::time::sleep(LINK_TTL).await;
        expiring.uploads.expire(&id);
    });

    let url = api.upload_url(&token);
    let host = url.split('/').nth(2).unwrap_or(&url);
    Ok(format!(
        "Nothing is saved yet. Send the file from the sandbox that holds it, within {} minutes:\n\n\
         curl -sS --fail-with-body -T '<path of the file in your sandbox>' '{url}'\n\n\
         curl prints whether clodex saved the file to {}. The link accepts only this file ({} bytes, matching the SHA-256 you gave) and works until the file is saved, so a failed upload can be retried.\n\
         If your sandbox is not allowed to connect to {host}, don't look for a way around that. Tell the user which host to allow and where: in claude.ai under Settings > Capabilities, with network egress on and {host} as an additional allowed domain (an owner does this on Team and Enterprise); in Claude Code on the web in the cloud environment's network access. It applies to new chats. Meanwhile you can give them the file in the chat to download.",
        LINK_TTL.as_secs() / 60,
        target.display(),
        req.size,
    ))
}

fn check_target(target: &Path, overwrite: bool) -> Result<(), String> {
    if target.is_dir() {
        return Err(format!(
            "{} is a directory. Give the full path of the file to create.",
            target.display()
        ));
    }
    if !overwrite && target.symlink_metadata().is_ok() {
        return Err(already_exists(target));
    }
    Ok(())
}

fn already_exists(target: &Path) -> String {
    format!(
        "{} already exists. Choose another path, or set overwrite to true to replace it.",
        target.display()
    )
}

/// The relay says a file is arriving for link `id`: collect it, and tell the
/// relay (and so the sender) how that went.
pub async fn accept(engine: Arc<Engine>, id: LinkId) {
    let api = match engine.uploads.api() {
        Ok(api) => api,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "could not answer an upload");
            return;
        }
    };
    let link_id = hex(&id);
    let (status, message) = match engine.uploads.claim(&id) {
        Claim::Unknown => (
            410,
            "Not saved: clodex has restarted since this link was made. Call ReceiveFile again for a new one."
                .to_owned(),
        ),
        Claim::Busy => (
            409,
            "Not saved: clodex is still busy with an earlier upload to this link. Try again in a minute."
                .to_owned(),
        ),
        Claim::Link(link) => {
            // Counts as a running call, so no automatic update interrupts it.
            let _call = engine.activity.begin_call();
            match collect(&api, &link_id, &link).await {
                Ok(()) => {
                    engine.uploads.lock().remove(&id);
                    let text = format!("Saved {} bytes. The SHA-256 matches.", link.size);
                    link.handle.finish(Status::Ok, Some(text.clone()), |_| {});
                    (200, text)
                }
                Err(error) => {
                    tracing::warn!(%error, "an upload was not saved");
                    engine.uploads.release(&id, &error);
                    (422, format!("Not saved: {error}"))
                }
            }
        }
    };
    if let Err(e) = api.finish_upload(&link_id, status, &message).await {
        tracing::warn!(error = %format!("{e:#}"), "could not report an upload's outcome");
    }
}

/// Stream the upload into a temporary file next to the target, check it, and
/// move it into place. Dropping this (clodex is stopping) removes the file.
async fn collect(api: &DeviceApi, link_id: &str, link: &Arc<Link>) -> Result<(), String> {
    let prepare = link.clone();
    let temp = blocking(move || {
        check_target(&prepare.target, prepare.overwrite)?;
        create_temp(&prepare.target)
    })
    .await?;
    let write_error = |e: std::io::Error| format!("could not write the file: {e}");
    let mut file = tokio::fs::File::from_std(temp.as_file().try_clone().map_err(write_error)?);
    let mut hash = Sha256::new();
    let mut received = 0u64;
    let broke_off = |e: anyhow::Error| format!("the transfer broke off: {e:#}");
    let mut response = api.open_upload(link_id).await.map_err(broke_off)?;
    while let Some(chunk) = response.chunk().await.map_err(|e| broke_off(e.into()))? {
        received += chunk.len() as u64;
        if received > link.size {
            return Err(format!(
                "more than the announced {} bytes arrived",
                link.size
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(write_error)?;
    }
    file.flush().await.map_err(write_error)?;
    drop(file.into_std().await);
    if received != link.size {
        return Err(format!("only {received} of {} bytes arrived", link.size));
    }
    if hash.finalize().as_slice() != link.sha256 {
        return Err(
            "the bytes that arrived do not match the SHA-256 given to ReceiveFile. If the file changed, call ReceiveFile again."
                .to_owned(),
        );
    }
    let place = link.clone();
    blocking(move || move_into_place(temp, &place.target, place.overwrite)).await
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(format!("clodex failed: {e}")))
}

/// The file a write to `target` ends up in: an existing symlink is followed,
/// so replacing a linked file keeps the link.
fn destination(target: &Path) -> PathBuf {
    std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf())
}

fn create_temp(target: &Path) -> Result<NamedTempFile, String> {
    let destination = destination(target);
    let folder = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("{} has no parent folder", target.display()))?;
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("could not create {}: {e}", folder.display()))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".clodex-").suffix(".part");
    // Temporary files are private by default; this one becomes the user's
    // file, so it gets the permissions any new file would (the umask applies).
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(0o666)
    };
    #[cfg(unix)]
    builder.permissions(permissions);
    builder
        .tempfile_in(folder)
        .map_err(|e| format!("could not write to {}: {e}", folder.display()))
}

fn move_into_place(temp: NamedTempFile, target: &Path, overwrite: bool) -> Result<(), String> {
    let destination = destination(target);
    let failed = |e: std::io::Error| format!("could not create {}: {e}", target.display());
    if overwrite {
        if let Ok(existing) = std::fs::metadata(&destination) {
            let _ = temp.as_file().set_permissions(existing.permissions());
        }
        return temp
            .persist(&destination)
            .map(drop)
            .map_err(|e| failed(e.error));
    }
    match temp.persist_noclobber(&destination) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(already_exists(target))
        }
        // Some file systems (exFAT, some network drives) cannot create a
        // file only if it is missing; check, then rename.
        Err(e) if destination.symlink_metadata().is_err() => e
            .file
            .persist(&destination)
            .map(drop)
            .map_err(|e| failed(e.error)),
        Err(e) => Err(failed(e.error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_parse_strictly() {
        let digest: [u8; 32] = Sha256::digest(b"x").into();
        assert_eq!(parse_sha256(&hex(&digest)), Some(digest));
        assert_eq!(
            parse_sha256(&format!(" {}\n", hex(&digest).to_uppercase())),
            Some(digest)
        );
        for bad in ["", "abc", &"g".repeat(64), &"é".repeat(32), &"a".repeat(65)] {
            assert_eq!(parse_sha256(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_new_file_never_replaces_one_that_appeared_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("new/file.bin");
        let temp = create_temp(&target).unwrap();
        std::fs::write(&target, "theirs").unwrap();
        let error = move_into_place(temp, &target, false).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "theirs");
        // The temporary file is gone too.
        assert_eq!(
            std::fs::read_dir(target.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn overwriting_keeps_symlinks_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.sh");
        let link = dir.path().join("link.sh");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let temp = create_temp(&link).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        move_into_place(temp, &link, true).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
    }
}
