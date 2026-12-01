//! Stream I/O shared by the relay and udpxrec: reading datagrams from the
//! multicast socket (`read_buf` semantics) and `write_data`.

use crate::sys;
use std::os::fd::RawFd;
use udpxy_core::dstream::{DStream, PacketSource, ReadOutcome};
use udpxy_core::{mperror, tmlog};

/// `IO_ERR`.
pub const IO_ERR: isize = -1;
/// `IO_BLK`: timed out / would block.
pub const IO_BLK: isize = -2;

/// Datagram source on a socket descriptor. Retries `EINTR` like `read_buf`.
pub struct FdSource {
    pub fd: RawFd,
}

impl PacketSource for FdSource {
    fn read(&mut self, buf: &mut [u8]) -> ReadOutcome {
        loop {
            match sys::read(self.fd, buf) {
                Ok(0) => return ReadOutcome::Eof,
                Ok(n) => return ReadOutcome::Data(n),
                Err(e) => match e.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(c) if c == libc::EAGAIN || c == libc::EWOULDBLOCK => {
                        return ReadOutcome::TimedOut
                    }
                    Some(c) => return ReadOutcome::Error(c),
                    None => return ReadOutcome::Error(0),
                },
            }
        }
    }

    fn fd(&self) -> i32 {
        self.fd
    }
}

fn would_block(e: i32) -> bool {
    e == libc::EAGAIN || e == libc::EWOULDBLOCK
}

/// `no_fault`: errors that are part of normal client behaviour.
pub fn no_fault(e: i32) -> bool {
    e == libc::EPIPE || e == libc::ECONNRESET || would_block(e)
}

/// `write_buf`: write all of `data`; `IO_BLK` on timeout/would-block, `IO_ERR`
/// on other errors.
pub fn write_buf(fd: RawFd, data: &[u8], verbose: bool) -> isize {
    let mut n = 0usize;
    let mut last_err = 0;
    let mut failed = data.is_empty();
    while n < data.len() {
        match sys::write(fd, &data[n..]) {
            Ok(0) => {
                failed = true;
                break;
            }
            Ok(w) => n += w,
            Err(e) => {
                let c = e.raw_os_error().unwrap_or(0);
                if c == libc::EINTR {
                    continue;
                }
                last_err = c;
                failed = true;
                break;
            }
        }
    }
    if failed {
        if would_block(last_err) {
            tmlog!("write_buf: socket time-out on write");
            return IO_BLK;
        }
        if !no_fault(last_err) || verbose {
            mperror!(last_err, "write_buf: write");
        }
        return IO_ERR;
    }
    n as isize
}

/// Reusable `iovec` storage for scattered (RTP-stripped) output.
#[derive(Default)]
pub struct IoVecs(Vec<libc::iovec>);

/// `write_data`: write the batch in `data[..len]` (or its RTP payload segments)
/// to `fd`.
pub fn write_data(
    ds: &DStream,
    data: &[u8],
    len: usize,
    fd: RawFd,
    iov: &mut IoVecs,
    verbose: bool,
) -> isize {
    if fd <= 0 {
        return 0;
    }
    if ds.is_scattered() {
        iov.0.clear();
        for &(off, l) in ds.segments() {
            let Some(seg) = data.get(off..off + l) else {
                continue;
            };
            iov.0.push(libc::iovec {
                iov_base: seg.as_ptr().cast_mut().cast(),
                iov_len: seg.len(),
            });
        }
        // SAFETY of the call is documented in sys::writev_iovec: every iovec
        // points into `data`, which is borrowed for the duration of the call.
        match sys::writev_iovec(fd, &iov.0) {
            Ok(n) => n as isize,
            Err(e) => {
                let c = e.raw_os_error().unwrap_or(0);
                let mut error = IO_ERR;
                if c == libc::EAGAIN {
                    tmlog!("Write on fd=[{fd}] timed out\n");
                    error = IO_BLK;
                }
                mperror!(c, "write_data: writev");
                error
            }
        }
    } else {
        write_buf(fd, &data[..len.min(data.len())], verbose)
    }
}
