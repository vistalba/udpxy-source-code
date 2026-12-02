// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Process control in pure Rust (no C library calls from this crate):
//! signals through `signalfd`, waiting with `poll`, child processes,
//! daemon mode, pidfile, nice value and Linux capabilities.
//!
//! System calls go through `rustix` (linux_raw backend) and, for the two that
//! `rustix` does not wrap (`rt_sigprocmask`, `signalfd4`), the `syscalls`
//! crate. No signal handler is ever installed: the signals the program reacts
//! to are blocked and read from a `signalfd`, so there is no async-signal
//! context and no `unsafe` handler code at all.

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitOptions};
use rustix::thread::CapabilitySet;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use syscalls::{Sysno, syscall};
use udpxy_core::mperror;

// Signal numbers (identical on x86_64, aarch64 and arm).
pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGQUIT: i32 = 3;
pub const SIGTERM: i32 = 15;
pub const SIGCHLD: i32 = 17;

// errno values used for decisions (asm-generic, identical on all targets).
pub const EINTR: i32 = 4;
pub const EAGAIN: i32 = 11;
pub const EINVAL: i32 = 22;
pub const EPIPE: i32 = 32;
pub const ECONNRESET: i32 = 104;

/// Set by SIGTERM/SIGQUIT/SIGINT (and the udpxrec end time): `g_quit`.
static QUIT: AtomicBool = AtomicBool::new(false);
/// Set by SIGCHLD: `g_childexit`.
pub static CHILD_EXIT: AtomicBool = AtomicBool::new(false);

/// The process' `signalfd` (created by [`init_signals`]).
static SIGFD: OnceLock<OwnedFd> = OnceLock::new();

pub fn must_quit() -> bool {
    QUIT.load(Ordering::SeqCst)
}

/// Request the end of the main loop (as a quit signal would).
pub fn request_quit() {
    QUIT.store(true, Ordering::SeqCst);
}

pub fn errno_of(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

fn sigmask(signals: &[i32]) -> u64 {
    signals
        .iter()
        .filter(|&&s| (1..=64).contains(&s))
        .fold(0u64, |m, &s| m | (1u64 << (s - 1)))
}

fn to_io(e: syscalls::Errno) -> io::Error {
    io::Error::from_raw_os_error(e.into_raw())
}

/// Block `signals` and route them to a `signalfd` (`SFD_CLOEXEC |
/// SFD_NONBLOCK`). Child processes start with an empty mask (the standard
/// library resets it before `exec`).
pub fn init_signals(signals: &[i32]) -> io::Result<()> {
    const SIG_BLOCK: usize = 0;
    const SFD_FLAGS: usize = 0o2_000_000 | 0o4_000; // O_CLOEXEC | O_NONBLOCK
    let mask = sigmask(signals);
    let size = std::mem::size_of::<u64>();
    // SAFETY: `mask` is a live kernel sigset (64 bits, `size` bytes) that the
    // kernel only reads; no old mask is requested (null pointer).
    unsafe {
        syscall!(
            Sysno::rt_sigprocmask,
            SIG_BLOCK,
            &mask as *const u64,
            0usize,
            size
        )
    }
    .map_err(to_io)?;
    // SAFETY: as above; -1 asks for a new descriptor.
    let fd = unsafe {
        syscall!(
            Sysno::signalfd4,
            usize::MAX,
            &mask as *const u64,
            size,
            SFD_FLAGS
        )
    }
    .map_err(to_io)?;
    let raw = i32::try_from(fd).map_err(|_| io::Error::from_raw_os_error(EINVAL))?;
    // SAFETY: the kernel just returned this new descriptor; nothing else owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(raw) };
    // A second call (never made) would keep the first descriptor.
    let _ = SIGFD.set(owned);
    Ok(())
}

/// The `signalfd`, if signals were initialised.
pub fn signal_fd() -> Option<BorrowedFd<'static>> {
    SIGFD.get().map(AsFd::as_fd)
}

