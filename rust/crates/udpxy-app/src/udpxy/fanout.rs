// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Fan-out relay (ADR-016): one process per multicast channel serves every
//! client watching that channel.
//!
//! The server starts the relay with the server end of a `SOCK_SEQPACKET`
//! control socket as its standard input and hands each client connection
//! over it (`SCM_RIGHTS`, 4-byte client id). The relay reports every client
//! that leaves (4-byte id); when the last one has left, the server closes the
//! control socket and the relay ends. The server alone decides about the
//! relay's life, so a client is never handed to a relay that is exiting.
//!
//! The multicast socket is read once; every batch is written to all clients.
//! Client sockets are non-blocking with an own output buffer each: a slow
//! client is buffered (up to [`MAX_PENDING`]) and disconnected when it falls
//! too far behind or stalls longer than the send timeout of the original
//! (5 s) — it never slows down the other clients.

use super::Config;
use super::ctx::TpsData;
use super::relay::{self, BATCH_EXTRA_MODERN, Drainer, Params};
use super::server::{send_error, send_stream_ok};
use crate::sys::{self, EINTR};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
};
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::time::{Duration, Instant};
use udpxy_core::dstream::{self, DStream, Mode, PacketSource, ReadOpt, ReadOutcome};
use udpxy_core::opt::{RLY_SOCK_TIMEOUT, calc_buf_settings};
use udpxy_core::util::{get_flagval, get_sizeval};
use udpxy_core::{log, mperror, tmlog};
use udpxy_net::sock::{self, Membership, Socket};

/// Bytes a client may fall behind before it is disconnected (on top of the
/// kernel's socket send buffer): about 3 s of a 20 Mbit/s HD channel.
pub const MAX_PENDING: usize = 8 * 1024 * 1024;

/// Fan-out is the default in modern mode; `UDPXY_FANOUT=0` (or legacy mode)
/// starts one relay per client like the original.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    udpxy_core::compat::modern() && *ON.get_or_init(|| get_flagval("UDPXY_FANOUT", 1) != 0)
}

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

// ---- relay -----------------------------------------------------------------

/// One client of the relay.
struct Out {
    id: u32,
    fd: OwnedFd,
    /// Bytes not yet accepted by the socket: `pending[off..]`.
    pending: Vec<u8>,
    off: usize,
    /// Since when the client has not taken all data.
    stalled: Option<Instant>,
    tps: Option<TpsData>,
    dead: bool,
}

impl Out {
    fn backlog(&self) -> usize {
        self.pending.len() - self.off
    }

