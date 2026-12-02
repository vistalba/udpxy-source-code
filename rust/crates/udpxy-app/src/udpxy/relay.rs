// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The relay process (`udp_relay` child part and `relay_traffic`).
//!
//! The original forks the server for every client. Here the server starts a
//! fresh copy of its own executable under the name `udpxy-relay`
//! (ADR-015): the client connection is its standard input, the statistics
//! pipe its standard output and the log its standard error; the parameters
//! are passed as `key=value` arguments. A new process image means a fresh,
//! re-randomised address space per client, no inherited descriptors except
//! these three (everything else is close-on-exec, issue B17) and no
//! capabilities (`PR_SET_NO_NEW_PRIVS` is set in the server).

use super::Config;
use super::ctx::TpsData;
use super::server::{send_error, send_stream_ok};
use crate::stream::{self, FdSource, IO_BLK, IO_ERR};
use crate::sys;
use rustix::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::ffi::OsString;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use udpxy_core::dstream::{self, DStream, Mode, ReadOpt};
use udpxy_core::opt::{RLY_SOCK_TIMEOUT, UdpxyOpt, calc_buf_settings};
use udpxy_core::util::{get_flagval, get_sizeval};
use udpxy_core::{appinfo, log, mperror, tmlog};
use udpxy_net::raw;
use udpxy_net::sock::{self, Membership, Socket};

/// Program name of a relay process.
pub const ARGV0: &str = "udpxy-relay";

/// Parameters of one relay process (its command line).
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub rtp: bool,
    pub group: Ipv4Addr,
    pub port: u16,
    pub src: Ipv4Addr,
    pub ifaddr: Ipv4Addr,
    /// The server logs somewhere (stderr carries the log).
    pub log: bool,
    pub verbose: bool,
    pub tpstat: bool,
    pub rbuf_len: isize,
    pub rbuf_msgs: i32,
    pub dhold_tmout: i64,
    pub nice_incr: i32,
    /// Nice value of the server when the relay was started.
    pub nice_from: i32,
    pub mcast_refresh: u16,
    pub footer: String,
    /// Client id of the (first) client.
    pub client: u32,
    /// Fan-out relay: fd 0 is the control socket and clients arrive over it.
    pub fanout: bool,
}

impl Params {
    pub fn to_args(&self) -> Vec<String> {
        vec![
            format!("mode={}", if self.rtp { "rtp" } else { "udp" }),
            format!("group={}", self.group),
            format!("port={}", self.port),
            format!("src={}", self.src),
            format!("ifaddr={}", self.ifaddr),
            format!("log={}", u8::from(self.log)),
            format!("verbose={}", u8::from(self.verbose)),
            format!("tpstat={}", u8::from(self.tpstat)),
            format!("rbuf_len={}", self.rbuf_len),
            format!("rbuf_msgs={}", self.rbuf_msgs),
            format!("dhold={}", self.dhold_tmout),
            format!("nice={}", self.nice_incr),
            format!("nice_from={}", self.nice_from),
            format!("mrefresh={}", self.mcast_refresh),
            format!("client={}", self.client),
            format!("fanout={}", u8::from(self.fanout)),
            format!("footer={}", self.footer),
        ]
    }

    /// Strict parser: every key exactly once, nothing else.
    pub fn parse(args: &[OsString]) -> Option<Self> {
        let mut kv = std::collections::BTreeMap::new();
        for a in args {
            let a = a.to_str()?;
            let (k, v) = a.split_once('=')?;
            if kv.insert(k.to_owned(), v.to_owned()).is_some() {
                return None;
            }
        }
        let mut take = |k: &str| kv.remove(k);
        let flag = |v: Option<String>| match v.as_deref() {
            Some("0") => Some(false),
            Some("1") => Some(true),
            _ => None,
        };
        let p = Params {
            rtp: match take("mode")?.as_str() {
                "rtp" => true,
                "udp" => false,
                _ => return None,
            },
            group: take("group")?.parse().ok()?,
            port: take("port")?.parse().ok()?,
            src: take("src")?.parse().ok()?,
            ifaddr: take("ifaddr")?.parse().ok()?,
            log: flag(take("log"))?,
            verbose: flag(take("verbose"))?,
            tpstat: flag(take("tpstat"))?,
            rbuf_len: take("rbuf_len")?.parse().ok()?,
            rbuf_msgs: take("rbuf_msgs")?.parse().ok()?,
            dhold_tmout: take("dhold")?.parse().ok()?,
            nice_incr: take("nice")?.parse().ok()?,
            nice_from: take("nice_from")?.parse().ok()?,
            mcast_refresh: take("mrefresh")?.parse().ok()?,
            footer: take("footer")?,
            client: take("client")?.parse().ok()?,
            fanout: flag(take("fanout"))?,
        };
        kv.is_empty().then_some(p)
    }
}

