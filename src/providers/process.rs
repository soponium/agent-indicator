//! Runs CLI child processes hidden, with a timeout, and kills the whole process tree afterwards
//! (Windows: kill-on-close Job Object, Unix: process group).

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

/// Spawns `program args...`, writes `stdin_lines`, and returns the first stdout line
/// for which `accept` returns true. The process tree is killed afterwards.
pub fn run_until_line(
    program: &str,
    args: &[&str],
    stdin_lines: &[&str],
    accept: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tree::configure(&mut cmd);
    let mut child: Child = cmd.spawn().map_err(|e| format!("{program} を起動できません ({e})"))?;
    let job = tree::Tree::attach(&child);

    // Keep stdin open until we are done: JSON-RPC servers exit on EOF.
    let mut stdin = child.stdin.take();
    if let Some(s) = stdin.as_mut() {
        for line in stdin_lines {
            let _ = writeln!(s, "{line}");
        }
        let _ = s.flush();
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
    let result = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(format!("{program} がタイムアウトしました"));
        }
        match rx.recv_timeout(left) {
            Ok(line) if accept(&line) => break Ok(line),
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(format!("{program} がタイムアウトしました"));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(format!("{program} が応答せずに終了しました"));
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