    /// Write as much of the backlog as the socket takes.
    fn flush(&mut self) {
        while self.backlog() > 0 {
            match rustix::io::write(&self.fd, &self.pending[self.off..]) {
                Ok(0) => break,
                Ok(n) => {
                    self.off += n;
                    self.stalled = Some(Instant::now());
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
        if self.backlog() == 0 {
            self.pending.clear();
            self.off = 0;
            self.stalled = None;
        } else if self.off > self.pending.len() / 2 {
            self.pending.drain(..self.off);
            self.off = 0;
        }
    }
}

/// Append `segs` of `data` to `out`, skipping the first `skip` bytes.
fn append_tail(out: &mut Vec<u8>, data: &[u8], segs: &[(usize, usize)], mut skip: usize) {
    for &(o, l) in segs {
        let Some(seg) = data.get(o..o + l) else {
            continue;
        };
        if skip >= seg.len() {
            skip -= seg.len();
            continue;
        }
        out.extend_from_slice(&seg[skip..]);
        skip = 0;
    }
}

/// The relay state: multicast source, control socket and clients.
struct Fan<'a> {
    cfg: &'a Config,
    msock: &'a Socket,
    ctl: BorrowedFd<'a>,
    stats: Option<BorrowedFd<'a>>,
    clients: Vec<Out>,
    /// Receive timeout: the relay ends when the channel sends nothing.
    timeout: Option<Duration>,
    /// Longest stall before a client is disconnected.
    stall_limit: Duration,
    /// Drop new data for a stalled client instead of buffering it
    /// (`UDPXY_ALLOW_PAUSES`).
    allow_pauses: bool,
    /// The server closed the control socket: end.
    quit: bool,
}

impl Fan<'_> {
    fn join(&mut self, id: u32, fd: OwnedFd) {
        tmlog!("Client id=[{id}] joins relay=[{}]\n", std::process::id());
        let _ = relay::sync_dsockbuf_len(self.cfg, self.msock, &fd);
        if send_stream_ok(self.cfg, &fd) != 0 || sock::set_nblock(&fd, true).is_err() {
            send_gone(self.ctl, id);
            return;
        }
        self.clients.push(Out {
            id,
            fd,
            pending: Vec::new(),
            off: 0,
            stalled: None,
            tps: self.cfg.opt.cl_tpstat.then(|| TpsData::new(id)),
            dead: false,
        });
    }

    /// Take every client the server has handed over.
    fn take_clients(&mut self) {
        loop {
            match recv_client(self.ctl) {
                Ok(Some((id, fd))) => self.join(id, fd),
                Ok(None) => {
                    self.quit = true;
                    return;
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => return,
                Err(e) => {
                    mperror!(e.raw_os_error(), "fan-out: control socket");
                    self.quit = true;
                    return;
                }
            }
        }
    }

    /// Disconnect stalled clients and report the departed ones.
    fn reap(&mut self) {
        let limit = self.stall_limit;
        for c in &mut self.clients {
            if c.backlog() > MAX_PENDING {
                tmlog!(
                    "Client id=[{}] too slow ([{}] bytes behind), disconnected\n",
                    c.id,
                    c.backlog()
                );
                c.dead = true;
            } else if c.stalled.is_some_and(|t| t.elapsed() > limit) {
                tmlog!(
                    "Client id=[{}] stalled for [{}] ms, disconnected\n",
                    c.id,
                    limit.as_millis()
                );
                c.dead = true;
            }
        }
        let ctl = self.ctl;
        self.clients.retain(|c| {
            if c.dead {
                tmlog!("Client id=[{}] left relay=[{}]\n", c.id, std::process::id());
                send_gone(ctl, c.id);
            }
            !c.dead
        });
    }

    /// Write one batch (`segs` of `data`) to every client.
    fn broadcast(&mut self, data: &[u8], segs: &[(usize, usize)], datagrams: u32) {
        let iov: Vec<IoSlice<'_>> = segs
            .iter()
            .filter_map(|&(o, l)| data.get(o..o + l))
            .filter(|s| !s.is_empty())
            .map(IoSlice::new)
            .collect();
        let total: usize = iov.iter().map(|s| s.len()).sum();
        for c in &mut self.clients {
            let mut sent = 0usize;
            if c.backlog() == 0 {
                loop {
                    match rustix::io::writev(&c.fd, &iov) {
                        Ok(n) => sent = n,
                        Err(Errno::INTR) => continue,
                        Err(Errno::AGAIN) => {}
                        Err(_) => c.dead = true,
                    }
                    break;
                }
                if !c.dead && sent < total {
                    if self.allow_pauses && sent == 0 {
                        // paused client: this batch is dropped (like the original)
                    } else {
                        append_tail(&mut c.pending, data, segs, sent);
                    }
                    c.stalled.get_or_insert_with(Instant::now);
                }
            } else if !self.allow_pauses {
                append_tail(&mut c.pending, data, segs, 0);
                c.flush();
            } else {
                c.flush();
            }
            if let (Some(t), Some(w)) = (c.tps.as_mut(), self.stats) {
                t.update(w, isize::try_from(sent).unwrap_or(0), datagrams);
            }
        }
    }
}

impl PacketSource for Fan<'_> {
    fn read(&mut self, buf: &mut [u8]) -> ReadOutcome {
        let deadline = self.timeout.map(|t| Instant::now() + t);
        loop {
            if self.quit {
                return ReadOutcome::Error(EINTR);
            }
            let mut wait = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if self.clients.iter().any(|c| c.stalled.is_some()) {
                // wake up regularly to enforce the stall limit
                let tick = Duration::from_millis(500);
                wait = Some(wait.map_or(tick, |w| w.min(tick)));
            }
            let (m_ready, c_ready, out_ready) = {
                let mut pfds = Vec::with_capacity(2 + self.clients.len());
                pfds.push(PollFd::from_borrowed_fd(self.msock.as_fd(), PollFlags::IN));
                pfds.push(PollFd::from_borrowed_fd(self.ctl, PollFlags::IN));
                let waiting: Vec<usize> = (0..self.clients.len())
                    .filter(|&i| self.clients[i].backlog() > 0)
                    .collect();
                for &i in &waiting {
                    pfds.push(PollFd::from_borrowed_fd(
                        self.clients[i].fd.as_fd(),
                        PollFlags::OUT,
                    ));
                }
                let ts = wait.map(|d| Timespec {
                    tv_sec: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                    tv_nsec: i64::from(d.subsec_nanos()),
                });
                match rustix::event::poll(&mut pfds, ts.as_ref()) {
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(e) => return ReadOutcome::Error(e.raw_os_error()),
                }
                let ready: Vec<usize> = waiting
                    .iter()
                    .zip(&pfds[2..])
                    .filter(|(_, p)| !p.revents().is_empty())
                    .map(|(&i, _)| i)
                    .collect();
                (
                    !pfds[0].revents().is_empty(),
                    !pfds[1].revents().is_empty(),
                    ready,
                )
            };
            if c_ready {
                self.take_clients();
            }
            for i in out_ready {
                if let Some(c) = self.clients.get_mut(i) {
                    c.flush();
                }
            }
            self.reap();
            if self.quit {
                return ReadOutcome::Error(EINTR);
            }
            if m_ready {
                match rustix::io::read(self.msock, &mut *buf) {
                    Ok(0) => return ReadOutcome::Eof,
                    Ok(n) => return ReadOutcome::Data(n),
                    Err(Errno::INTR | Errno::AGAIN) => {}
                    Err(e) => return ReadOutcome::Error(e.raw_os_error()),
                }
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return ReadOutcome::TimedOut;
            }
        }
    }

    fn fd(&self) -> i32 {
        sys::fdnum(self.msock)
    }
}

/// `udpxy-relay fanout=1`: serve all clients of one channel. Returns the
/// relay's result code (0 = normal end).
pub fn run(cfg: &Config, p: &Params, ctl: OwnedFd, stats: Option<OwnedFd>) -> i32 {
    let o = &cfg.opt;
    tmlog!(
        "Fan-out relay=[{}] started for [{}:{}]\n",
        std::process::id(),
        p.group,
        p.port
    );
    // The first client is sent right after the start: wait for it.
    let first = loop {
        match recv_client(&ctl) {
            Ok(Some(c)) => break c,
            Ok(None) => return 0,
            Err(Errno::INTR) => continue,
            Err(e) => {
                mperror!(e.raw_os_error(), "fan-out: control socket");
                return 3;
            }
        }
    };
    if let Some(s) = &stats {
        let _ = sock::set_nblock(s, true);
    }
    let _ = sock::set_nblock(&ctl, true);
    relay::report_nice(p);
    let m = Membership {
        group: p.group,
        ifaddr: p.ifaddr,
        source: p.src,
    };
    let Some(msock) = relay::open_mcast(cfg, p, &m) else {
        // every client handed over so far gets the error
        let mut failed = vec![first];
        while let Ok(Some(c)) = recv_client(&ctl) {
            failed.push(c);
        }
        for (_, fd) in &failed {
            send_error(
                cfg,
                fd,
                500,
                "cannot receive the multicast group",
                (500, "Service error"),
                false,
            );
        }
        return 3;
    };
    let allow_pauses = get_flagval("UDPXY_ALLOW_PAUSES", 0) != 0;
    let stall_limit = if allow_pauses {
        Duration::from_millis(u64::try_from(get_sizeval("UDPXY_PAUSE_MSEC", 1000)).unwrap_or(1000))
    } else {
        Duration::from_secs(u64::try_from(RLY_SOCK_TIMEOUT).unwrap_or(5))
    };
    let timeout = u64::try_from(o.rcv_tmout)
        .ok()
        .filter(|&t| t > 0)
        .map(Duration::from_secs);
    let mut fan = Fan {
        cfg,
        msock: &msock,
        ctl: ctl.as_fd(),
        stats: stats.as_ref().map(AsFd::as_fd),
        clients: Vec::new(),
        timeout,
        stall_limit,
        allow_pauses,
        quit: false,
    };
    fan.join(first.0, first.1);
    fan.reap();

    let (nmsgs, _) = calc_buf_settings(o.rbuf_msgs, o.rbuf_len, "UDPXY_SOCKBUF_LEN");
    let mode = if p.rtp { Mode::Rtp } else { Mode::Udp };
    let mut ds = DStream::new(mode, usize::try_from(nmsgs).unwrap_or(1));
    let data_len = usize::try_from(o.rbuf_len)
        .unwrap_or(0)
        .max(dstream::MAX_DATAGRAM);
    let batching = o.rbuf_msgs == 1;
    let mut data = vec![0u8; data_len + if batching { BATCH_EXTRA_MODERN } else { 0 }];
    let ropt = ReadOpt {
        max_frgs: o.rbuf_msgs,
        buf_tmout: o.dhold_tmout,
    };
    let mut drainer = Drainer::default();
    let mut rfr_tm = Instant::now();
    let refresh = Duration::from_secs(u64::from(o.mcast_refresh));
    tmlog!(
        "Relaying traffic from socket[{}] to all clients of the channel, buffer size=[{data_len}], Rmsgs=[{}]\n",
        sys::fdnum(&msock),
        o.rbuf_msgs
    );

    while !fan.quit {
        if o.mcast_refresh > 0 && rfr_tm.elapsed() >= refresh {
            let _ = sock::renew_multicast(&msock, &m);
            rfr_tm = Instant::now();
        }
        let Some(nrcv) = dstream::read_data(&mut ds, &mut fan, &mut data[..data_len], &ropt) else {
            break;
        };
        let mut end = false;
        if nrcv > 0 {
            let mut datagrams = 1u32;
            let single = [(0usize, nrcv)];
            let segs: &[(usize, usize)] = if batching {
                let r = drainer.drain(&mut ds, msock.as_fd(), &mut data, nrcv, data_len);
                end = r.end;
                datagrams += r.extra;
                drainer.segments(&ds)
            } else if ds.is_scattered() {
                ds.segments()
            } else {
                &single
            };
            fan.broadcast(&data, segs, datagrams);
            fan.reap();
        }
        if ds.is_scattered() {
            ds.reset_registry();
        }
        if end || ds.take_ended() {
            break;
        }
    }
    tmlog!(
        "Fan-out relay=[{}] ends, [{}] client(s) connected\n",
        std::process::id(),
        fan.clients.len()
    );
    drop(fan);
    sock::close_mcast_listener(msock, &m);
    log::set_sink(log::Sink::Null);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_skips_written_bytes() {
        let data = b"abcdefghij";
        let mut out = Vec::new();
        append_tail(&mut out, data, &[(0, 3), (5, 5)], 4);
        assert_eq!(out, b"ghij");
        out.clear();
        append_tail(&mut out, data, &[(0, 3), (5, 5)], 0);
        assert_eq!(out, b"abcfghij");
    }

    #[test]
    fn hand_over_and_report() {
        let (srv, rel) = control_pair().expect("pair");
        let (a, _b) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .expect("client pair");
        send_client(&srv, 42, a.as_fd()).expect("send");
        let (id, fd) = recv_client(&rel).expect("recv").expect("some");
        assert_eq!(id, 42);
        assert!(rustix::io::write(&fd, b"x").is_ok());
        send_gone(&rel, 42);
        assert_eq!(recv_gone(&srv), Ok(Some(42)));
        assert_eq!(recv_gone(&srv), Err(Errno::AGAIN));
        drop(rel);
        assert_eq!(recv_gone(&srv), Ok(None));
        drop(srv);
    }

    #[test]
    fn slow_client_is_buffered_then_flushed() {
        let (a, b) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .expect("pair");
        let mut c = Out {
            id: 1,
            fd: a,
            pending: vec![7u8; 1000],
            off: 0,
            stalled: Some(Instant::now()),
            tps: None,
            dead: false,
        };
        c.flush();
        assert_eq!(c.backlog(), 0);
        assert!(c.stalled.is_none());
        let mut got = [0u8; 2000];
        assert_eq!(rustix::io::read(&b, &mut got), Ok(1000));
    }
}
