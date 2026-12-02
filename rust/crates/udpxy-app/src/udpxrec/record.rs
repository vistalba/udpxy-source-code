// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Running a recording: subscription, channel check, waiting for the\nstart time and the recording loop.

use super::*;

pub(crate) fn run(o: &mut UdpxrecOpt, args: &[OsString], no_daemon: bool, custom_log: bool) -> i32 {
    let default_ifc = o.mcast_addr.is_empty();
    if default_ifc {
        o.mcast_addr = appinfo::IPV4_ALL.to_owned();
    }
    if !custom_log {
        log::set_sink(if o.is_verbose {
            log::Sink::Stderr
        } else {
            log::Sink::Null
        });
    }
    if default_ifc {
        // B21: the kernel picks the interface of the default route
        tmlog!("No multicast interface given (-m): joining on the default-route interface\n");
    }
    if sys::is_root() && !no_daemon {
        if log::is_stderr() {
            eprint_raw("Logfile must be specified to run in verbose mode in background\n");
            return 1;
        }
        if o.pidfile.is_none() {
            eprint_raw("pidfile must be specified to run as daemon\n");
            return 1;
        }
        if sys::daemonize(args) != 0 {
            return 3;
        }
    }
    if let Some(p) = &o.pidfile {
        let r = sys::make_pidfile(p, std::process::id());
        if r != 0 {
            return r;
        }
    }
    let _ = sys::set_nice(o.nice_incr);
    // Quit signals are read from a signalfd; the end time (C: alarm) is a
    // deadline of the reads; SIGPIPE is ignored (EPIPE ends the recording).
    if let Err(e) = sys::init_signals(&[sys::SIGTERM, sys::SIGQUIT, sys::SIGINT]) {
        eprint_raw(&format!(
            "sigaction-quit: {}\n",
            cstr::strerror(sys::errno_of(&e))
        ));
        return 3;
    }
    let mut reuse = None;
    if o.bg_time != 0 {
        let (r, sock) = verify_channel(o);
        if r != 0 || sys::must_quit() {
            return r;
        }
        let r = wait_till(o.bg_time, o.waitupd_sec);
        if r != 0 || sys::must_quit() {
            return r;
        }
        // modern: recording starts now → keep the verified subscription, so no
        // datagram is lost between the check and the start (B18)
        reuse = sock;
    }
    let rc = record(o, reuse);
    if let Some(p) = &o.pidfile {
        sys::unlink_pidfile(p);
    }
    rc
}

/// `subscribe`: join the configured channel.
pub(crate) fn subscribe(o: &UdpxrecOpt) -> Result<(Socket, Membership), i32> {
    let source = if o.ssm_addr.is_empty() {
        Ipv4Addr::UNSPECIFIED
    } else {
        cstr::inet_aton(&o.ssm_addr).ok_or_else(|| {
            mperror!(
                EINVAL,
                "subscribe: Invalid source address (SSM) [{}]: inet_aton",
                o.ssm_addr
            );
            -1
        })?
    };
    let group = cstr::inet_aton(&o.rec_channel).ok_or_else(|| {
        mperror!(
            EINVAL,
            "subscribe: Invalid subscription [{}:{}]: inet_aton",
            o.rec_channel,
            o.rec_port
        );
        -1
    })?;
    let ifaddr = cstr::inet_aton(&o.mcast_addr).ok_or_else(|| {
        mperror!(
            EINVAL,
            "subscribe: Invalid multicast interface: [{}]: inet_aton",
            o.mcast_addr
        );
        -1
    })?;
    let (_, rcvbuf_len) = calc_buf_settings(o.rbuf_msgs, o.bufsize, "UDPXREC_SOCKBUF_LEN");
    let m = Membership {
        group,
        ifaddr,
        source,
    };
    let port = o.rec_port as u16;
    let s = sock::setup_mcast_listener(&m, port, if o.nosync_sbuf { 0 } else { rcvbuf_len })
        .map_err(|_| 3)?;
    Ok((s, m))
}

