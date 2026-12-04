//! Stopping a command together with everything it started.
//!
//! - Unix: each command's shell leads its own process group (see
//!   [`crate::shell::Shell::command`]), so one signal to the group reaches the
//!   shell and every child that stayed in it. Descendants that moved to a
//!   group or session of their own (`setsid`, `setpgid`, Node's
//!   `detached: true`, Python's `start_new_session`) are found by walking the
//!   process table from the shell and are signalled too, including after the
//!   shell has exited and they were re-parented.
//! - Windows: each command runs in a Job Object, which every process it starts
//!   joins automatically, so terminating the job ends all of them.

#[cfg(windows)]
use std::io;

/// The processes of one running command.
pub struct ProcessTree {
    /// The shell's pid, which is also its process group id.
    #[cfg(unix)]
    pid: u32,
    #[cfg(unix)]
    escaped: std::sync::Mutex<Vec<Proc>>,
    #[cfg(windows)]
    job: windows_job::Job,
}

impl ProcessTree {
    /// Track a command whose shell was started in its own process group.
    #[cfg(unix)]
    pub fn attach(child: &tokio::process::Child) -> std::io::Result<Self> {
        let pid = child.id().ok_or_else(|| {
            std::io::Error::other("the command exited before it could be tracked")
        })?;
        Ok(Self {
            pid,
            escaped: std::sync::Mutex::default(),
        })
    }

    /// Put a just-started command into a new Job Object. Processes it starts
    /// join the job; the shell has not started any yet (Git Bash takes far
    /// longer to start than this takes).
    #[cfg(windows)]
    pub fn attach(child: &tokio::process::Child) -> io::Result<Self> {
        let handle = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("the command has no process handle"))?;
        Ok(Self {
            job: windows_job::Job::for_process(handle)?,
        })
    }

    /// Ask every process to stop (SIGTERM). Windows has no polite stop for
    /// console programs, so this ends the job at once.
    pub fn terminate(&self) {
        #[cfg(unix)]
        self.signal(libc::SIGTERM);
        #[cfg(windows)]
        self.job.terminate();
    }

    /// End every process now (SIGKILL).
    pub fn kill(&self) {
        #[cfg(unix)]
        self.signal(libc::SIGKILL);
        #[cfg(windows)]
        self.job.terminate();
    }

    /// Whether any process of the tree may still be running.
    pub fn alive(&self) -> bool {
        #[cfg(unix)]
        {
            let escaped = self.escaped.lock().unwrap_or_else(|p| p.into_inner());
            exists(-(self.pid as i32)) || escaped.iter().any(|p| exists(p.pid))
        }
        #[cfg(windows)]
        {
            self.job.active()
        }
    }

    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) {
        let group = self.pid as i32;
        let table = processes();
        let mut escaped = self.escaped.lock().unwrap_or_else(|p| p.into_inner());
        // Earlier finds stay targets while they still exist in the same
        // group: once the shell exits they are re-parented and the walk below
        // no longer reaches them.
        escaped.retain(|old| table.iter().any(|p| p.pid == old.pid && p.pgid == old.pgid));
        for found in descendants(group, &table) {
            if found.pgid != group && !escaped.iter().any(|e| e.pid == found.pid) {
                escaped.push(found);
            }
        }
        send(-group, signal);
        for p in escaped.iter() {
            // A process that leads its own group takes that group with it.
            send(if p.pgid == p.pid { -p.pid } else { p.pid }, signal);
        }
    }
}

/// Kill a process and everything it started (`clodex stop` and updates use
/// this on a runtime that did not stop by itself).
pub fn kill_pid_tree(pid: u32) {
    #[cfg(unix)]
    {
        ProcessTree {
            pid,
            escaped: std::sync::Mutex::default(),
        }
        .kill();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Proc {
    pid: i32,
    ppid: i32,
    pgid: i32,
}

#[cfg(unix)]
fn send(target: i32, signal: libc::c_int) {
    // SAFETY: kill(2) only sends a signal; it touches no memory.
    unsafe {
        libc::kill(target, signal);
    }
}

#[cfg(unix)]
fn exists(target: i32) -> bool {
    // SAFETY: as in `send`; signal 0 only checks that the target exists.
    unsafe { libc::kill(target, 0) == 0 }
}

/// Every process below `root` (not `root` itself).
#[cfg(unix)]
fn descendants(root: i32, table: &[Proc]) -> Vec<Proc> {
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for p in table.iter().filter(|p| p.ppid == parent && p.pid != root) {
            if !found.contains(p) {
                found.push(*p);
                parents.push(p.pid);
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn processes() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // `pid (comm) state ppid pgrp ...`; comm may contain spaces and parentheses.
            let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
            let _state = fields.next()?;
            let ppid = fields.next()?.parse().ok()?;
            let pgid = fields.next()?.parse().ok()?;
            Some(Proc { pid, ppid, pgid })
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn processes() -> Vec<Proc> {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "pgid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(|f| f.parse::<i32>().ok());
            Some(Proc {
                pid: fields.next()??,
                ppid: fields.next()??,
                pgid: fields.next()??,
            })
        })
        .collect()
}

#[cfg(windows)]
mod windows_job {
    use std::io;
    use std::os::windows::io::RawHandle;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JobObjectBasicAccountingInformation, QueryInformationJobObject, TerminateJobObject,
    };

    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub fn for_process(process: RawHandle) -> io::Result<Self> {
            // SAFETY: plain Win32 calls on handles we own; failures are checked.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Self(job);
                if AssignProcessToJobObject(job.0, process as HANDLE) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        pub fn terminate(&self) {
            // SAFETY: the handle is valid until drop.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }

        pub fn active(&self) -> bool {
            // SAFETY: the buffer is a correctly sized, writable struct.
            unsafe {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                );
                ok != 0 && info.ActiveProcesses > 0
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closing our own handle once. Without
            // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE this leaves the processes alone.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn walks_descendants_through_other_groups() {
        let p = |pid, ppid, pgid| Proc { pid, ppid, pgid };
        let table = [
            p(10, 1, 10),  // the shell
            p(11, 10, 10), // a child in its group
            p(12, 11, 12), // a grandchild that called setsid
            p(13, 12, 12), // its child
            p(20, 1, 20),  // unrelated
        ];
        let mut found: Vec<i32> = descendants(10, &table).iter().map(|p| p.pid).collect();
        found.sort();
        assert_eq!(found, [11, 12, 13]);
    }

    #[test]
    fn reads_this_process_from_the_table() {
        let me = std::process::id() as i32;
        let table = processes();
        let row = table.iter().find(|p| p.pid == me).expect("own pid listed");
        // SAFETY: getppid and getpgrp have no preconditions.
        assert_eq!(row.ppid, unsafe { libc::getppid() });
        assert_eq!(row.pgid, unsafe { libc::getpgrp() });
    }
}
