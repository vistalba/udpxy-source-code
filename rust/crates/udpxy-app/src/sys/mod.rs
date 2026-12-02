// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Process control in pure Rust (no C library calls from this crate):
//! signals through `signalfd`, waiting with `poll`, child processes,
//! daemon mode, pidfile, nice value and Linux capabilities.
//!
//! System calls go through `rustix` (linux_raw backend); the signalfd comes
//! from `udpxy-signal`, the only crate with `unsafe` code. No signal handler
//! is ever installed: the signals the program reacts to are blocked and read
//! from a `signalfd`, so there is no async-signal context at all.

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitOptions};
use rustix::thread::CapabilitySet;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use udpxy_core::mperror;
use udpxy_signal::SignalFd;

pub use udpxy_signal::{SIGCHLD, SIGHUP, SIGINT, SIGQUIT, SIGTERM};

// errno values used for decisions (asm-generic, identical on all targets).

mod process;
pub(crate) use process::*;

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
static SIGFD: OnceLock<SignalFd> = OnceLock::new();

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

/// Block `signals` and route them to a `signalfd` (close-on-exec,
/// non-blocking). Child processes start with an empty mask (the standard
/// library resets it before `exec`).
pub fn init_signals(signals: &[i32]) -> io::Result<()> {
    let fd = SignalFd::open(signals)?;
    // A second call (never made) would keep the first descriptor.
    let _ = SIGFD.set(fd);
    Ok(())
}

/// The `signalfd`, if signals were initialised.
pub fn signal_fd() -> Option<BorrowedFd<'static>> {
    SIGFD.get().map(AsFd::as_fd)
}

/// Read all pending signals and update the quit / child flags.
pub fn drain_signals() {
    let Some(fd) = SIGFD.get() else { return };
    for signo in fd.read_pending() {
        match signo {
            SIGCHLD => CHILD_EXIT.store(true, Ordering::SeqCst),
            SIGTERM | SIGQUIT | SIGINT => request_quit(),
            _ => {}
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

/// Raw descriptor number (for log messages).
pub fn fdnum(fd: impl AsFd) -> i32 {
    fd.as_fd().as_raw_fd()
}