/// Server side of `udp_relay`: start a relay process whose standard input is
/// `stdin` (the client connection, or the control socket of a fan-out relay).
/// Returns its pid.
pub fn spawn(
    cfg: &Config,
    stdin: &OwnedFd,
    pipe_w: Option<&OwnedFd>,
    p: &Params,
) -> std::io::Result<i32> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(&cfg.exe);
    cmd.arg0(ARGV0)
        .args(p.to_args())
        .stdin(Stdio::from(stdin.try_clone()?));
    match pipe_w {
        Some(w) if p.tpstat => cmd.stdout(Stdio::from(w.try_clone()?)),
        _ => cmd.stdout(Stdio::null()),
    };
    match log::child_sink() {
        log::ChildSink::Null => cmd.stderr(Stdio::null()),
        log::ChildSink::Inherit => cmd.stderr(Stdio::inherit()),
        log::ChildSink::File(f) => cmd.stderr(Stdio::from(f)),
    };
    if p.nice_incr != 0 {
        let incr = p.nice_incr;
        // SAFETY: the closure runs between fork and exec in the child and only
        // issues two raw system calls (getpriority/setpriority via rustix):
        // no allocation, no locks, async-signal-safe. It runs before exec so
        // the server's CAP_SYS_NICE (kept for a negative -n) still applies,
        // exactly like `nice()` in the forked child of the original.
        unsafe {
            cmd.pre_exec(move || {
                let _ = sys::nice(incr);
                Ok(())
            });
        }
    }
    let child = cmd.spawn()?;
    // The pid is reaped with waitpid(-1) by the server loop.
    i32::try_from(child.id()).map_err(|_| std::io::Error::from_raw_os_error(sys::EINVAL))
}

/// `udpxy-relay` process: subscribe, relay, clean up. Returns the exit code.
pub fn main(args: &[OsString]) -> i32 {
    let Some(p) = Params::parse(args.get(1..).unwrap_or_default()) else {
        crate::eprint_raw("udpxy-relay: internal command of udpxy, not for direct use\n");
        return 1;
    };
    let mut opt = UdpxyOpt::from_env_with_footer(p.footer.clone());
    opt.is_verbose = p.verbose;
    opt.cl_tpstat = p.tpstat;
    opt.rbuf_len = p.rbuf_len;
    opt.rbuf_msgs = p.rbuf_msgs;
    opt.dhold_tmout = p.dhold_tmout;
    opt.nice_incr = p.nice_incr;
    opt.mcast_refresh = p.mcast_refresh;
    let cfg = Config {
        opt,
        app_info: appinfo::app_info("udpxy"),
        exe: std::path::PathBuf::new(),
    };
    log::set_sink(if p.log {
        log::Sink::Stderr
    } else {
        log::Sink::Null
    });
    log::reset_pidstr(Some("c"));
    log::openlog("udpxy");
    // No signal handling: SIGTERM/SIGQUIT/SIGINT (default action) end the
    // relay at once; the kernel closes both sockets and drops the multicast
    // membership. The blocking read stays a single system call per wakeup.
    // SAFETY: the server set up descriptor 0 as this client's connection or,
    // for a fan-out relay, as the control socket (and 1 as the statistics pipe
    // with -S); nothing else in this process uses the standard input/output
    // streams, so taking ownership is exclusive.
    let fd0 = unsafe { OwnedFd::from_raw_fd(0) };
    // SAFETY: see above.
    let stats = p.tpstat.then(|| unsafe { OwnedFd::from_raw_fd(1) });
    let rc = if p.fanout {
        super::fanout::run(&cfg, &p, fd0, stats)
    } else {
        run_child(&cfg, &p, fd0, stats)
    };
    log::closelog();
    tmlog!(
        "Child process=[{}] exits with rc=[{rc}]\n",
        std::process::id()
    );
    log::set_sink(log::Sink::Null);
    if rc != 0 { 3 } else { 0 }
}