/// Read all pending signals and update the quit / child flags.
pub fn drain_signals() {
    let Some(fd) = signal_fd() else { return };
    // struct signalfd_siginfo is 128 bytes; ssi_signo is the first u32.
    let mut buf = [0u8; 128 * 8];
    while let Ok(n) = rustix::io::read(fd, &mut buf) {
        if n == 0 {
            break;
        }
        for rec in buf[..n].chunks_exact(128) {
            let signo = i32::from_ne_bytes([rec[0], rec[1], rec[2], rec[3]]);
            match signo {
                SIGCHLD => CHILD_EXIT.store(true, Ordering::SeqCst),
                SIGTERM | SIGQUIT | SIGINT => request_quit(),
                _ => {}
            }
        }
    }
}

fn timespec(d: Duration) -> Timespec {
    Timespec {
        tv_sec: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(d.subsec_nanos()),
    }
}

/// Result of [`wait_ready`].
pub enum Wait {
    /// Indices (into the input) of the readable descriptors.
    Ready(Vec<usize>),
    Timeout,
    /// Only a signal arrived (flags updated, see [`must_quit`]).
    Signal,
    Error(i32),
}

/// `poll` for readability on `fds` plus the `signalfd`, with an optional
/// timeout. Pending signals are drained before returning.
pub fn wait_ready(fds: &[BorrowedFd<'_>], timeout: Option<Duration>) -> Wait {
    let sig = signal_fd();
    let mut pfds: Vec<PollFd<'_>> = fds
        .iter()
        .map(|&fd| PollFd::from_borrowed_fd(fd, PollFlags::IN))
        .collect();
    if let Some(s) = sig {
        pfds.push(PollFd::from_borrowed_fd(s, PollFlags::IN));
    }
    let ts = timeout.map(timespec);
    match rustix::event::poll(&mut pfds, ts.as_ref()) {
        Err(Errno::INTR) => Wait::Signal,
        Err(e) => Wait::Error(e.raw_os_error()),
        Ok(0) => Wait::Timeout,
        Ok(_) => {
            let ready: Vec<usize> = pfds[..fds.len()]
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.revents().is_empty())
                .map(|(i, _)| i)
                .collect();
            if sig.is_some() && pfds.last().is_some_and(|p| !p.revents().is_empty()) {
                drain_signals();
                if ready.is_empty() {
                    return Wait::Signal;
                }
            }
            Wait::Ready(ready)
        }
    }
}

/// Outcome of [`wait_readable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readable {
    Yes,
    Timeout,
    /// A quit signal arrived.
    Quit,
    Error(i32),
}

/// Wait until `fd` is readable, the timeout passes, or a quit signal arrives
/// (other signals, e.g. SIGCHLD, do not end the wait).
pub fn wait_readable(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> Readable {
    let deadline = timeout.map(|t| Instant::now() + t);
    loop {
        if must_quit() {
            return Readable::Quit;
        }
        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        match wait_ready(&[fd], left) {
            Wait::Ready(_) => return Readable::Yes,
            Wait::Timeout => return Readable::Timeout,
            Wait::Error(e) => return Readable::Error(e),
            Wait::Signal => {}
        }
    }
}

/// `sleep(sec)` that a quit signal interrupts: returns the unslept seconds
/// (non-zero when interrupted), like `sleep(3)`.
pub fn sleep(sec: u32) -> u32 {
    let end = Instant::now() + Duration::from_secs(u64::from(sec));
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return 0;
        }
        if must_quit() {
            return u32::try_from(left.as_secs()).unwrap_or(u32::MAX).max(1);
        }
        let _ = wait_ready(&[], Some(left));
    }
}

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

fn kill(pid: i32, sig: Signal) -> Result<(), i32> {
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
const DAEMON_ENV: &str = "UDPXY_INTERNAL_DAEMON";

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
        // SAFETY: the process is single-threaded (ADR-002); no other code
        // reads or writes the environment concurrently.
        unsafe { std::env::remove_var(DAEMON_ENV) };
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
static PIDFILE: OnceLock<OwnedFd> = OnceLock::new();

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

/// Raw descriptor number (for log messages).
pub fn fdnum(fd: impl AsFd) -> i32 {
    fd.as_fd().as_raw_fd()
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

    #[test]
    fn sigmask_bits() {
        assert_eq!(sigmask(&[SIGHUP]), 1);
        assert_eq!(sigmask(&[SIGTERM, SIGCHLD]), (1 << 14) | (1 << 16));
    }
}
