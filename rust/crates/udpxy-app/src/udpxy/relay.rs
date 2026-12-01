//! The forked relay process (`udp_relay` child part and `relay_traffic`).

use super::ctx::{ServerCtx, TpsData};
use super::server::send_http_response;
use super::Config;
use crate::stream::{self, FdSource, IoVecs, IO_BLK, IO_ERR};
use crate::sys::{self, SigSet};
use socket2::Socket;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, RawFd};
use udpxy_core::dstream::{self, DStream, Mode, ReadOpt};
use udpxy_core::opt::calc_buf_settings;
use udpxy_core::util::{get_flagval, get_sizeval};
use udpxy_core::{ctime, log, mperror, tmlog};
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
        send_http_response(cfg, dfd, 500, "Service error");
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
/// than `max_pause_msec`. Only called for blocked writes (`IO_BLK`), so the
/// pause start is never reset (LIKELY_ISSUES B25).
fn pause_detect(ntrans: isize, max_pause_msec: i64, pause_time: &mut i64) -> bool {
    let max_sec = max_pause_msec as f64 / 1000.0;
    if ntrans == IO_BLK {
        let now = ctime::now();
        if *pause_time != 0 {
            if (now - *pause_time) as f64 > max_sec {
                tmlog!("PAUSE timed out after [{max_sec:.0}] seconds\n");
                return true;
            }
        } else {
            *pause_time = now;
            tmlog!("PAUSE started\n");
        }
    } else if *pause_time != 0 {
        *pause_time = 0;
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
        rc = send_http_response(cfg, dfd, 200, "OK");
    }
    if rc == 0 && sock::set_nblock(dfd, allow_pauses).is_err() {
        rc = -1;
    }
    let data_len = usize::try_from(o.rbuf_len).unwrap_or(0);
    let mut data = vec![0u8; data_len];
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
    let mut pause_time: i64 = 0;
    let mut rfr_tm = ctime::now();
    let mut nsent: isize = 0;

    while rc == 0 && !sys::must_quit() {
        if o.mcast_refresh > 0 {
            let now = ctime::now();
            if now - rfr_tm >= i64::from(o.mcast_refresh) {
                let _ = sock::renew_multicast(msock, m);
                rfr_tm = now;
            }
        }
        let Some(nrcv) = dstream::read_data(&mut ds, &mut src, &mut data, &ropt) else {
            break;
        };
        if nrcv > 0 {
            nsent = stream::write_data(&ds, &data, nrcv, dfd, &mut iov, o.is_verbose);
            if nsent == IO_ERR {
                break;
            }
            if nsent < 0 {
                if !allow_pauses {
                    break;
                }
                if pause_detect(nsent, max_pause_msec, &mut pause_time) {
                    break;
                }
            }
        }
        if ds.is_scattered() {
            ds.reset_registry();
        }
        if let Some(t) = tps.as_mut() {
            t.update(ctx.cpipe[1], nsent);
        }
    }
    tmlog!(
        "Exited relay loop: received=[-], sent=[{nsent}], quit=[{}]\n",
        i32::from(sys::must_quit())
    );
    rc
}
