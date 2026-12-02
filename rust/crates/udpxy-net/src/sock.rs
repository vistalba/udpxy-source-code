// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Socket operations from `netop.c`, implemented with `rustix` (pure-Rust
//! system calls, no C library).

use rustix::fd::{AsFd, OwnedFd};
use rustix::net::sockopt::{self, Timeout};
use rustix::net::{AddressFamily, SocketFlags, SocketType};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;
use udpxy_core::{cstr, mperror};

/// Error codes of the original.
pub const ERR_PARAM: i32 = 1;
/// Error code of the original for internal failures.
pub const ERR_INTERNAL: i32 = 3;

/// A socket (owned descriptor).
pub type Socket = OwnedFd;

/// A failure that has already been reported to the log (`mperror`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported;

fn errno(e: rustix::io::Errno) -> i32 {
    e.raw_os_error()
}

/// `set_nblock(fd, set)`.
pub fn set_nblock(fd: impl AsFd, set: bool) -> Result<(), Reported> {
    let fd = fd.as_fd();
    let flags = rustix::fs::fcntl_getfl(fd).map_err(|e| {
        mperror!(errno(e), "set_nblock: fcntl() getting flags");
        Reported
    })?;
    let new = if set {
        flags | rustix::fs::OFlags::NONBLOCK
    } else {
        flags - rustix::fs::OFlags::NONBLOCK
    };
    rustix::fs::fcntl_setfl(fd, new).map_err(|e| {
        mperror!(
            errno(e),
            "set_nblock: fcntl() {} non-blocking mode",
            if set { "setting" } else { "clearing" }
        );
        Reported
    })
}