/// `verify_channel`: subscribe and wait for one datagram. Modern mode only
/// peeks at it (`MSG_PEEK`) and returns the subscription for reuse when the
/// recording starts immediately; C reads (consumes) it and unsubscribes.
pub(crate) fn verify_channel(o: &UdpxrecOpt) -> (i32, Option<(Socket, Membership)>) {
    let (s, m) = match subscribe(o) {
        Ok(x) => x,
        Err(rc) => return (rc, None),
    };
    let mut rc = 0;
    {
        let mut buf = [0u8; 16];
        // 2 s like the original's SO_RCVTIMEO; a quit signal ends the wait
        let res = match sys::wait_readable(s.as_fd(), Some(Duration::from_secs(2))) {
            // peek only: the datagram stays for the recording (B18)
            Readable::Yes => rustix::net::recv(&s, &mut buf, rustix::net::RecvFlags::PEEK)
                .map(|(n, _)| n)
                .map_err(|e| e.raw_os_error()),
            Readable::Timeout => Err(EAGAIN),
            Readable::Quit => Err(EINTR),
            Readable::Error(e) => Err(e),
        };
        match res {
            Ok(n) if n > 0 => tmlog!("verify_channel: read [{n}] bytes from source channel\n"),
            other => {
                let e = other.err().unwrap_or(0);
                mperror!(e, "channel read");
                if e == EAGAIN {
                    tmlog!("failed to read from [{}:{}]\n", o.rec_channel, o.rec_port);
                }
                rc = 3;
            }
        }
    }
    if rc == 0 && o.bg_time <= ctime::now() {
        return (0, Some((s, m)));
    }
    sock::close_mcast_listener(s, &m);
    (rc, None)
}

/// `wait_till`: sleep until `endtime`, printing progress every `update_sec`.
pub(crate) fn wait_till(endtime: i64, update_sec: i32) -> i32 {
    let mut now = ctime::now();
    if now >= endtime {
        return 0;
    }
    tmlog!("[{}] seconds before recording begins\n", endtime - now);
    let upd = i64::from(update_sec);
    let mut unslept = 0;
    if update_sec <= 0 || now + upd > endtime {
        unslept = sys::sleep(u32::try_from(endtime - now).unwrap_or(u32::MAX));
    } else {
        while !sys::must_quit() && now < endtime {
            let sec2wait = if now + upd <= endtime {
                upd
            } else {
                endtime - now
            };
            tmlog!(
                "{:.0}\tseconds till recording begins\n",
                (endtime - ctime::now()) as f64
            );
            unslept = sys::sleep(u32::try_from(sec2wait).unwrap_or(u32::MAX));
            now = ctime::now();
        }
    }
    if unslept != 0 { 3 } else { 0 }
}

/// Open the destination: an existing file is overwritten, never through a
/// symlink (the original never overwrote by accident, issue B26). Large files
/// are always enabled (rustix adds `O_LARGEFILE` on 32-bit targets).
pub(crate) fn open_dest(path: &str) -> Result<OwnedFd, i32> {
    const MODE_BITS: u32 = 0o644; // S_IRUSR | S_IWUSR | S_IRGRP | S_IROTH
    let flags =
        OFlags::CREATE | OFlags::TRUNC | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, FileMode::from_bits_truncate(MODE_BITS))
        .map_err(|e| e.raw_os_error())
}

