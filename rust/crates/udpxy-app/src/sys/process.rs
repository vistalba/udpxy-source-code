// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Child processes, nice value, daemon mode, pidfile and capabilities.

use super::*;

/// `waitpid(-1, &status, options)`: reaped pid, `None` when nothing (more) to
/// reap, `Err(errno)` on error.
pub fn waitpid_any(nohang: bool) -> Result<Option<i32>, i32> {
    let opts = if nohang {
        WaitOptions::NOHANG
    } else {
        WaitOptions::empty()
    };
    match rustix::process::waitpid(None, opts) {
        Ok(Some((pid, _))) => Ok(Some(pid.as_raw_nonzero().get())),
        Ok(None) => Ok(None),
        Err(e) => Err(e.raw_os_error()),
    }
}

/// `kill(pid, SIGTERM)`.
pub fn terminate(pid: i32) -> Result<(), i32> {
    kill(pid, Signal::TERM)
}

/// `kill(pid, SIGKILL)`.
pub fn kill_hard(pid: i32) -> Result<(), i32> {
    kill(pid, Signal::KILL)
}

pub(crate) fn kill(pid: i32, sig: Signal) -> Result<(), i32> {
    let p = Pid::from_raw(pid).ok_or(EINVAL)?;
    rustix::process::kill_process(p, sig).map_err(|e| e.raw_os_error())
}

/// `geteuid() == 0`.
pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// Expected nice value after `nice(incr)` from `cur` (musl clamping).
pub fn nice_target(cur: i32, incr: i32) -> i32 {
    let p = if incr > -40 && incr < 40 {
        cur + incr
    } else {
        incr
    };
    p.clamp(-20, 19)
}

/// `nice(incr)` with musl semantics (clamped, `EACCES` reported as `EPERM`).
pub fn nice(incr: i32) -> Result<i32, i32> {
    let cur = rustix::process::getpriority_process(None).map_err(|e| e.raw_os_error())?;
    let target = nice_target(cur, incr);
    match rustix::process::setpriority_process(None, target) {
        Ok(()) => Ok(target),
        Err(Errno::ACCESS) => Err(Errno::PERM.raw_os_error()),
        Err(e) => Err(e.raw_os_error()),
    }
}

/// `set_nice(val, log)`.
pub fn set_nice(val: i32) -> Result<(), i32> {
    if val == 0 {
        return Ok(());
    }
    if let Err(e) = nice(val) {
        mperror!(e, "set_nice: nice");
        return Err(e);
    }
    udpxy_core::tmlog!("Nice value incremented by {val}\n");
    Ok(())
}

/// Environment marker of the re-executed daemon process.
pub const DAEMON_ENV: &str = "UDPXY_INTERNAL_DAEMON";

/// Path of the running executable for re-execution (`/proc/self/exe` keeps
/// working even if the file was replaced on disk).
pub fn self_exe(argv0: &str) -> std::path::PathBuf {
    let proc_exe = std::path::Path::new("/proc/self/exe");
    if proc_exe.exists() {
        return proc_exe.to_path_buf();
    }
    std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from(argv0))
}

/// `daemonize(0, log)`. The original forks twice; here the program starts
/// itself again (same arguments, marker in the environment) and the first
/// process exits 0. The new process detaches: new session, `chdir("/")`,
/// `umask(0)`, standard streams on `/dev/null`, SIGHUP blocked. Returns 0 in
/// the daemon.
pub fn daemonize(args: &[std::ffi::OsString]) -> i32 {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if std::env::var_os(DAEMON_ENV).is_some() {
        // The marker stays in this process' environment (removing it would
        // need `unsafe`); relay processes are started without it.
        if let Err(e) = rustix::process::setsid() {
            mperror!(e.raw_os_error(), "daemonize: setsid");
            return -1;
        }
        if let Err(e) = rustix::process::chdir("/") {
            mperror!(e.raw_os_error(), "daemonize: chdir");
            return -1;
        }
        rustix::process::umask(rustix::fs::Mode::empty());
        return 0;
    }
    let argv0 = args.first().cloned().unwrap_or_default();
    let mut cmd = Command::new(self_exe(&argv0.to_string_lossy()));
    cmd.arg0(&argv0)
        .args(args.iter().skip(1))
        .env(DAEMON_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(_) => std::process::exit(0),
        Err(e) => {
            mperror!(errno_of(&e), "daemonize: fork");
            -1
        }
    }
}

