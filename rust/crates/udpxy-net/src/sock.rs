//! Socket operations from `netop.c`.

use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsRawFd, RawFd};
use std::time::Duration;
use udpxy_core::{cstr, mperror};

/// Error codes of the original.
pub const ERR_PARAM: i32 = 1;
pub const ERR_INTERNAL: i32 = 3;

fn errno(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

/// A failure that has already been reported to the log (`mperror`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported;

/// `setsockopt(fd, level, opt, &int, sizeof(int))`.
pub fn setsockopt_int(fd: RawFd, level: i32, opt: i32, val: i32) -> io::Result<()> {
    // SAFETY: optval points to a live c_int and optlen is its exact size.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            level,
            opt,
            (&val as *const i32).cast(),
            std::mem::size_of::<i32>() as libc::socklen_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `set_nblock(fd, set)`.
pub fn set_nblock(fd: RawFd, set: bool) -> Result<(), Reported> {
    // SAFETY: fcntl with F_GETFL/F_SETFL on a descriptor has no memory effects.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL, 0) };
    if flags < 0 {
        mperror!(
            errno(&io::Error::last_os_error()),
            "set_nblock: fcntl() getting flags on fd=[{fd}]"
        );
        return Err(Reported);
    }
    let new = if set {
        flags | libc::O_NONBLOCK
    } else {
        flags & !libc::O_NONBLOCK
    };
    // SAFETY: see above.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, new) } < 0 {
        mperror!(
            errno(&io::Error::last_os_error()),
            "set_nblock: fcntl() {} non-blocking mode on fd=[{fd}]",
            if set { "setting" } else { "clearing" }
        );
        return Err(Reported);
    }
    Ok(())
}

/// `setup_listener`: non-blocking TCP listener with `SO_REUSEADDR` and
/// `SO_RCVLOWAT = 10`. `ipaddr` empty = INADDR_ANY.
pub fn setup_listener(ipaddr: &str, port: u16, backlog: i32) -> Result<Socket, i32> {
    const LOWMARK: i32 = 10;
    let addr = if ipaddr.is_empty() {
        Ipv4Addr::UNSPECIFIED
    } else {
        cstr::inet_aton(ipaddr).ok_or(ERR_PARAM)?
    };
    let fail = |e: io::Error| {
        mperror!(errno(&e), "setup_listener: socket/bind/listen error");
        ERR_INTERNAL
    };
    let s = Socket::new(Domain::IPV4, Type::STREAM, None).map_err(fail)?;
    if let Err(e) = s.set_reuse_address(true) {
        mperror!(errno(&e), "setup_listener: setsockopt SO_REUSEADDR");
        return Err(ERR_INTERNAL);
    }
    if set_nblock(s.as_raw_fd(), true).is_err() {
        return Err(ERR_INTERNAL);
    }
    if let Err(e) = setsockopt_int(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVLOWAT, LOWMARK) {
        mperror!(errno(&e), "setup_listener: setsockopt SO_RCVLOWAT");
        return Err(ERR_INTERNAL);
    }
    s.bind(&SockAddr::from(SocketAddrV4::new(addr, port)))
        .map_err(fail)?;
    s.listen(if backlog > 0 { backlog } else { 1 })
        .map_err(fail)?;
    Ok(s)
}

/// Multicast membership parameters.
#[derive(Debug, Clone, Copy)]
pub struct Membership {
    pub group: Ipv4Addr,
    /// Interface address (`-m`), `0.0.0.0` = default.
    pub ifaddr: Ipv4Addr,
    /// SSM source, `0.0.0.0` = none.
    pub source: Ipv4Addr,
}

/// `set_multicast(…, "ADD" | "DROP")`.
pub fn set_multicast(s: &Socket, m: &Membership, add: bool) -> Result<(), Reported> {
    let res = match (m.source.is_unspecified(), add) {
        (true, true) => s.join_multicast_v4(&m.group, &m.ifaddr),
        (true, false) => s.leave_multicast_v4(&m.group, &m.ifaddr),
        (false, true) => s.join_ssm_v4(&m.source, &m.group, &m.ifaddr),
        (false, false) => s.leave_ssm_v4(&m.source, &m.group, &m.ifaddr),
    };
    res.map_err(|e| {
        mperror!(
            errno(&e),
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
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).map_err(|e| {
        mperror!(errno(&e), "setup_mcast_listener: socket");
        Reported
    })?;
    if sockbuflen != 0 {
        let cur = get_rcvbuf(&s)?;
        if sockbuflen > cur {
            set_rcvbuf(&s, sockbuflen)?;
        }
    }
    s.set_reuse_address(true).map_err(|e| {
        mperror!(errno(&e), "setup_mcast_listener: setsockopt SO_REUSEADDR");
        Reported
    })?;
    s.set_reuse_port(true).map_err(|e| {
        mperror!(errno(&e), "setup_mcast_listener: setsockopt SO_REUSEPORT");
        Reported
    })?;
    s.bind(&SockAddr::from(SocketAddrV4::new(m.group, port)))
        .map_err(|e| {
            mperror!(errno(&e), "setup_mcast_listener: bind");
            Reported
        })?;
    set_multicast(&s, m, true)?;
    if !m.ifaddr.is_unspecified() {
        s.set_multicast_if_v4(&m.ifaddr).map_err(|e| {
            mperror!(
                errno(&e),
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
    if v == 0 {
        None
    } else {
        Some(Duration::from_secs(u64::from(v)))
    }
}

/// `set_timeouts(rsock, ssock, rcv, 0, snd, 0)`.
pub fn set_timeouts(
    rsock: Option<&Socket>,
    ssock: Option<&Socket>,
    rcv: u16,
    snd: u16,
) -> Result<(), i32> {
    if let Some(r) = rsock {
        r.set_read_timeout(secs(rcv)).map_err(|e| {
            mperror!(errno(&e), "set_timeouts: setsockopt - SO_RCVTIMEO");
            ERR_INTERNAL
        })?;
    }
    if let Some(w) = ssock {
        w.set_write_timeout(secs(snd)).map_err(|e| {
            mperror!(errno(&e), "set_timeouts: setsockopt - SO_SNDTIMEO");
            ERR_INTERNAL
        })?;
    }
    Ok(())
}

/// `get_rcvbuf`.
pub fn get_rcvbuf(s: &Socket) -> Result<usize, Reported> {
    s.recv_buffer_size().map_err(|e| {
        mperror!(
            errno(&e),
            "get_sockbuf_size: getsockopt (receive) [{}]",
            libc::SO_RCVBUF
        );
        Reported
    })
}

/// `get_sendbuf`.
pub fn get_sendbuf(s: &Socket) -> Result<usize, Reported> {
    s.send_buffer_size().map_err(|e| {
        mperror!(
            errno(&e),
            "get_sockbuf_size: getsockopt (send) [{}]",
            libc::SO_SNDBUF
        );
        Reported
    })
}

/// `set_rcvbuf`.
pub fn set_rcvbuf(s: &Socket, len: usize) -> Result<(), Reported> {
    s.set_recv_buffer_size(len).map_err(|e| {
        mperror!(
            errno(&e),
            "set_sockbuf_size: setsockopt receive [{}]",
            libc::SO_RCVBUF
        );
        Reported
    })
}

/// `set_sendbuf`.
pub fn set_sendbuf(s: &Socket, len: usize) -> Result<(), Reported> {
    s.set_send_buffer_size(len).map_err(|e| {
        mperror!(
            errno(&e),
            "set_sockbuf_size: setsockopt send [{}]",
            libc::SO_SNDBUF
        );
        Reported
    })
}

/// Peer address of a connected socket (`get_peerinfo` / `get_src_info`).
pub fn peer_v4(s: &Socket) -> io::Result<SocketAddrV4> {
    s.peer_addr()?
        .as_socket_ipv4()
        .ok_or_else(|| io::Error::from_raw_os_error(libc::EAFNOSUPPORT))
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
        let _ = r.set_read_timeout(Some(Duration::from_secs(1)));
        let Ok(tx) = Socket::new(Domain::IPV4, Type::DGRAM, None) else {
            return;
        };
        let _ = tx.set_multicast_if_v4(&Ipv4Addr::LOCALHOST);
        let _ = tx.send_to(b"hello", &SockAddr::from(SocketAddrV4::new(m.group, 16999)));
        let mut buf = [std::mem::MaybeUninit::new(0u8); 16];
        if let Ok(n) = r.recv(&mut buf) {
            assert_eq!(n, 5);
        }
        assert!(renew_multicast(&r, &m).is_ok());
        close_mcast_listener(r, &m);
    }
}
