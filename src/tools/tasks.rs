//! Running commands ("tasks"): spawning, output capture, background tasks and
//! TaskStop. Every Bash command is a task; a foreground one simply has a
//! caller waiting for it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use crate::activity::Activity;
use crate::duration::now_ms;
use crate::events::Status;
use crate::process_tree::ProcessTree;
use crate::recorder::InvocationHandle;

/// Output files stop growing past this size; the pipe is still drained.
pub const MAX_OUTPUT_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobEnd {
    /// Exit code; 128 + signal when killed by a signal on Unix.
    pub exit_code: Option<i32>,
    pub killed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// A Bash call is waiting for this command and will report its result.
    Foreground,
    /// Nobody is waiting; clodex records the result when it exits.
    Background,
    /// The call waiting for it was cancelled or abandoned (claude.ai closed
    /// the request, or the relay link dropped), so clodex is stopping it.
    Cancelled,
    Finished(JobEnd),
}

pub struct Job {
    pub id: String,
    pub command: String,
    pub description: Option<String>,
    pub conversation: String,
    pub output_path: PathBuf,
    pub cwd_file: PathBuf,
    pub tree: ProcessTree,
    pub handle: InvocationHandle,
    phase: Mutex<Phase>,
    end_tx: watch::Sender<Option<JobEnd>>,
    killed: std::sync::atomic::AtomicBool,
}

impl Job {
    pub fn phase(&self) -> Phase {
        *self.phase.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Move a foreground job to the background. Returns the end state instead
    /// if it already finished (the caller then reports it normally).
    pub fn move_to_background(&self) -> Result<(), JobEnd> {
        let mut phase = self.phase.lock().unwrap_or_else(|p| p.into_inner());
        match *phase {
            Phase::Foreground => {
                *phase = Phase::Background;
                Ok(())
            }
            Phase::Background => Ok(()),
            Phase::Cancelled => Err(JobEnd {
                exit_code: None,
                killed: true,
            }),
            Phase::Finished(end) => Err(end),
        }
    }

    /// The call waiting for this foreground command was cancelled or
    /// abandoned: stop the command and everything it started, and record it
    /// as cancelled when it ends. Does nothing to a background command (Claude
    /// was told its task ID and can stop it) or a finished one.
    pub fn cancel(self: &Arc<Self>) {
        {
            let mut phase = self.phase.lock().unwrap_or_else(|p| p.into_inner());
            if *phase != Phase::Foreground {
                return;
            }
            *phase = Phase::Cancelled;
        }
        tracing::info!(task = %self.id, "the call was cancelled; stopping its command");
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                let job = self.clone();
                runtime.spawn(async move { job.stop().await });
            }
            // Dropped outside the runtime (it is shutting down): no grace period.
            Err(_) => {
                self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
                self.tree.kill();
            }
        }
    }

    pub async fn wait(&self) -> JobEnd {
        let mut rx = self.end_tx.subscribe();
        loop {
            if let Some(end) = *rx.borrow_and_update() {
                return end;
            }
            if rx.changed().await.is_err() {
                return JobEnd {
                    exit_code: None,
                    killed: true,
                };
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.end_tx.borrow().is_none()
    }

    /// Stop the command and everything it started: SIGTERM, then after up to
    /// 2 s SIGKILL for whatever is left, even if the shell itself already
    /// exited (a child may ignore SIGTERM).
    pub async fn stop(&self) {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        if !self.is_running() {
            return;
        }
        let tree = &self.tree;
        tree.terminate();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while (self.is_running() || tree.alive()) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tree.kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.wait()).await;
    }

    /// Kill immediately (timeouts of `sleep` commands, shutdown).
    pub async fn kill(&self) {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        if self.is_running() {
            self.tree.kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), self.wait()).await;
        }
    }

    pub fn label(&self) -> String {
        self.description
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| crate::recorder::truncate_chars(&self.command, 80))
    }
}

#[derive(Default)]
pub struct TaskRegistry {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    /// Told when a command ends, so an update waits for a quiet runtime.
    activity: Arc<Activity>,
}

impl TaskRegistry {
    pub fn new(activity: Arc<Activity>) -> Self {
        Self {
            jobs: Mutex::default(),
            activity,
        }
    }

    /// Commands still running, foreground or background.
    pub fn running_count(&self) -> usize {
        self.jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|j| j.is_running())
            .count()
    }

    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id.trim())
            .cloned()
    }

    pub fn running(&self) -> Vec<Arc<Job>> {
        let mut jobs: Vec<_> = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|j| j.is_running() && j.phase() == Phase::Background)
            .cloned()
            .collect();
        jobs.sort_by(|a, b| a.id.cmp(&b.id));
        jobs
    }

    fn insert(&self, job: Arc<Job>) {
        self.jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(job.id.clone(), job);
    }

    pub async fn kill_all(&self) {
        let jobs: Vec<_> = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|j| j.is_running())
            .cloned()
            .collect();
        let kills = jobs.iter().map(|j| j.kill());
        futures_join_all(kills).await;
    }
}

async fn futures_join_all<F: std::future::Future<Output = ()>>(futures: impl Iterator<Item = F>) {
    let mut set = Vec::new();
    for f in futures {
        set.push(Box::pin(f));
    }
    for f in set {
        f.await;
    }
}

