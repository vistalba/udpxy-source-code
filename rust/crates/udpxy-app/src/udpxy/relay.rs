//! The forked relay process (`udp_relay` child part and `relay_traffic`).

use super::ctx::{ServerCtx, TpsData};
use super::server::{send_error, send_stream_ok};
use super::Config;
use crate::stream::{self, FdSource, IoVecs, IO_BLK, IO_ERR};
use crate::sys::{self, SigSet};
use socket2::Socket;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};
use udpxy_core::dstream::{self, DStream, Mode, ReadOpt};
use udpxy_core::opt::calc_buf_settings;
use udpxy_core::util::{get_flagval, get_sizeval};
use udpxy_core::{log, mperror, tmlog};
use udpxy_net::sock::{self, Membership};

/// Child side of `udp_relay`: subscribe, relay, clean up and exit.
pub fn run_child(
    cfg: &Config,
    client: &Socket,
    ctx: &mut ServerCtx,
    lsock_fd: RawFd,
    group: Ipv4Addr,
    port: u16,
    src: Ipv4Addr,
) -> ! {
    log::reset_pidstr(Some("c"));
    let dfd = client.as_raw_fd();
    tmlog!(
        "Client process=[{}] started for socket=[{dfd}]\n",
        std::process::id()
    );
    let _ = sys::close(lsock_fd);
    let _ = sys::close(ctx.cpipe[0]);
    ctx.cpipe[0] = -1;

    let m = Membership {
        group,
        ifaddr: ctx.mcast_inaddr,
        source: src,
    };
    let mut msock: Option<Socket> = None;
    let mut rc: i32 = 0;
    if sock::set_nblock(ctx.cpipe[1], true).is_err() {
        rc = -1;
    } else {
        let (_, rcvbuf_len) =
            calc_buf_settings(cfg.opt.rbuf_msgs, cfg.opt.rbuf_len, "UDPXY_SOCKBUF_LEN");
        // Larger default receive buffer absorbs bursts (fewer drops); an
        // explicit UDPXY_SOCKBUF_LEN is honoured exactly as in C. The kernel
        // caps the value at net.core.rmem_max.
        let rcvbuf_len = if std::env::var_os("UDPXY_SOCKBUF_LEN").is_some() {
            rcvbuf_len
        } else {
            rcvbuf_len.max(DEFAULT_RCVBUF)
        };
        let buflen = if cfg.opt.nosync_sbuf { 0 } else { rcvbuf_len };
        match sock::setup_mcast_listener(&m, port, buflen) {
            Ok(s) => msock = Some(s),
            Err(_) => rc = 3,
        }
        if let Some(ms) = &msock {
            rc = relay_traffic(cfg, ms, client, ctx, &m);
        }
    }

    if let Some(ms) = msock.take() {
        sock::close_mcast_listener(ms, &m);
    }
    if rc != 0 {
        // modern: a 500 after the 200 head would corrupt the stream
        if udpxy_core::compat::legacy() || !SENT_OK.load(std::sync::atomic::Ordering::Relaxed) {
            send_error(
                cfg,
                dfd,
                500,
                "cannot receive the multicast group",
                (500, "Service error"),
                false,
            );
        }
    }
    let _ = sys::close(dfd);
    ctx.close_pipes();
    log::closelog();
    tmlog!(
        "Child process=[{}] exits with rc=[{rc}]\n",
        std::process::id()
    );
    log::set_sink(log::Sink::Null);
    std::process::exit(if rc != 0 { 3 } else { 0 })
}

