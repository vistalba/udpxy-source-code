// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Signals without signal handlers: [`SignalFd::open`] blocks the given
//! signals and returns a `signalfd` from which they are read like data.
//!
//! This crate holds the **only `unsafe` code** of udpxy-rust (three blocks):
//! the two system calls `rt_sigprocmask` and `signalfd4`, which `rustix` does
//! not offer as safe functions, and taking ownership of the descriptor the
//! kernel returns. Every other crate of the workspace forbids `unsafe`.
//!
//! ```
//! use udpxy_signal::{SignalFd, SIGUSR2};
//! let fd = SignalFd::open(&[SIGUSR2]).expect("signalfd");
//! assert!(fd.read_pending().is_empty());
//! ```

use rustix::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::io;
use syscalls::{Sysno, syscall};

/// `SIGHUP`.
pub const SIGHUP: i32 = 1;
/// `SIGINT`.
pub const SIGINT: i32 = 2;
/// `SIGQUIT`.
pub const SIGQUIT: i32 = 3;
/// `SIGUSR2` (used by the doc-test).
pub const SIGUSR2: i32 = 12;
/// `SIGTERM`.
pub const SIGTERM: i32 = 15;
/// `SIGCHLD`.
pub const SIGCHLD: i32 = 17;

/// Kernel signal set: bit `n - 1` stands for signal `n` (64 signals).
fn sigmask(signals: &[i32]) -> u64 {
    signals
        .iter()
        .filter(|&&s| (1..=64).contains(&s))
        .fold(0u64, |m, &s| m | (1u64 << (s - 1)))
}

fn to_io(e: syscalls::Errno) -> io::Error {
    io::Error::from_raw_os_error(e.into_raw())
}

/// A `signalfd` (close-on-exec, non-blocking) for a set of blocked signals.
#[derive(Debug)]
pub struct SignalFd(OwnedFd);

impl SignalFd {
    /// Block `signals` for the calling thread and open a `signalfd` for them.
    /// Child processes start with an empty mask (the standard library resets
    /// it before `exec`).
    ///
    /// # Errors
    /// The `errno` of `rt_sigprocmask` or `signalfd4`.
    pub fn open(signals: &[i32]) -> io::Result<Self> {
        const SIG_BLOCK: usize = 0;
        const SFD_FLAGS: usize = 0o2_000_000 | 0o4_000; // O_CLOEXEC | O_NONBLOCK
        let mask = sigmask(signals);
        let size = std::mem::size_of::<u64>();
        // SAFETY: `mask` is a live kernel sigset of `size` bytes that the kernel
        // only reads; no old mask is requested (null pointer).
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
        // SAFETY: as above; -1 (usize::MAX) asks for a new descriptor.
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
        let raw = i32::try_from(fd).map_err(|_| io::Error::from_raw_os_error(22))?;
        // SAFETY: the kernel just returned this new descriptor; nothing else
        // owns it.
        Ok(SignalFd(unsafe { OwnedFd::from_raw_fd(raw) }))
    }

    /// All signals that arrived since the last call (empty when none).
    pub fn read_pending(&self) -> Vec<i32> {
        // struct signalfd_siginfo is 128 bytes; ssi_signo is the first u32.
        let mut buf = [0u8; 128 * 8];
        let mut out = Vec::new();
        while let Ok(n) = rustix::io::read(&self.0, &mut buf) {
            if n == 0 {
                break;
            }
            let (records, _) = buf[..n].as_chunks::<128>();
            for rec in records {
                out.push(i32::from_ne_bytes([rec[0], rec[1], rec[2], rec[3]]));
            }
        }
        out
    }
}

impl AsFd for SignalFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_bits() {
        assert_eq!(sigmask(&[SIGHUP]), 1);
        assert_eq!(sigmask(&[SIGTERM, SIGCHLD]), (1 << 14) | (1 << 16));
        assert_eq!(sigmask(&[0, 65]), 0);
    }

    #[test]
    fn opens_without_pending_signals() {
        let fd = SignalFd::open(&[SIGUSR2]).expect("signalfd");
        assert!(fd.read_pending().is_empty());
    }
}