/// `record`: the recording loop.
pub(crate) fn record(o: &UdpxrecOpt, reuse: Option<(Socket, Membership)>) -> i32 {
    let bufsize = usize::try_from(o.bufsize).unwrap_or(0);
    // room for a complete datagram (B15)
    let bufsize = bufsize.max(dstream::MAX_DATAGRAM);
    let mut data = vec![0u8; bufsize];
    let (s, m) = match reuse.map_or_else(|| subscribe(o), Ok) {
        Ok(x) => x,
        Err(rc) => return rc,
    };
    let dst = o.dstfile.clone().unwrap_or_default();
    let mut rc = 0;
    let mut dest = None;
    let mut ds = None;
    let mut deadline = None;
    {
        match open_dest(&dst) {
            Err(e) => {
                mperror!(e, "record: cannot create destination file [{dst}]");
                rc = 3;
            }
            Ok(fd) => {
                dest = Some(fd);
                let (nmsgs, _) = calc_buf_settings(o.rbuf_msgs, o.bufsize, "UDPXREC_SOCKBUF_LEN");
                if nmsgs < 1 {
                    tmlog!(
                        "Buffer for inbound data is too small [{}] bytes; the minimum size is [1500] bytes\n",
                        o.bufsize
                    );
                    rc = 1;
                } else {
                    ds = Some(DStream::new(Mode::Udp, usize::try_from(nmsgs).unwrap_or(1)));
                    let _ = sys::set_nice(o.nice_incr);
                    if o.end_time != 0 {
                        let wtime = (o.end_time - ctime::now()).max(0);
                        deadline = Some(
                            Instant::now() + Duration::from_secs(u64::try_from(wtime).unwrap_or(0)),
                        );
                        tmlog!("Recording will end in [{wtime}] seconds\n");
                    }
                }
            }
        }
    }

    let mut n_total: u64 = 0;
    if let (Some(ds), Some(dest)) = (ds.as_mut(), dest.as_ref()) {
        let ropt = ReadOpt {
            max_frgs: o.rbuf_msgs,
            buf_tmout: -1,
        };
        // 5 s receive timeout like the original's SO_RCVTIMEO
        let mut src = FdSource::new(s.as_fd(), Some(Duration::from_secs(5)));
        src.deadline = deadline;
        let mut rfr_tm = ctime::now();
        let dfd = dest.as_fd();
        while rc == 0 && !sys::must_quit() {
            if o.mcast_refresh > 0 {
                let now = ctime::now();
                if now - rfr_tm >= i64::from(o.mcast_refresh) {
                    let _ = sock::renew_multicast(&s, &m);
                    rfr_tm = now;
                }
            }
            let Some(nrcv) = dstream::read_data(ds, &mut src, &mut data, &ropt) else {
                // the end time (C: SIGALRM) or a stop signal is a normal end (B19)
                rc = if sys::must_quit() { 0 } else { 3 };
                break;
            };
            if n_total == 0 {
                tmlog!("Recording to file=[{dst}] started.\n");
            }
            if nrcv > 0 && o.max_fsize > 0 {
                // fill the file up to exactly -M bytes (B20)
                let left = u64::try_from(o.max_fsize)
                    .unwrap_or(0)
                    .saturating_sub(n_total);
                let mut segs: Vec<(usize, usize)> = if ds.is_scattered() {
                    ds.segments().to_vec()
                } else {
                    vec![(0, nrcv)]
                };
                let mut budget = usize::try_from(left).unwrap_or(usize::MAX);
                for seg in segs.iter_mut() {
                    seg.1 = seg.1.min(budget);
                    budget -= seg.1;
                }
                let nwr = stream::write_segments(dfd, &data, &segs, true);
                if nwr < 0 {
                    rc = 3;
                    break;
                }
                n_total = n_total.wrapping_add(nwr as u64);
                if ds.is_scattered() {
                    ds.reset_registry();
                }
                if n_total >= u64::try_from(o.max_fsize).unwrap_or(0) || ds.take_ended() {
                    break;
                }
                continue;
            }
            if nrcv > 0 {
                let nwr = stream::write_data(ds, &data, nrcv, dfd, o.is_verbose);
                if nwr == stream::IO_ERR {
                    rc = 3;
                    break;
                }
                n_total = n_total.wrapping_add(nwr as u64);
            }
            if ds.is_scattered() {
                ds.reset_registry();
            }
        }
    }
    tmlog!("Recording to file=[{dst}] stopped at filesize=[{n_total}] bytes\n");
    sock::close_mcast_listener(s, &m);
    drop(dest);
    rc
}