/// `PIDFILE_DIR` on Linux.
pub const PIDFILE_DIR: &str = "/var/run";

/// `set_pidfile`: `/var/run/<app><port>.pid` if the directory is writable.
pub fn pidfile_path(app: &str, port: i32) -> Result<String, i32> {
    rustix::fs::access(PIDFILE_DIR, rustix::fs::Access::WRITE_OK).map_err(|e| e.raw_os_error())?;
    Ok(format!("{PIDFILE_DIR}/{app}{port}.pid"))
}

/// The open, locked pidfile (held for the life of the process).
pub(crate) static PIDFILE: OnceLock<OwnedFd> = OnceLock::new();

/// `make_pidfile`: create, lock (`F_SETLK`), truncate and write the pid. The
/// descriptor stays open for the life of the process to hold the lock.
pub fn make_pidfile(path: &str, pid: u32) -> i32 {
    use rustix::fs::{FlockOperation, Mode, OFlags};
    let fd = match rustix::fs::open(
        path,
        OFlags::CREATE | OFlags::WRONLY | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    ) {
        Ok(fd) => fd,
        Err(e) => {
            mperror!(e.raw_os_error(), "make_pidfile - open");
            return 1;
        }
    };
    if let Err(e) = rustix::fs::fcntl_lock(&fd, FlockOperation::NonBlockingLockExclusive) {
        if e == Errno::ACCESS || e == Errno::AGAIN {
            crate::eprint_raw(&format!(
                "File [{path}] is locked (another instance of daemon must be running)\n"
            ));
            std::process::exit(1);
        }
        mperror!(e.raw_os_error(), "wlock_file");
        return -1;
    }
    if let Err(e) = rustix::fs::ftruncate(&fd, 0) {
        mperror!(e.raw_os_error(), "make_pidfile - ftruncate");
        return -1;
    }
    let text = pid.to_string();
    match rustix::io::write(&fd, text.as_bytes()) {
        Ok(n) if n == text.len() => {}
        Ok(_) => {
            mperror!(0, "make_pidfile - write");
            return 1;
        }
        Err(e) => {
            mperror!(e.raw_os_error(), "make_pidfile - write");
            return 1;
        }
    }
    let _ = PIDFILE.set(fd);
    0
}

/// `unlink(path)` with the original's error report.
pub fn unlink_pidfile(path: &str) {
    if let Err(e) = std::fs::remove_file(path) {
        mperror!(errno_of(&e), "unlink [{path}]");
    }
}

// ---- Linux capabilities (least privilege) --------------------------------

/// Make `cap` effective if it is permitted (e.g. granted as file capability
/// `cap_net_bind_service=p` to the non-root image user). No-op otherwise.
pub fn raise_cap(cap: CapabilitySet) {
    if let Ok(mut c) = rustix::thread::capabilities(None) {
        if c.permitted.contains(cap) && !c.effective.contains(cap) {
            c.effective |= cap;
            let _ = rustix::thread::set_capabilities(None, c);
        }
    }
}

/// Drop every capability except `keep` (effective, permitted and inheritable)
/// and set `PR_SET_NO_NEW_PRIVS`. Called once the listening socket exists:
/// nothing later needs privileges, except `CAP_SYS_NICE` for a negative `-n`.
pub fn drop_caps(keep: CapabilitySet) {
    if let Ok(mut c) = rustix::thread::capabilities(None) {
        c.effective &= keep;
        c.permitted &= keep;
        c.inheritable = CapabilitySet::empty();
        if let Err(e) = rustix::thread::set_capabilities(None, c) {
            mperror!(e.raw_os_error(), "drop_caps: capset");
        }
    }
    let _ = rustix::thread::set_no_new_privs(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_clamps_like_musl() {
        assert_eq!(nice_target(0, 5), 5);
        assert_eq!(nice_target(15, 10), 19);
        assert_eq!(nice_target(0, -30), -20);
        assert_eq!(nice_target(3, 100), 19);
    }
}
