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

/// Datagram source on a socket descriptor. Retries `EINTR` like `read_buf`,
/// except when a quit signal arrived: then it returns at once, so `/restart/`,
/// `docker stop` and udpxrec's end alarm take effect immediately instead of
/// after the 5 s receive timeout (LIKELY_ISSUES B12, B19).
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
                    Some(libc::EINTR) if sys::must_quit() => {
                        return ReadOutcome::Error(libc::EINTR)
                    }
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
                if c == libc::EINTR && !sys::must_quit() {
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

/// Reusable `iovec` storage (no allocation per batch).
#[derive(Default)]
pub struct IoVecs(Vec<libc::iovec>);

/// Write the byte ranges `segs` of `data` with `writev`.
///
/// With `complete` (blocking client socket) partial writes are continued until
/// everything is written, so a slow client never receives a truncated
/// TS stream (the C code drops the rest, LIKELY_ISSUES B16). Without it
/// (`UDPXY_ALLOW_PAUSES`, non-blocking socket) a single `writev` is made, like C.
pub fn write_segments(
    fd: RawFd,
    data: &[u8],
    segs: &[(usize, usize)],
    complete: bool,
    iov: &mut IoVecs,
) -> isize {
    iov.0.clear();
    let mut want = 0usize;
    for &(off, l) in segs {
        let Some(seg) = data.get(off..off + l) else {
            continue;
        };
        if seg.is_empty() {
            continue;
        }
        want += seg.len();
        iov.0.push(libc::iovec {
            iov_base: seg.as_ptr().cast_mut().cast(),
            iov_len: seg.len(),
        });
    }
    let mut total = 0usize;
    let mut first = 0usize;
    loop {
        // SAFETY of the call is documented in sys::writev_iovec: every iovec
        // points into `data`, which is borrowed for the duration of the call.
        match sys::writev_iovec(fd, &iov.0[first..]) {
            Ok(w) => {
                total += w;
                if !complete || total >= want || w == 0 {
                    return total as isize;
                }
                // Skip what was written and continue with the rest.
                let mut left = w;
                while first < iov.0.len() && left >= iov.0[first].iov_len {
                    left -= iov.0[first].iov_len;
                    first += 1;
                }
                if left > 0 {
                    if let Some(v) = iov.0.get_mut(first) {
                        // SAFETY: `left < iov_len`, so the new base stays inside
                        // the same slice of `data`.
                        v.iov_base = unsafe { v.iov_base.cast::<u8>().add(left).cast() };
                        v.iov_len -= left;
                    }
                }
            }
            Err(e) => {
                let c = e.raw_os_error().unwrap_or(0);
                if c == libc::EINTR && !sys::must_quit() {
                    continue;
                }
                if c == libc::EAGAIN {
                    tmlog!("Write on fd=[{fd}] timed out\n");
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
        write_segments(fd, data, ds.segments(), true, iov)
    } else {
        write_buf(fd, &data[..len.min(data.len())], verbose)
    }
}
