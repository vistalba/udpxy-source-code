// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The few system calls `rustix` does not wrap, issued directly from Rust
//! (`syscalls` crate: inline assembly, no C library): `recvmmsg`,
//! `setsockopt(SO_RCVLOWAT)` and `ioctl(SIOCGIFADDR)`.
//!
//! Struct layouts follow the kernel ABI (`struct iovec`, `struct
//! user_msghdr`, `struct mmsghdr`), identical on x86_64, aarch64 and armv7.

use rustix::fd::{AsRawFd, BorrowedFd};
use std::io;
use syscalls::{Sysno, syscall};

pub const SOL_SOCKET: usize = 1;
pub const SO_RCVLOWAT: usize = 18;
const SIOCGIFADDR: usize = 0x8915;
const MSG_DONTWAIT: usize = 0x40;

fn to_io(e: syscalls::Errno) -> io::Error {
    io::Error::from_raw_os_error(e.into_raw())
}

fn fd_arg(fd: BorrowedFd<'_>) -> usize {
    // INFALLIBLE: open descriptors are non-negative.
    usize::try_from(fd.as_raw_fd()).unwrap_or(usize::MAX)
}

/// `setsockopt(fd, level, opt, &int, sizeof(int))`.
pub fn setsockopt_int(fd: BorrowedFd<'_>, level: usize, opt: usize, val: i32) -> io::Result<()> {
    let v = val;
    // SAFETY: optval points to a live i32 for the duration of the call and
    // optlen is its exact size; the kernel only reads it.
    unsafe {
        syscall!(
            Sysno::setsockopt,
            fd_arg(fd),
            level,
            opt,
            &v as *const i32,
            std::mem::size_of::<i32>()
        )
    }
    .map(|_| ())
    .map_err(to_io)
}

/// First IPv4 address of interface `name` (`ioctl(SIOCGIFADDR)` on `fd`).
pub fn ifaddr_v4(fd: BorrowedFd<'_>, name: &str) -> Option<std::net::Ipv4Addr> {
    const IFNAMSIZ: usize = 16;
    if name.is_empty() || name.len() >= IFNAMSIZ || name.contains('\0') {
        return None;
    }
    // struct ifreq: char ifr_name[16]; union { struct sockaddr ifr_addr; … }
    // (40 bytes on 64-bit, 32 on 32-bit); 64 bytes is enough everywhere.
    let mut ifr = [0u8; 64];
    ifr[..name.len()].copy_from_slice(name.as_bytes());
    // SAFETY: `ifr` is a writable buffer at least as large as struct ifreq;
    // the kernel reads the name and writes the address into it.
    unsafe { syscall!(Sysno::ioctl, fd_arg(fd), SIOCGIFADDR, ifr.as_mut_ptr()) }.ok()?;
    // sockaddr_in at offset 16: family (2), port (2), address (4)
    let family = u16::from_ne_bytes([ifr[16], ifr[17]]);
    if family != 2 {
        return None;
    }
    Some(std::net::Ipv4Addr::new(ifr[20], ifr[21], ifr[22], ifr[23]))
}

/// `struct iovec`.
#[repr(C)]
#[derive(Clone, Copy)]
struct IoVec {
    base: *mut u8,
    len: usize,
}

/// `struct user_msghdr`.
#[repr(C)]
#[derive(Clone, Copy)]
struct MsgHdr {
    name: *mut u8,
    namelen: i32,
    iov: *mut IoVec,
    iovlen: usize,
    control: *mut u8,
    controllen: usize,
    flags: u32,
}

/// `struct mmsghdr`.
#[repr(C)]
#[derive(Clone, Copy)]
struct MMsgHdr {
    hdr: MsgHdr,
    len: u32,
}

/// Reusable storage for [`recv_batch`] (no allocation per call).
#[derive(Default)]
pub struct Batch {
    iovs: Vec<IoVec>,
    hdrs: Vec<MMsgHdr>,
    /// Received byte counts, one per datagram.
    pub lens: Vec<usize>,
}

/// Non-blocking batch receive (`recvmmsg` with `MSG_DONTWAIT`): datagram `i`
/// is stored at `data[slots[i].0 ..][.. slots[i].1]` (truncated to the slot
/// size like `read`); `b.lens` receives the byte counts. Returns the number of
/// datagrams received (0 when none were queued).
pub fn recv_batch(
    fd: BorrowedFd<'_>,
    data: &mut [u8],
    slots: &[(usize, usize)],
    b: &mut Batch,
) -> io::Result<usize> {
    b.iovs.clear();
    b.hdrs.clear();
    b.lens.clear();
    for &(off, len) in slots {
        let Some(slot) = data.get_mut(off..off + len) else {
            break;
        };
        b.iovs.push(IoVec {
            base: slot.as_mut_ptr(),
            len: slot.len(),
        });
    }
    if b.iovs.is_empty() {
        return Ok(0);
    }
    for iov in b.iovs.iter_mut() {
        b.hdrs.push(MMsgHdr {
            hdr: MsgHdr {
                name: std::ptr::null_mut(),
                namelen: 0,
                iov,
                iovlen: 1,
                control: std::ptr::null_mut(),
                controllen: 0,
                flags: 0,
            },
            len: 0,
        });
    }
    // SAFETY: every header points to one iovec in `b.iovs`, which points into a
    // distinct, live, writable region of `data`; neither vector is touched
    // until the call returns; no timeout pointer is passed.
    let r = unsafe {
        syscall!(
            Sysno::recvmmsg,
            fd_arg(fd),
            b.hdrs.as_mut_ptr(),
            b.hdrs.len(),
            MSG_DONTWAIT,
            0usize
        )
    };
    match r {
        Ok(n) => {
            b.lens.extend(b.hdrs.iter().take(n).map(|h| h.len as usize));
            Ok(n)
        }
        Err(e) if e == syscalls::Errno::EAGAIN || e == syscalls::Errno::EINTR => Ok(0),
        Err(e) => Err(to_io(e)),
    }
}
