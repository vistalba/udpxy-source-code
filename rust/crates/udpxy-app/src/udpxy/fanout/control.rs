// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The control socket between the server and a fan-out relay: handing over\nclients (`SCM_RIGHTS`) and reporting departures.

use super::*;

// ---- control socket ------------------------------------------------------

/// `socketpair(AF_UNIX, SOCK_SEQPACKET)`, close-on-exec: (server end, relay end).
/// The server end is non-blocking.
pub fn control_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let (a, b) = rustix::net::socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?;
    sock::set_nblock(&a, true).map_err(|_| io::Error::from_raw_os_error(sys::EINVAL))?;
    Ok((a, b))
}

/// Server → relay: hand over client `id`.
pub fn send_client(ctl: impl AsFd, id: u32, client: BorrowedFd<'_>) -> io::Result<()> {
    let fds = [client];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut anc = SendAncillaryBuffer::new(&mut space);
    if !anc.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(io::Error::from_raw_os_error(sys::EINVAL));
    }
    let id = id.to_ne_bytes();
    let n = rustix::net::sendmsg(ctl, &[IoSlice::new(&id)], &mut anc, SendFlags::NOSIGNAL)?;
    if n == id.len() {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(sys::EINVAL))
    }
}

/// Relay side: next handed-over client; `Ok(None)` when the server closed
/// the control socket.
pub fn recv_client(ctl: impl AsFd) -> Result<Option<(u32, OwnedFd)>, Errno> {
    loop {
        let mut id = [0u8; 4];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut anc = RecvAncillaryBuffer::new(&mut space);
        let r = rustix::net::recvmsg(
            &ctl,
            &mut [IoSliceMut::new(&mut id)],
            &mut anc,
            RecvFlags::CMSG_CLOEXEC,
        )?;
        if r.bytes == 0 {
            return Ok(None);
        }
        let mut fd = None;
        for msg in anc.drain() {
            if let RecvAncillaryMessage::ScmRights(mut fds) = msg {
                fd = fds.next();
            }
        }
        if let (4, Some(fd)) = (r.bytes, fd) {
            return Ok(Some((u32::from_ne_bytes(id), fd)));
        }
        // malformed message (cannot come from the server): ignore it
    }
}

/// Relay → server: client `id` has gone.
pub fn send_gone(ctl: impl AsFd, id: u32) {
    let _ = rustix::net::send(ctl, &id.to_ne_bytes(), SendFlags::NOSIGNAL);
}

/// Server side: next departed client id; `Ok(None)` when the relay closed
/// its end (it exited).
pub fn recv_gone(ctl: impl AsFd) -> Result<Option<u32>, Errno> {
    let mut id = [0u8; 4];
    let (n, _) = rustix::net::recv(ctl, &mut id, RecvFlags::empty())?;
    Ok(match n {
        0 => None,
        4 => Some(u32::from_ne_bytes(id)),
        _ => Some(0), // malformed: no client has id 0
    })
}
