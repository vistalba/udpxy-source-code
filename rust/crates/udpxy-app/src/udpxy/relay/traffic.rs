// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The hot loop of a relay for one client (`relay_traffic`).

use super::*;

/// `pause_detect`: true when the client has been unable to receive for longer
/// than `max_pause_msec`. Uses a monotonic clock and is reset by every
/// successful write (the C code never resets it, issue B25).
pub(crate) fn pause_detect(
    ntrans: isize,
    max_pause_msec: i64,
    pause: &mut Option<Instant>,
) -> bool {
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
pub(crate) fn sync_dsockbuf_len(cfg: &Config, msock: &Socket, dsock: &OwnedFd) -> i32 {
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
pub(crate) fn relay_traffic(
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
    // room for a complete datagram of any size (issue B15)
    let data_len = data_len.max(dstream::MAX_DATAGRAM);
    let extra = if batching { BATCH_EXTRA } else { 0 };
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
        let mut datagrams = 1u32;
        if nrcv > 0 {
            if batching {
                datagrams += drainer.drain(&mut ds, msock.as_fd(), &mut data, nrcv, data_len);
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
        if ds.take_ended() {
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
