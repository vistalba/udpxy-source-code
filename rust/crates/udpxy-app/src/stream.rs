// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Stream I/O shared by the relay and udpxrec: reading datagrams from the
//! multicast socket (`read_buf` semantics) and `write_data`.

use crate::sys::{self, EAGAIN, ECONNRESET, EINTR, EPIPE, Readable};
use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use std::io::IoSlice;
use std::time::{Duration, Instant};
use udpxy_core::dstream::{DStream, PacketSource, ReadOutcome};
use udpxy_core::{mperror, tmlog};

/// `IO_ERR`.
pub const IO_ERR: isize = -1;
/// `IO_BLK`: timed out / would block.
pub const IO_BLK: isize = -2;

/// Datagram source on a socket. Waits with `poll` on the socket and the
/// `signalfd`, so a quit signal (`/restart/`, `docker stop`) or the udpxrec
/// end time ends the read at once (issue B12, B19), like `EINTR` in C.
pub struct FdSource<'a> {
    pub fd: BorrowedFd<'a>,
    /// Receive timeout (`SO_RCVTIMEO` of the original), `None` = forever.
    pub timeout: Option<Duration>,
    /// End of recording (udpxrec `-e`; the original uses `alarm`).
    pub deadline: Option<Instant>,
}

impl<'a> FdSource<'a> {
    pub fn new(fd: BorrowedFd<'a>, timeout: Option<Duration>) -> Self {
        FdSource {
            fd,
            timeout,
            deadline: None,
        }
    }
}

impl PacketSource for FdSource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> ReadOutcome {
        if self.deadline.is_none() && sys::signal_fd().is_none() {
            // Relay process: no signals to watch (SIGTERM ends it), so read
            // directly; the socket's SO_RCVTIMEO is the timeout. One system
            // call per wakeup on the hot path.
            loop {
                match rustix::io::read(self.fd, &mut *buf) {
                    Ok(0) => return ReadOutcome::Eof,
                    Ok(n) => return ReadOutcome::Data(n),
                    Err(Errno::INTR) => continue,
                    Err(Errno::AGAIN) => return ReadOutcome::TimedOut,
                    Err(e) => return ReadOutcome::Error(e.raw_os_error()),
                }
            }
        }
        loop {
            let mut wait = self.timeout;
            let mut at_deadline = false;
            if let Some(d) = self.deadline {
                let left = d.saturating_duration_since(Instant::now());
                if wait.is_none_or(|w| left <= w) {
                    wait = Some(left);
                    at_deadline = true;
                }
            }
            match sys::wait_readable(self.fd, wait) {
                Readable::Yes => {}
                Readable::Quit => return ReadOutcome::Error(EINTR),
                Readable::Timeout if at_deadline => {
                    sys::request_quit();
                    return ReadOutcome::Error(EINTR);
                }
                Readable::Timeout => return ReadOutcome::TimedOut,
                Readable::Error(e) => return ReadOutcome::Error(e),
            }
            match rustix::io::read(self.fd, &mut *buf) {
                Ok(0) => return ReadOutcome::Eof,
                Ok(n) => return ReadOutcome::Data(n),
                Err(Errno::INTR | Errno::AGAIN) => continue,
                Err(e) => return ReadOutcome::Error(e.raw_os_error()),
            }
        }
    }

    fn fd(&self) -> i32 {
        sys::fdnum(self.fd)
    }
}

/// `no_fault`: errors that are part of normal client behaviour.
pub fn no_fault(e: i32) -> bool {
    e == EPIPE || e == ECONNRESET || e == EAGAIN
}

/// `write_buf`: write all of `data`; `IO_BLK` on timeout/would-block, `IO_ERR`
/// on other errors.
pub fn write_buf(fd: impl AsFd, data: &[u8], verbose: bool) -> isize {
    let fd = fd.as_fd();
    let mut n = 0usize;
    let mut last_err = 0;
    let mut failed = data.is_empty();
    while n < data.len() {
        match rustix::io::write(fd, &data[n..]) {
            Ok(0) => {
                failed = true;
                break;
            }
            Ok(w) => n += w,
            Err(Errno::INTR) if !sys::must_quit() => continue,
            Err(e) => {
                last_err = e.raw_os_error();
                failed = true;
                break;
            }
        }
    }
    if failed {
        if last_err == EAGAIN {
            tmlog!("write_buf: socket time-out on write");
            return IO_BLK;
        }
        if !no_fault(last_err) || verbose {
            mperror!(last_err, "write_buf: write");
        }
        return IO_ERR;
    }
    isize::try_from(n).unwrap_or(isize::MAX)
}

/// Write the byte ranges `segs` of `data` with `writev`.
///
/// With `complete` (blocking client socket) partial writes are continued until
/// everything is written, so a slow client never receives a truncated
/// TS stream (the C code drops the rest, issue B16). Without it
/// (`UDPXY_ALLOW_PAUSES`, non-blocking socket) a single `writev` is made, like C.
pub fn write_segments(
    fd: impl AsFd,
    data: &[u8],
    segs: &[(usize, usize)],
    complete: bool,
) -> isize {
    let fd = fd.as_fd();
    let mut iov: Vec<IoSlice<'_>> = Vec::with_capacity(segs.len());
    for &(off, l) in segs {
        match data.get(off..off + l) {
            Some(seg) if !seg.is_empty() => iov.push(IoSlice::new(seg)),
            _ => {}
        }
    }
    let want: usize = iov.iter().map(|s| s.len()).sum();
    let mut total = 0usize;
    let mut rest: &mut [IoSlice<'_>] = &mut iov;
    loop {
        match rustix::io::writev(fd, rest) {
            Ok(w) => {
                total += w;
                if !complete || total >= want || w == 0 {
                    return isize::try_from(total).unwrap_or(isize::MAX);
                }
                IoSlice::advance_slices(&mut rest, w);
            }
            Err(Errno::INTR) if !sys::must_quit() => continue,
            Err(e) => {
                let c = e.raw_os_error();
                if c == EAGAIN {
                    tmlog!("Write on fd=[{}] timed out\n", sys::fdnum(fd));
                    mperror!(c, "write_data: writev");
                    return IO_BLK;
                }
                mperror!(c, "write_data: writev");
                return IO_ERR;
            }
        }
    }
}

/// `write_data`: write the batch in `data[..len]` (or its RTP payload segments)
/// to `fd`.
pub fn write_data(ds: &DStream, data: &[u8], len: usize, fd: impl AsFd, verbose: bool) -> isize {
    if ds.is_scattered() {
        write_segments(fd, data, ds.segments(), true)
    } else {
        write_buf(fd, &data[..len.min(data.len())], verbose)
    }
}