pub struct SpawnSpec {
    pub id: String,
    pub command: String,
    pub description: Option<String>,
    pub conversation: String,
    pub cwd: PathBuf,
    pub output_path: PathBuf,
    pub cwd_file: PathBuf,
    pub background: bool,
}

/// What to do when a background task ends.
pub type OnBackgroundEnd = Box<dyn FnOnce(&Job, JobEnd) + Send>;

pub async fn spawn_job(
    registry: &TaskRegistry,
    shell: &crate::shell::Shell,
    spec: SpawnSpec,
    handle: InvocationHandle,
    on_background_end: OnBackgroundEnd,
) -> std::io::Result<Arc<Job>> {
    let file = tokio::fs::File::create(&spec.output_path).await?;
    let script = shell.script(&spec.command, &spec.cwd_file);
    let mut cmd = shell.command(&script, &spec.cwd);
    let mut child = cmd.spawn()?;
    let tree = match ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(e) => {
            let _ = child.start_kill();
            return Err(e);
        }
    };
    let stdout = child.stdout.take();
    let (end_tx, _) = watch::channel(None);
    let job = Arc::new(Job {
        id: spec.id,
        command: spec.command,
        description: spec.description,
        conversation: spec.conversation,
        output_path: spec.output_path,
        cwd_file: spec.cwd_file,
        tree,
        handle,
        phase: Mutex::new(if spec.background {
            Phase::Background
        } else {
            Phase::Foreground
        }),
        end_tx,
        killed: std::sync::atomic::AtomicBool::new(false),
    });
    registry.insert(job.clone());
    let activity = registry.activity.clone();

    let (eof_tx, mut eof_rx) = watch::channel(false);
    let reader_job = job.clone();
    tokio::spawn(async move {
        if let Some(mut stdout) = stdout {
            let mut file = file;
            let mut written: u64 = 0;
            let mut capped = false;
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        if written < MAX_OUTPUT_FILE_BYTES {
                            let room = (MAX_OUTPUT_FILE_BYTES - written) as usize;
                            let part = &chunk[..chunk.len().min(room)];
                            let _ = file.write_all(part).await;
                            written += part.len() as u64;
                        } else if !capped {
                            capped = true;
                            let _ = file
                                .write_all(b"\n[clodex] output file reached 64 MiB; further output was discarded\n")
                                .await;
                        }
                        reader_job.handle.output_bytes(chunk);
                    }
                }
            }
            let _ = file.flush().await;
        }
        let _ = eof_tx.send(true);
    });

    let waiter_job = job.clone();
    tokio::spawn(async move {
        let status = child.wait().await;
        // Give the reader a moment to drain; a command that left a process
        // holding stdout (e.g. `server &`) must not block the result forever.
        let _ = tokio::time::timeout(Duration::from_millis(500), eof_rx.wait_for(|eof| *eof)).await;
        let exit_code = status.ok().and_then(exit_code_of);
        let killed = waiter_job.killed.load(std::sync::atomic::Ordering::SeqCst);
        let end = JobEnd { exit_code, killed };
        let before = {
            let mut phase = waiter_job.phase.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::replace(&mut *phase, Phase::Finished(end))
        };
        if before == Phase::Cancelled {
            waiter_job
                .handle
                .finish(Status::Cancelled, Some(CANCELLED.to_owned()), |inv| {
                    inv.exit_code = end.exit_code;
                });
            // Nobody will read these: the output is in history.
            let _ = tokio::fs::remove_file(&waiter_job.output_path).await;
            let _ = tokio::fs::remove_file(&waiter_job.cwd_file).await;
        }
        if before == Phase::Background {
            append_footer(&waiter_job, end).await;
            let status = if end.killed {
                Status::Killed
            } else if end.exit_code == Some(0) {
                Status::Ok
            } else {
                Status::Error
            };
            waiter_job
                .handle
                .finish(status, Some(describe_end(end)), |inv| {
                    inv.exit_code = end.exit_code;
                });
            on_background_end(&waiter_job, end);
            let _ = tokio::fs::remove_file(&waiter_job.cwd_file).await;
        }
        // Record the end before the job stops counting as running, so an
        // update never sees a gap with neither.
        activity.touch(now_ms());
        // send_replace, not send: send drops the value when nobody is
        // subscribed, which left an unobserved background job "running".
        waiter_job.end_tx.send_replace(Some(end));
    });
    Ok(job)
}

/// The recorded result of a command whose call was cancelled.
pub const CANCELLED: &str = "Cancelled: the chat app stopped waiting for this call (the user stopped it, or the connection closed), so clodex stopped the command and everything it started.";

pub fn describe_end(end: JobEnd) -> String {
    if end.killed {
        "stopped".to_owned()
    } else {
        match end.exit_code {
            Some(code) => format!("exited with code {code}"),
            None => "exited".to_owned(),
        }
    }
}

async fn append_footer(job: &Job, end: JobEnd) {
    if let Ok(mut file) = tokio::fs::OpenOptions::new()
        .append(true)
        .open(&job.output_path)
        .await
    {
        let line = format!("\n[clodex] background command {}\n", describe_end(end));
        let _ = file.write_all(line.as_bytes()).await;
    }
}

fn exit_code_of(status: std::process::ExitStatus) -> Option<i32> {
    if let Some(code) = status.code() {
        return Some(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal().map(|s| 128 + s)
    }
    #[cfg(not(unix))]
    {
        None
    }
}