fn run_child(cfg: &Config, p: &Params, client: OwnedFd, stats: Option<OwnedFd>) -> i32 {
    tmlog!(
        "Client process=[{}] started for socket=[{}]\n",
        std::process::id(),
        sys::fdnum(&client)
    );
    let m = Membership {
        group: p.group,
        ifaddr: p.ifaddr,
        source: p.src,
    };
    let mut rc: i32 = 0;
    let mut sent_ok = false;
    if let Some(s) = &stats {
        if sock::set_nblock(s, true).is_err() {
            rc = -1;
        }
    }
    let mut msock: Option<Socket> = None;
    if rc == 0 {
        match open_mcast(cfg, p, &m) {
            Some(s) => msock = Some(s),
            None => rc = 3,
        }
        if let Some(ms) = &msock {
            rc = relay_traffic(
                cfg,
                p,
                ms,
                &client,
                stats.as_ref().map(AsFd::as_fd),
                &m,
                &mut sent_ok,
            );
        }
    }
    if let Some(ms) = msock.take() {
        sock::close_mcast_listener(ms, &m);
    }
    if rc != 0 {
        // modern: a 500 after the 200 head would corrupt the stream
        if udpxy_core::compat::legacy() || !sent_ok {
            send_error(
                cfg,
                &client,
                500,
                "cannot receive the multicast group",
                (500, "Service error"),
                false,
            );
        }
    }
    rc
}

/// Subscribe the channel of `p` (`setup_mcast_listener` with the buffer size
/// rules of the original, but at least [`DEFAULT_RCVBUF`]).
pub(super) fn open_mcast(cfg: &Config, p: &Params, m: &Membership) -> Option<Socket> {
    let (_, rcvbuf_len) =
        calc_buf_settings(cfg.opt.rbuf_msgs, cfg.opt.rbuf_len, "UDPXY_SOCKBUF_LEN");
    // Larger default receive buffer absorbs bursts (fewer drops); an explicit
    // UDPXY_SOCKBUF_LEN is honoured exactly as in C. The kernel caps the value
    // at net.core.rmem_max.
    let rcvbuf_len = if std::env::var_os("UDPXY_SOCKBUF_LEN").is_some() {
        rcvbuf_len
    } else {
        rcvbuf_len.max(DEFAULT_RCVBUF)
    };
    let buflen = if cfg.opt.nosync_sbuf { 0 } else { rcvbuf_len };
    sock::setup_mcast_listener(m, p.port, buflen).ok()
}

/// `pause_detect`: true when the client has been unable to receive for longer
/// than `max_pause_msec`. Uses a monotonic clock and is reset by every
/// successful write (the C code never resets it, issue B25).
fn pause_detect(ntrans: isize, max_pause_msec: i64, pause: &mut Option<Instant>) -> bool {
    if ntrans == IO_BLK {
        match pause {
            Some(start) => {
                let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
                if ms > max_pause_msec {
                    tmlog!(
                        "PAUSE timed out after [{:.0}] seconds\n",
                        max_pause_msec as f64 / 1000.0
                    );
                    return true;
                }
            }
            None => {
                *pause = Some(Instant::now());
                tmlog!("PAUSE started\n");
            }
        }
    } else if pause.take().is_some() {
        tmlog!("PAUSE ended\n");
    }
    false
}

/// `sync_dsockbuf_len`: make the client socket's send buffer at least as large
/// as the multicast socket's receive buffer.
pub(super) fn sync_dsockbuf_len(cfg: &Config, msock: &Socket, dsock: &OwnedFd) -> i32 {
    if cfg.opt.nosync_dbuf {
        return 0;
    }
    let Ok(snd) = sock::get_sendbuf(dsock) else {
        return -1;
    };
    let Ok(rcv) = sock::get_rcvbuf(msock) else {
        return -1;
    };
    if rcv > snd && sock::set_sendbuf(dsock, rcv).is_err() {
        return -1;
    }
    0
}

/// Apply/report the nice increment (set by the server before `exec`).
pub(super) fn report_nice(p: &Params) {
    if p.nice_incr == 0 {
        return;
    }
    let target = sys::nice_target(p.nice_from, p.nice_incr);
    match rustix::process::getpriority_process(None) {
        Ok(cur) if cur == target => tmlog!("Nice value incremented by {}\n", p.nice_incr),
        _ => mperror!(rustix::io::Errno::PERM.raw_os_error(), "set_nice: nice"),
    }
}