/// `setup_listener`: non-blocking TCP listener with `SO_REUSEADDR`.
/// `ipaddr` empty = INADDR_ANY. (The original also set `SO_RCVLOWAT = 10`;
/// requests are collected until complete here, so it is not needed.)
pub fn setup_listener(ipaddr: &str, port: u16, backlog: i32) -> Result<Socket, i32> {
    let addr = if ipaddr.is_empty() {
        Ipv4Addr::UNSPECIFIED
    } else {
        cstr::inet_aton(ipaddr).ok_or(ERR_PARAM)?
    };
    let fail = |e: rustix::io::Errno| {
        mperror!(errno(e), "setup_listener: socket/bind/listen error");
        ERR_INTERNAL
    };
    let s = rustix::net::socket_with(
        AddressFamily::INET,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .map_err(fail)?;
    if let Err(e) = sockopt::set_socket_reuseaddr(&s, true) {
        mperror!(errno(e), "setup_listener: setsockopt SO_REUSEADDR");
        return Err(ERR_INTERNAL);
    }
    rustix::net::bind(&s, &SocketAddrV4::new(addr, port)).map_err(fail)?;
    rustix::net::listen(&s, if backlog > 0 { backlog } else { 1 }).map_err(fail)?;
    Ok(s)
}

/// Multicast membership parameters.
#[derive(Debug, Clone, Copy)]
pub struct Membership {
    /// Multicast group.
    pub group: Ipv4Addr,
    /// Interface address (`-m`), `0.0.0.0` = default.
    pub ifaddr: Ipv4Addr,
    /// SSM source, `0.0.0.0` = none.
    pub source: Ipv4Addr,
}

/// `set_multicast(…, "ADD" | "DROP")`.
pub fn set_multicast(s: &Socket, m: &Membership, add: bool) -> Result<(), Reported> {
    let res = match (m.source.is_unspecified(), add) {
        (true, true) => sockopt::set_ip_add_membership(s, &m.group, &m.ifaddr),
        (true, false) => sockopt::set_ip_drop_membership(s, &m.group, &m.ifaddr),
        (false, true) => sockopt::set_ip_add_source_membership(s, &m.group, &m.ifaddr, &m.source),
        (false, false) => sockopt::set_ip_drop_source_membership(s, &m.group, &m.ifaddr, &m.source),
    };
    res.map_err(|e| {
        mperror!(
            errno(e),
            "set_multicast: setsockopt MCAST option: {}",
            if add { "ADD" } else { "DROP" }
        );
        Reported
    })
}

/// `setup_mcast_listener`: UDP socket bound to `group:port`, joined (SSM if a
/// source is given), receive buffer raised to `sockbuflen` (0 = keep).
pub fn setup_mcast_listener(
    m: &Membership,
    port: u16,
    sockbuflen: usize,
) -> Result<Socket, Reported> {
    let s = rustix::net::socket_with(
        AddressFamily::INET,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .map_err(|e| {
        mperror!(errno(e), "setup_mcast_listener: socket");
        Reported
    })?;
    if sockbuflen != 0 {
        let cur = get_rcvbuf(&s)?;
        if sockbuflen > cur {
            set_rcvbuf(&s, sockbuflen)?;
        }
    }
    sockopt::set_socket_reuseaddr(&s, true).map_err(|e| {
        mperror!(errno(e), "setup_mcast_listener: setsockopt SO_REUSEADDR");
        Reported
    })?;
    sockopt::set_socket_reuseport(&s, true).map_err(|e| {
        mperror!(errno(e), "setup_mcast_listener: setsockopt SO_REUSEPORT");
        Reported
    })?;
    rustix::net::bind(&s, &SocketAddrV4::new(m.group, port)).map_err(|e| {
        mperror!(errno(e), "setup_mcast_listener: bind");
        Reported
    })?;
    set_multicast(&s, m, true)?;
    if !m.ifaddr.is_unspecified() {
        sockopt::set_ip_multicast_if(&s, &m.ifaddr).map_err(|e| {
            mperror!(
                errno(e),
                "setup_mcast_listener: setsockopt(, IPPROTO_IP, IP_MULTICAST_IF, ...)"
            );
            Reported
        })?;
    }
    Ok(s)
}

/// `close_mcast_listener`: drop membership, then close (on drop).
pub fn close_mcast_listener(s: Socket, m: &Membership) {
    let _ = set_multicast(&s, m, false);
    drop(s);
}

/// `renew_multicast`: drop and re-add membership.
pub fn renew_multicast(s: &Socket, m: &Membership) -> Result<(), Reported> {
    set_multicast(s, m, false)?;
    set_multicast(s, m, true)
}

fn secs(v: u16) -> Option<Duration> {
    // A zero timeval means "no timeout" for SO_RCVTIMEO/SO_SNDTIMEO.
    (v != 0).then(|| Duration::from_secs(u64::from(v)))
}

/// `set_timeouts(rsock, ssock, rcv, 0, snd, 0)`.
pub fn set_timeouts(
    rsock: Option<&Socket>,
    ssock: Option<&Socket>,
    rcv: u16,
    snd: u16,
) -> Result<(), i32> {
    if let Some(r) = rsock {
        sockopt::set_socket_timeout(r, Timeout::Recv, secs(rcv)).map_err(|e| {
            mperror!(errno(e), "set_timeouts: setsockopt - SO_RCVTIMEO");
            ERR_INTERNAL
        })?;
    }
    if let Some(w) = ssock {
        sockopt::set_socket_timeout(w, Timeout::Send, secs(snd)).map_err(|e| {
            mperror!(errno(e), "set_timeouts: setsockopt - SO_SNDTIMEO");
            ERR_INTERNAL
        })?;
    }
    Ok(())
}

/// Receive timeout of a socket (`None` = blocking forever).
pub fn set_read_timeout(s: impl AsFd, t: Option<Duration>) -> io::Result<()> {
    sockopt::set_socket_timeout(s, Timeout::Recv, t).map_err(io::Error::from)
}

/// `get_rcvbuf`.
pub fn get_rcvbuf(s: impl AsFd) -> Result<usize, Reported> {
    sockopt::socket_recv_buffer_size(s).map_err(|e| {
        mperror!(errno(e), "get_sockbuf_size: getsockopt (receive) [8]");
        Reported
    })
}

/// `get_sendbuf`.
pub fn get_sendbuf(s: impl AsFd) -> Result<usize, Reported> {
    sockopt::socket_send_buffer_size(s).map_err(|e| {
        mperror!(errno(e), "get_sockbuf_size: getsockopt (send) [7]");
        Reported
    })
}

/// `set_rcvbuf`.
pub fn set_rcvbuf(s: impl AsFd, len: usize) -> Result<(), Reported> {
    sockopt::set_socket_recv_buffer_size(s, len).map_err(|e| {
        mperror!(errno(e), "set_sockbuf_size: setsockopt receive [8]");
        Reported
    })
}

/// `set_sendbuf`.
pub fn set_sendbuf(s: impl AsFd, len: usize) -> Result<(), Reported> {
    sockopt::set_socket_send_buffer_size(s, len).map_err(|e| {
        mperror!(errno(e), "set_sockbuf_size: setsockopt send [7]");
        Reported
    })
}

/// `TCP_NODELAY`.
pub fn set_nodelay(s: impl AsFd) -> io::Result<()> {
    sockopt::set_tcp_nodelay(s, true).map_err(io::Error::from)
}

/// Peer address of a connected socket (`get_peerinfo` / `get_src_info`).
pub fn peer_v4(s: impl AsFd) -> io::Result<SocketAddrV4> {
    let any =
        rustix::net::getpeername(s)?.ok_or_else(|| io::Error::from(rustix::io::Errno::NOTCONN))?;
    SocketAddrV4::try_from(any).map_err(|_| io::Error::from(rustix::io::Errno::AFNOSUPPORT))
}

/// Accept a connection (non-blocking, close-on-exec).
pub fn accept(listener: impl AsFd) -> io::Result<Socket> {
    rustix::net::accept_with(listener, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK)
        .map_err(io::Error::from)
}

/// Take the datagrams that are already queued on `fd` without waiting:
/// datagram `i` goes to `data[slots[i].0 ..][.. slots[i].1]` (truncated to the
/// slot size, like `read`), its length to `lens`. Stops at the first empty
/// queue (`EAGAIN`) or error. Returns the number of datagrams taken.
pub fn recv_queued(
    fd: impl AsFd,
    data: &mut [u8],
    slots: &[(usize, usize)],
    lens: &mut Vec<usize>,
) -> usize {
    let fd = fd.as_fd();
    lens.clear();
    for &(off, len) in slots {
        let Some(slot) = data.get_mut(off..off + len) else {
            break;
        };
        match rustix::net::recv(fd, slot, rustix::net::RecvFlags::DONTWAIT) {
            Ok((n, _)) => lens.push(n),
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => break,
        }
    }
    lens.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_binds() {
        let s = setup_listener("127.0.0.1", 0, 16).ok();
        assert!(s.is_some());
        assert_eq!(setup_listener("not-an-ip", 0, 16).err(), Some(ERR_PARAM));
    }

    #[test]
    fn mcast_join_and_receive_on_lo() {
        let m = Membership {
            group: Ipv4Addr::new(239, 10, 99, 1),
            ifaddr: Ipv4Addr::LOCALHOST,
            source: Ipv4Addr::UNSPECIFIED,
        };
        let Ok(r) = setup_mcast_listener(&m, 16999, 65536) else {
            // No multicast on this host (e.g. lo without MULTICAST): nothing to test.
            return;
        };
        let _ = set_read_timeout(&r, Some(Duration::from_secs(1)));
        let Ok(tx) = std::net::UdpSocket::bind("127.0.0.1:0") else {
            return;
        };
        let _ = sockopt::set_ip_multicast_if(&tx, &Ipv4Addr::LOCALHOST);
        let _ = tx.send_to(b"hello", SocketAddrV4::new(m.group, 16999));
        let mut buf = [0u8; 16];
        if let Ok(n) = rustix::io::read(&r, &mut buf) {
            assert_eq!(n, 5);
        }
        assert!(renew_multicast(&r, &m).is_ok());
        close_mcast_listener(r, &m);
    }
}
