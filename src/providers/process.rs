//! Runs CLI child processes hidden, with a timeout, and kills the whole process tree afterwards
//! (Windows: kill-on-close Job Object, Unix: process group).

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::model::FetchError;

pub const TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(windows)]
mod tree {
    // Note: a grandchild spawned before AssignProcessToJobObject could escape the job; std's
    // Command gives no thread handle for CREATE_SUSPENDED + ResumeThread, so this is accepted.
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn configure(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    /// Closing this handle kills every process assigned to the job (including grandchildren).
    pub struct Tree(HANDLE);

    impl Tree {
        pub fn attach(child: &Child) -> Option<Tree> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 || AssignProcessToJobObject(h, child.as_raw_handle() as HANDLE) == 0 {
                    CloseHandle(h);
                    return None;
                }
                Some(Tree(h))
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(unix)]
mod tree {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    pub fn configure(cmd: &mut Command) {
        cmd.process_group(0); // own group, so the whole tree can be killed at once
        // If we exit (quit, logout, crash) mid-fetch, the kernel kills the child too.
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
    }

    pub struct Tree(i32);

    impl Tree {
        pub fn attach(child: &Child) -> Option<Tree> {
            Some(Tree(child.id() as i32))
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            unsafe {
                libc::kill(-self.0, libc::SIGKILL);
            }
        }
    }
}

/// Directories a CLI may live in that a login session's PATH can miss (XDG autostart on
/// NixOS does not read shell rc files). Also appended to the child's PATH so that npm's
/// `#!/usr/bin/env node` wrappers find `node`.
#[cfg(unix)]
pub(crate) fn extra_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local/state")));
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let mut d = Vec::new();
    if let Some(s) = state {
        d.push(s.join("nix/profile/bin"));
    }
    if let Some(h) = &home {
        for rel in [
            ".nix-profile/bin",
            ".local/bin",
            ".npm-global/bin",
            ".local/share/pnpm",
            ".volta/bin",
            ".local/share/mise/shims",
            ".bun/bin",
            ".cargo/bin",
        ] {
            d.push(h.join(rel));
        }
    }
    if !user.is_empty() {
        d.push(PathBuf::from(format!("/etc/profiles/per-user/{user}/bin")));
    }
    d.push(PathBuf::from("/run/current-system/sw/bin"));
    d.push(PathBuf::from("/usr/local/bin"));
    d
}

/// Windows also tries npm's `.cmd` shims.
fn candidates(program: &str) -> Vec<PathBuf> {
    let mut c = vec![PathBuf::from(program)];
    #[cfg(windows)]
    c.push(PathBuf::from(format!("{program}.cmd")));
    #[cfg(unix)]
    c.extend(extra_dirs().into_iter().map(|d| d.join(program)));
    c
}

#[cfg(unix)]
fn child_path() -> Option<std::ffi::OsString> {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&current).chain(extra_dirs());
    std::env::join_paths(dirs).ok()
}

fn spawn(program: &str, args: &[&str]) -> Result<Child, FetchError> {
    for path in candidates(program) {
        let mut cmd = Command::new(&path);
        #[cfg(unix)]
        if let Some(p) = child_path() {
            cmd.env("PATH", p);
        }
        cmd.args(args)
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        tree::configure(&mut cmd);
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(FetchError::Other(format!("{program} を起動できません ({e})"))),
        }
    }
    Err(FetchError::NotInstalled)
}

/// Spawns `program args...`, writes `stdin_lines`, and returns the first stdout line
/// for which `accept` returns true. The process tree is killed afterwards.
pub fn run_until_line(
    program: &str,
    args: &[&str],
    stdin_lines: &[&str],
    accept: impl Fn(&str) -> bool,
) -> Result<String, FetchError> {
    let mut child = spawn(program, args)?;
    let job = tree::Tree::attach(&child);

    // Keep stdin open until we are done: JSON-RPC servers exit on EOF.
    let mut stdin = child.stdin.take();
    if let Some(s) = stdin.as_mut() {
        for line in stdin_lines {
            let _ = writeln!(s, "{line}");
        }
        let _ = s.flush();
    }

    // Last stderr line, appended to errors so failures of the CLI are diagnosable.
    let last_err = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let last_err = last_err.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stderr);
            let mut buf = Vec::new();
            while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
                let line = String::from_utf8_lossy(&buf).trim().to_string();
                if !line.is_empty()
                    && let Ok(mut l) = last_err.lock() {
                        *l = line.chars().take(120).collect();
                    }
                buf.clear();
            }
        });
    }

    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            // Lossy decoding so a stray non-UTF-8 line (e.g. CP932) does not abort reading.
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = Instant::now() + TIMEOUT;
    let with_stderr = |msg: String| {
        let tail = last_err.lock().map(|l| l.clone()).unwrap_or_default();
        FetchError::Other(if tail.is_empty() { msg } else { format!("{msg}: {tail}") })
    };
    let result = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(FetchError::Other(format!("{program} がタイムアウトしました")));
        }
        match rx.recv_timeout(left) {
            Ok(line) if accept(&line) => break Ok(line),
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(FetchError::Other(format!("{program} がタイムアウトしました")));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Give the stderr reader a moment to catch the final message.
                std::thread::sleep(Duration::from_millis(100));
                break Err(with_stderr(format!("{program} が応答せずに終了しました")));
            }
        }
    };

    drop(stdin.take());
    drop(job); // kills the whole tree, releasing any inherited stdout handles
    let _ = child.kill();
    let _ = child.wait();
    // The reader ends once the pipe closes; not joined so an escaped grandchild can't hang us.
    drop(reader);
    result
}