/// `relay_traffic`: the hot loop.
fn relay_traffic(
    cfg: &Config,
    p: &Params,
    msock: &Socket,
    dsock: &OwnedFd,
    stats: Option<BorrowedFd<'_>>,
    m: &Membership,
    sent_ok: &mut bool,
) -> i32 {
    let o = &cfg.opt;
    let allow_pauses = get_flagval("UDPXY_ALLOW_PAUSES", 0) != 0;
    let max_pause_msec = get_sizeval("UDPXY_PAUSE_MSEC", 1000);
    let rcv_tmout = u16::try_from(o.rcv_tmout).unwrap_or(u16::MAX);
    let snd_tmout = u16::try_from(RLY_SOCK_TIMEOUT).unwrap_or(5);

    let (nmsgs, _) = calc_buf_settings(o.rbuf_msgs, o.rbuf_len, "UDPXY_SOCKBUF_LEN");
    tmlog!("Data buffer will hold up to [{nmsgs}] messages\n");
    let mode = if p.rtp { Mode::Rtp } else { Mode::Udp };
    let mut ds = DStream::new(mode, usize::try_from(nmsgs).unwrap_or(1));
    report_nice(p);

    let mut rc = sock::set_timeouts(Some(msock), Some(dsock), rcv_tmout, snd_tmout)
        .err()
        .unwrap_or(0);
    if rc == 0 {
        rc = sync_dsockbuf_len(cfg, msock, dsock);
    }
    if rc == 0 {
        rc = send_stream_ok(cfg, dsock);
        *sent_ok = rc == 0;
    }
    if rc == 0 && sock::set_nblock(dsock, allow_pauses).is_err() {
        rc = -1;
    }
    let data_len = usize::try_from(o.rbuf_len).unwrap_or(0);
    // The C buffer is `data[..data_len]`; the extra space holds datagrams that
    // are already queued when the default -R 1 batch is read (see drain()).
    let batching = o.rbuf_msgs == 1;
    // modern: room for a complete datagram of any size (issue B15)
    let modern = udpxy_core::compat::modern();
    let data_len = if modern {
        data_len.max(dstream::MAX_DATAGRAM)
    } else {
        data_len
    };
    let extra = match (batching, modern) {
        (false, _) => 0,
        (true, false) => BATCH_EXTRA,
        (true, true) => BATCH_EXTRA_MODERN,
    };
    let mut data = vec![0u8; data_len + extra];
    let mut tps = o.cl_tpstat.then(|| TpsData::new(p.client));

    tmlog!(
        "Relaying traffic from socket[{}] to socket[{}], buffer size=[{data_len}], Rmsgs=[{}], pauses=[{}]\n",
        sys::fdnum(msock),
        sys::fdnum(dsock),
        o.rbuf_msgs,
        i32::from(allow_pauses)
    );

    let ropt = ReadOpt {
        max_frgs: o.rbuf_msgs,
        buf_tmout: o.dhold_tmout,
    };
    let timeout = (rcv_tmout > 0).then(|| Duration::from_secs(u64::from(rcv_tmout)));
    let mut src = FdSource::new(msock.as_fd(), timeout);
    let mut drainer = Drainer::default();
    let mut pause: Option<Instant> = None;
    let mut rfr_tm = Instant::now();
    let refresh = Duration::from_secs(u64::from(o.mcast_refresh));
    let mut nsent: isize = 0;

    while rc == 0 && !sys::must_quit() {
        if o.mcast_refresh > 0 && rfr_tm.elapsed() >= refresh {
            let _ = sock::renew_multicast(msock, m);
            rfr_tm = Instant::now();
        }
        let Some(nrcv) = dstream::read_data(&mut ds, &mut src, &mut data[..data_len], &ropt) else {
            break;
        };
        let mut end = false;
        let mut datagrams = 1u32;
        if nrcv > 0 {
            if batching {
                let r = drainer.drain(&mut ds, msock.as_fd(), &mut data, nrcv, data_len);
                end = r.end;
                datagrams += r.extra;
                nsent = stream::write_segments(dsock, &data, drainer.segments(&ds), !allow_pauses);
            } else {
                nsent = stream::write_data(&ds, &data, nrcv, dsock, o.is_verbose);
            }
            if nsent == IO_ERR {
                break;
            }
            if nsent < 0 && !allow_pauses {
                break;
            }
            if allow_pauses && pause_detect(nsent, max_pause_msec, &mut pause) {
                break;
            }
        }
        if ds.is_scattered() {
            ds.reset_registry();
        }
        if let (Some(t), Some(w)) = (tps.as_mut(), stats) {
            t.update(w, nsent, datagrams);
        }
        if end || ds.take_ended() {
            // The original would have ended the relay at that datagram (or
            // the receive timed out after buffered data was delivered).
            break;
        }
    }
    tmlog!(
        "Exited relay loop: received=[-], sent=[{nsent}], quit=[{}]\n",
        i32::from(sys::must_quit())
    );
    rc
}