/// `pause_detect`: true when the client has been unable to receive for longer
/// than `max_pause_msec`. Uses a monotonic clock and is reset by every
/// successful write (the C code never resets it, LIKELY_ISSUES B25).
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
fn sync_dsockbuf_len(cfg: &Config, msock: &Socket, dsock: &Socket) -> i32 {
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

/// `relay_traffic`: the hot loop.
fn relay_traffic(
    cfg: &Config,
    msock: &Socket,
    dsock: &Socket,
    ctx: &ServerCtx,
    m: &Membership,
) -> i32 {
    let o = &cfg.opt;
    let allow_pauses = get_flagval("UDPXY_ALLOW_PAUSES", 0) != 0;
    let max_pause_msec = get_sizeval("UDPXY_PAUSE_MSEC", 1000);

    let ubset = SigSet::of(&[libc::SIGINT, libc::SIGQUIT, libc::SIGTERM]);
    if let Err(e) = sys::sigprocmask(libc::SIG_UNBLOCK, &ubset) {
        mperror!(e.raw_os_error().unwrap_or(0), "relay_traffic: sigprocmask");
        return -1;
    }

    let (nmsgs, _) = calc_buf_settings(o.rbuf_msgs, o.rbuf_len, "UDPXY_SOCKBUF_LEN");
    tmlog!("Data buffer will hold up to [{nmsgs}] messages\n");
    let mode = if ctx.rq.cmd == "rtp" {
        Mode::Rtp
    } else {
        Mode::Udp
    };
    let mut ds = DStream::new(mode, usize::try_from(nmsgs).unwrap_or(1));
    let _ = sys::set_nice(o.nice_incr);

    let dfd = dsock.as_raw_fd();
    let mut rc = sock::set_timeouts(Some(msock), Some(dsock), ctx.rcv_tmout, ctx.snd_tmout)
        .err()
        .unwrap_or(0);
    if rc == 0 {
        rc = sync_dsockbuf_len(cfg, msock, dsock);
    }
    if rc == 0 {
        rc = send_stream_ok(cfg, dfd);
        if rc == 0 {
            SENT_OK.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if rc == 0 && sock::set_nblock(dfd, allow_pauses).is_err() {
        rc = -1;
    }
    let data_len = usize::try_from(o.rbuf_len).unwrap_or(0);
    // The C buffer is `data[..data_len]`; the extra space holds datagrams that
    // are already queued when the default -R 1 batch is read (see drain()).
    let batching = o.rbuf_msgs == 1;
    // modern: room for a complete datagram of any size (LIKELY_ISSUES B15)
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
    let mut tps = o.cl_tpstat.then(TpsData::new);

    tmlog!(
        "Relaying traffic from socket[{}] to socket[{dfd}], buffer size=[{data_len}], Rmsgs=[{}], pauses=[{}]\n",
        msock.as_raw_fd(),
        o.rbuf_msgs,
        i32::from(allow_pauses)
    );

    let ropt = ReadOpt {
        max_frgs: o.rbuf_msgs,
        buf_tmout: o.dhold_tmout,
    };
    let mut src = FdSource {
        fd: msock.as_raw_fd(),
    };
    let mut iov = IoVecs::default();
    let mut batch = Batch::default();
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
                let r = batch.drain(&mut ds, src.fd, &mut data, nrcv, data_len);
                end = r.end;
                datagrams += r.extra;
                nsent = stream::write_segments(
                    dfd,
                    &data,
                    batch.segments(&ds),
                    !allow_pauses,
                    &mut iov,
                );
            } else {
                nsent = stream::write_data(&ds, &data, nrcv, dfd, &mut iov, o.is_verbose);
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
        if let Some(t) = tps.as_mut() {
            t.update(ctx.cpipe[1], nsent, datagrams);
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

/// Set once the `200` head was sent to the client (relay child only).
static SENT_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Default minimum receive buffer of the multicast socket (C: 64 KiB).
const DEFAULT_RCVBUF: usize = 1024 * 1024;

/// Extra buffer space for opportunistic batching.
const BATCH_EXTRA: usize = 64 * 1024;
/// Modern mode: 16 slots of the maximum datagram size (virtual memory; only
/// the bytes actually received become resident).
const BATCH_EXTRA_MODERN: usize = 16 * dstream::MAX_DATAGRAM;

/// Max datagrams taken per drain.
const BATCH_MAX: usize = 64;

/// Result of [`Batch::drain`].
struct Drained {
    extra: u32,
    /// The original would have ended the relay at a drained datagram (empty
    /// datagram or invalid RTP in scattered mode).
    end: bool,
}

/// Opportunistic batching for the default `-R 1`: after the blocking read of
/// one datagram, the datagrams that are *already queued* are taken with one
/// `recvmmsg(MSG_DONTWAIT)` and written together. No datagram waits longer
/// than before; each one is truncated to exactly the length the C code reads
/// for a new batch, so the byte stream sent to the client is identical.
#[derive(Default)]
struct Batch {
    segs: Vec<(usize, usize)>,
    slots: Vec<(usize, usize)>,
    hdrs: Vec<libc::mmsghdr>,
    iovs: Vec<libc::iovec>,
    lens: Vec<usize>,
}

impl Batch {
    fn drain(
        &mut self,
        ds: &mut DStream,
        fd: RawFd,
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
        let got = sys::recv_batch(
            fd,
            data,
            &self.slots,
            &mut self.hdrs,
            &mut self.iovs,
            &mut self.lens,
        )
        .unwrap_or(0);
        for i in 0..got {
            let (off, _) = self.slots[i];
            let len = self.lens[i];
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
    fn segments<'a>(&'a self, ds: &'a DStream) -> &'a [(usize, usize)] {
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
    use crate::stream::FdSource;
    use proptest::prelude::*;
    use udpxy_core::dstream::{read_data, Mode, ReadOpt};

    /// Unix datagram socket pair; the receiving end is non-blocking so the
    /// reference reader stops when the queue is empty.
    fn pair(dgrams: &[Vec<u8>]) -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
        use std::os::fd::FromRawFd;
        let mut fds = [0; 2];
        // SAFETY: fds has room for two descriptors.
        let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_DGRAM, 0, fds.as_mut_ptr()) };
        assert_eq!(rc, 0);
        // SAFETY: both descriptors were just created and are owned here.
        let (r, w) = unsafe {
            (
                std::os::fd::OwnedFd::from_raw_fd(fds[0]),
                std::os::fd::OwnedFd::from_raw_fd(fds[1]),
            )
        };
        let big = 4 * 1024 * 1024i32;
        for fd in [fds[0], fds[1]] {
            let _ = udpxy_net::sock::setsockopt_int(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, big);
            let _ = udpxy_net::sock::setsockopt_int(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, big);
        }
        let _ = udpxy_net::sock::set_nblock(fds[0], true);
        for d in dgrams {
            let _ = sys::write(fds[1], d);
        }
        (r, w)
    }

    fn collect(out: &mut Vec<u8>, data: &[u8], segs: &[(usize, usize)]) {
        for &(o, l) in segs {
            out.extend_from_slice(&data[o..o + l]);
        }
    }

    /// The original: one datagram per batch (-R 1).
    fn reference(mode: Mode, rbuf: usize, dgrams: &[Vec<u8>]) -> Vec<u8> {
        use std::os::fd::AsRawFd;
        let (r, _w) = pair(dgrams);
        let mut src = FdSource { fd: r.as_raw_fd() };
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
        use std::os::fd::AsRawFd;
        let (r, _w) = pair(dgrams);
        let fd = r.as_raw_fd();
        let mut src = FdSource { fd };
        let mut ds = DStream::new(mode, 1);
        let mut data = vec![0u8; rbuf + BATCH_EXTRA];
        let opt = ReadOpt {
            max_frgs: 1,
            buf_tmout: 1,
        };
        let mut batch = Batch::default();
        let mut out = Vec::new();
        while let Some(n) = read_data(&mut ds, &mut src, &mut data[..rbuf], &opt) {
            let d = batch.drain(&mut ds, fd, &mut data, n, rbuf);
            collect(&mut out, &data, batch.segments(&ds));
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