/// Default minimum receive buffer of the multicast socket (C: 64 KiB).
const DEFAULT_RCVBUF: usize = 1024 * 1024;

/// Extra buffer space for opportunistic batching.
pub(super) const BATCH_EXTRA: usize = 64 * 1024;
/// Modern mode: 16 slots of the maximum datagram size (virtual memory; only
/// the bytes actually received become resident).
pub(super) const BATCH_EXTRA_MODERN: usize = 16 * dstream::MAX_DATAGRAM;

/// Max datagrams taken per drain.
const BATCH_MAX: usize = 64;

/// Result of [`Drainer::drain`].
pub(super) struct Drained {
    pub extra: u32,
    /// The original would have ended the relay at a drained datagram (empty
    /// datagram or invalid RTP in scattered mode).
    pub end: bool,
}

/// Opportunistic batching for the default `-R 1`: after the blocking read of
/// one datagram, the datagrams that are *already queued* are taken with one
/// `recvmmsg(MSG_DONTWAIT)` and written together. No datagram waits longer
/// than before; each one is truncated to exactly the length the C code reads
/// for a new batch, so the byte stream sent to the client is identical.
#[derive(Default)]
pub(super) struct Drainer {
    segs: Vec<(usize, usize)>,
    slots: Vec<(usize, usize)>,
    batch: raw::Batch,
}

impl Drainer {
    pub(super) fn drain(
        &mut self,
        ds: &mut DStream,
        fd: BorrowedFd<'_>,
        data: &mut [u8],
        first: usize,
        rbuf_len: usize,
    ) -> Drained {
        self.segs.clear();
        if !ds.is_scattered() {
            self.segs.push((0, first));
        }
        let limit = ds.next_limit(rbuf_len);
        let mut out = Drained {
            extra: 0,
            end: false,
        };
        if limit == 0 {
            return out;
        }
        let k = (data.len().saturating_sub(first) / limit).min(BATCH_MAX);
        if k == 0 {
            return out;
        }
        self.slots.clear();
        self.slots
            .extend((0..k).map(|i| (first + i * limit, limit)));
        let got = raw::recv_batch(fd, data, &self.slots, &mut self.batch).unwrap_or(0);
        for i in 0..got {
            let (off, _) = self.slots[i];
            let len = self.batch.lens[i];
            if len == 0 {
                if ds.skips_bad_datagrams() {
                    continue;
                }
                out.end = true;
                break;
            }
            ds.on_packet(data, off, len);
            if ds.take_drop() {
                if ds.skips_bad_datagrams() {
                    continue;
                }
                out.end = true;
                break;
            }
            if !ds.is_scattered() {
                self.segs.push((off, len));
            }
            out.extra += 1;
        }
        out
    }

    /// Output ranges of the batch.
    pub(super) fn segments<'a>(&'a self, ds: &'a DStream) -> &'a [(usize, usize)] {
        if ds.is_scattered() {
            ds.segments()
        } else {
            &self.segs
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rustix::net::{AddressFamily, SocketFlags, SocketType, sockopt};
    use udpxy_core::dstream::{Mode, ReadOpt, read_data};

    /// Unix datagram socket pair; the receiving end is non-blocking so the
    /// reference reader stops when the queue is empty.
    fn pair(dgrams: &[Vec<u8>]) -> (OwnedFd, OwnedFd) {
        let (r, w) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .expect("socketpair");
        let big = 4 * 1024 * 1024;
        for fd in [&r, &w] {
            let _ = sockopt::set_socket_send_buffer_size(fd, big);
            let _ = sockopt::set_socket_recv_buffer_size(fd, big);
        }
        for d in dgrams {
            let _ = rustix::io::write(&w, d);
        }
        // the reference reader stops at the empty queue (EAGAIN = timeout)
        let _ = sock::set_nblock(&r, true);
        (r, w)
    }

    fn collect(out: &mut Vec<u8>, data: &[u8], segs: &[(usize, usize)]) {
        for &(o, l) in segs {
            out.extend_from_slice(&data[o..o + l]);
        }
    }

    /// Short timeout: the queue is complete before reading starts.
    const T: Option<Duration> = Some(Duration::from_millis(1));

    /// The original: one datagram per batch (-R 1).
    fn reference(mode: Mode, rbuf: usize, dgrams: &[Vec<u8>]) -> Vec<u8> {
        let (r, _w) = pair(dgrams);
        let mut src = FdSource::new(r.as_fd(), T);
        let mut ds = DStream::new(mode, 1);
        let mut data = vec![0u8; rbuf];
        let opt = ReadOpt {
            max_frgs: 1,
            buf_tmout: 1,
        };
        let mut out = Vec::new();
        while let Some(n) = read_data(&mut ds, &mut src, &mut data, &opt) {
            if ds.is_scattered() {
                collect(&mut out, &data, ds.segments());
            } else {
                out.extend_from_slice(&data[..n]);
            }
            ds.reset_registry();
        }
        out
    }

    fn batched(mode: Mode, rbuf: usize, dgrams: &[Vec<u8>]) -> Vec<u8> {
        let (r, _w) = pair(dgrams);
        let mut src = FdSource::new(r.as_fd(), T);
        let mut ds = DStream::new(mode, 1);
        let mut data = vec![0u8; rbuf + BATCH_EXTRA];
        let opt = ReadOpt {
            max_frgs: 1,
            buf_tmout: 1,
        };
        let mut drainer = Drainer::default();
        let mut out = Vec::new();
        while let Some(n) = read_data(&mut ds, &mut src, &mut data[..rbuf], &opt) {
            let d = drainer.drain(&mut ds, r.as_fd(), &mut data, n, rbuf);
            collect(&mut out, &data, drainer.segments(&ds));
            ds.reset_registry();
            if d.end {
                break;
            }
        }
        out
    }

    fn datagram() -> impl Strategy<Value = Vec<u8>> {
        (0u8..4, 13usize..3000, any::<u8>()).prop_map(|(kind, len, seed)| {
            let mut v: Vec<u8> = (0..len).map(|i| seed.wrapping_add(i as u8)).collect();
            match kind {
                0 => v[0] = 0x47,
                1 | 2 => {
                    v[0] = 0x80;
                    v[1] = 33;
                    v[12] = 0x47;
                }
                _ => {}
            }
            v
        })
    }

    #[test]
    fn params_roundtrip() {
        let p = Params {
            rtp: true,
            group: Ipv4Addr::new(239, 1, 2, 3),
            port: 1234,
            src: Ipv4Addr::UNSPECIFIED,
            ifaddr: Ipv4Addr::new(10, 0, 0, 1),
            log: true,
            verbose: false,
            tpstat: true,
            rbuf_len: 2048,
            rbuf_msgs: -1,
            dhold_tmout: 1,
            nice_incr: -3,
            nice_from: 0,
            mcast_refresh: 60,
            client: 9,
            fanout: true,
            footer: "X-A: 1\r\nX-B: a=b".to_owned(),
        };
        let args: Vec<OsString> = p.to_args().into_iter().map(OsString::from).collect();
        assert_eq!(Params::parse(&args), Some(p));
        let mut bad = args.clone();
        bad.push(OsString::from("evil=1"));
        assert_eq!(Params::parse(&bad), None);
        assert_eq!(Params::parse(&args[1..]), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        #[test]
        fn batching_keeps_the_byte_stream(
            dgrams in prop::collection::vec(datagram(), 1..80),
            rtp_mode in any::<bool>(),
            rbuf in prop::sample::select(vec![2048usize, 4096, 65536]),
        ) {
            let mode = if rtp_mode { Mode::Rtp } else { Mode::Udp };
            prop_assert_eq!(batched(mode, rbuf, &dgrams), reference(mode, rbuf, &dgrams));
        }
    }
}
