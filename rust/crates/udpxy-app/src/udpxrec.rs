// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! `udpxrec`: record a multicast channel into a file (`udpxrec.c`).

use crate::eprint_raw;
use crate::getopt::{Getopt, Opt};
use crate::stream::{self, FdSource};
use crate::sys::{self, EAGAIN, EINTR, EINVAL, Readable};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Mode as FileMode, OFlags};
use std::ffi::OsString;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use udpxy_core::dstream::{self, DStream, Mode, ReadOpt};
use udpxy_core::opt::{self, UdpxrecOpt, calc_buf_settings};
use udpxy_core::{appinfo, compat, cstr, ctime, log, mperror, tmlog, util};
use udpxy_net::ifaddr;
use udpxy_net::sock::{self, Membership, Socket};

const OPTMASK: &str = "vb:e:M:p:B:n:m:l:c:s:i:R:u:T";

fn usage(app: &str, app_info: &str, o: &UdpxrecOpt) {
    eprint_raw(&format!(
        "{app_info}\n\
usage: {app} [-v] [-b begin_time] [-e end_time] [-M maxfilesize] [-p pidfile] [-B bufsizeK] [-n nice_incr] [-m mcast_ifc_addr] [-l logfile] [ -s ssm_addr ]-c src_addr:port dstfile\n\
\t-v : enable verbose output [default = disabled]\n\
\t-b : begin recording at [+]dd:hh24:mi.ss\n\
\t-e : stop recording at [+]dd:hh24:mi.ss\n\
\t-M : maximum size of destination file\n\
\t-p : pidfile for this process [MUST be specified if daemon]\n\
\t-B : buffer size for inbound (multicast) data [default = {} bytes]\n\
\t-R : maximum messages to store in buffer (-1 = all) [default = {}]\n\
\t-T : do NOT run as a daemon [default = daemon if root]\n\
\t-n : nice value increment [default = {}]\n\
\t-m : name or address of multicast interface to read from\n\
\t-c : multicast channel to record - ipv4addr:port\n\
\t-s : source address for source specific multicast (SSM)\n\
\t-l : write output into the logfile\n\
\t-u : seconds to wait before updating on how long till recording starts\n\
\t-i : periodically renew multicast subscription (skip if 0 sec) [default = {} sec]\n\
Examples:\n\
1.  udpxrec -b 15:45.00 -e +2:00.00 -M 1.5Gb -n 2 -B 64K -c 224.0.11.31:5050  /opt/video/tv5.mpg \n\
\tbegin recording multicast channel 224.0.11.31:5050 at 15:45 today,\n\
\tfinish recording in two hours or if destination file size >= 1.5 Gb;\n\
\tset socket buffer to 64Kb; increment nice value by 2;\n\
\twrite captured video to /opt/video/tv5.mpg\n\
\n\
2.  udpxrec -v -e 14:55.00 -p /var/run/udpxrec.pid -l /videos/test.txt -B 64K -m eth0 -s 87.141.215.251 -c 232.0.10.120:10000 /videos/test2.mpg \n\
\tbegin recording now until 14:55.00 time multicast channel 232.0.10.120:10000 from server 87.141.215.251,\n\
\tinterface eth0 is in subnet where multicast group resides (layer 2)\n\
\tcreate pid file with process id /var/run/udpxrec.pid\n\
\tcreate logfile /videos/test.txt\n\
\twrite captured video to /videos/test2.mpg\n\
\n  {}\n  {}\n\n",
        opt::DEFAULT_CACHE_LEN,
        // modern: the real default (B5)
        if compat::modern() { 1 } else { -1 },
        o.nice_incr,
        o.mcast_refresh,
        appinfo::COPYRIGHT_NOTICE,
        appinfo::contact(),
    ));
}

/// `udpxrec_main`. Returns the process exit status.
pub fn main(args: &[OsString]) -> i32 {
    let app_info = appinfo::app_info("udpxrec");
    let now = ctime::now();
    let argv0 = args
        .first()
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_default();
    if args.len() < 2 {
        // C prints the zero-initialized global options here.
        let mut zero = UdpxrecOpt::from_env();
        zero.nice_incr = 0;
        usage(&argv0, &app_info, &zero);
        return 1;
    }
    let mut o = UdpxrecOpt::from_env();
    let mut rc = 0;
    let mut no_daemon = false;
    let mut custom_log = false;
    let mut g = Getopt::new(args, OPTMASK);
    while rc == 0 {
        let Some(opt) = g.next() else { break };
        match opt {
            Opt::Flag('T', _) => no_daemon = true,
            Opt::Flag('v', _) => o.is_verbose = true,
            Opt::Flag('b', Some(a)) => {
                if o.end_time != 0 {
                    eprint_raw(
                        "Cannot specify start-recording time after end-recording time has been set\n",
                    );
                }
                match ctime::a2time(&a, ctime::now()) {
                    Err(_) => {
                        eprint_raw(&format!("Invalid time: [{a}]\n"));
                        rc = 1;
                    }
                    Ok(t) => {
                        o.bg_time = t;
                        if t < now {
                            eprint_raw(&format!(
                                "Selected start time is in the past, now=[{}], selected=[{}]\n",
                                ctime::zasctime(now),
                                ctime::zasctime(t)
                            ));
                            rc = 1;
                        }
                    }
                }
            }
            Opt::Flag('e', Some(a)) => {
                let valid = ctime::a2time(&a, ctime::now()).is_ok();
                // modern: announce the default start only for a valid -e (B4)
                if o.bg_time == 0 && (compat::legacy() || valid) {
                    o.bg_time = ctime::now();
                    eprint_raw(&format!(
                        "Start-recording time defaults to now [{}]\n",
                        ctime::zasctime(o.bg_time)
                    ));
                }
                let from = if o.bg_time == 0 {
                    ctime::now()
                } else {
                    o.bg_time
                };
                match ctime::a2time(&a, from) {
                    Err(_) => {
                        eprint_raw(&format!("Invalid time: [{a}]\n"));
                        rc = 1;
                    }
                    Ok(t) => {
                        o.end_time = t;
                        if t < now {
                            eprint_raw(&format!(
                                "Selected end time is in the past, now=[{}], selected=[{}]\n",
                                ctime::zasctime(now),
                                ctime::zasctime(t)
                            ));
                            rc = 1;
                        }
                    }
                }
            }
            Opt::Flag('M', Some(a)) => match util::a2int64(&a) {
                Ok(v) => o.max_fsize = v,
                Err(_) => {
                    eprint_raw(&format!("Invalid file size: [{a}]\n"));
                    rc = 1;
                }
            },
            Opt::Flag('p', Some(a)) => o.pidfile = Some(a),
            Opt::Flag('B', Some(a)) => match util::a2size(&a) {
                Err(_) => {
                    eprint_raw(&format!("Invalid buffer size: [{a}]\n"));
                    rc = 1;
                }
                Ok(v) => {
                    o.bufsize = v;
                    if !(opt::MIN_MCACHE_LEN..=opt::MAX_MCACHE_LEN).contains(&v) {
                        eprint_raw(&format!(
                            "Buffer size must be in [{}-{}] bytes range\n",
                            opt::MIN_MCACHE_LEN,
                            opt::MAX_MCACHE_LEN
                        ));
                        rc = 1;
                    }
                }
            },
            Opt::Flag('n', Some(a)) => {
                o.nice_incr = cstr::atoi(a.as_bytes());
                if o.nice_incr == 0 {
                    eprint_raw(&format!("Invalid nice-value increment: [{a}]\n"));
                    rc = 1;
                }
            }
            Opt::Flag('m', Some(a)) => match ifaddr::get_ipv4_address(&a) {
                Some(s) => o.mcast_addr = s,
                None => {
                    eprint_raw(&format!("Invalid multicast address: [{a}]\n"));
                    rc = 1;
                }
            },
            Opt::Flag('l', Some(a)) => {
                match std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&a)
                {
                    Ok(f) => {
                        log::set_sink(log::Sink::File(f));
                        custom_log = true;
                    }
                    Err(e) => {
                        eprint_raw(&format!(
                            "Error opening logfile [{a}]: {}\n",
                            cstr::strerror(e.raw_os_error().unwrap_or(0))
                        ));
                        rc = 1;
                    }
                }
            }
            Opt::Flag('c', Some(a)) => match ifaddr::get_addrport(&a) {
                Ok((addr, port)) => {
                    o.rec_channel = addr;
                    o.rec_port = port;
                }
                // C fails without a message here (issue B3).
                Err(_) => {
                    if compat::modern() {
                        eprint_raw(&format!(
                            "Invalid multicast channel: [{a}] (expected ipv4addr:port)\n"
                        ));
                    }
                    rc = 1;
                }
            },
            Opt::Flag('s', Some(a)) => match ifaddr::get_ipv4_address(&a) {
                Some(s) => o.ssm_addr = s,
                None => {
                    eprint_raw(&format!("Invalid source address (SSM): [{a}]\n"));
                    rc = 1;
                }
            },
            Opt::Flag('i', Some(a)) => {
                let v = cstr::atoi(a.as_bytes());
                o.mcast_refresh = v as u16;
                let r = if compat::modern() {
                    v
                } else {
                    i32::from(o.mcast_refresh)
                };
                if r != 0 && !(30..=64000).contains(&r) {
                    eprint_raw(&format!(
                        "Invalid multicast refresh period [{r}] seconds, min=[30] sec, max=[64000] sec\n"
                    ));
                    rc = 1;
                }
            }
            Opt::Flag('R', Some(a)) => {
                o.rbuf_msgs = cstr::atoi(a.as_bytes());
                if o.rbuf_msgs <= 0 && o.rbuf_msgs != -1 {
                    eprint_raw(&format!("Invalid rcache size: [{a}]\n"));
                    rc = 1;
                }
            }
            Opt::Flag('u', Some(a)) => {
                o.waitupd_sec = cstr::atoi(a.as_bytes());
                if o.waitupd_sec <= 0 {
                    eprint_raw(&format!(
                        "Invalid wait-update value [{a}] (must be a number > 0)\n"
                    ));
                    rc = 1;
                }
            }
            Opt::MissingArg(c) => {
                eprint_raw(&format!("Option [-{c}] requires an argument\n"));
                rc = 1;
            }
            Opt::Unknown(c) => {
                eprint_raw(&format!("Unrecognized option: [-{c}]\n"));
                rc = 1;
            }
            Opt::Flag(_, _) => {
                usage(&argv0, &app_info, &o);
                rc = 1;
            }
        }
    }
    if rc == 0 {
        let optind = g.optind();
        if optind >= g.args_len() {
            eprint_raw("Missing destination file parameter\n");
            rc = 1;
        } else {
            o.dstfile = g.arg(optind);
        }
        if !(o.max_fsize > 0 || o.end_time != 0) {
            eprint_raw("Must specify either max file [-M] size or end time [-e]\n");
            rc = 1;
        }
        if o.rec_channel.is_empty() || o.rec_port == 0 {
            eprint_raw("Must specify multicast channel to record from\n");
            rc = 1;
        }
    }
    if rc != 0 {
        return rc;
    }

    let rc = run(&mut o, args, no_daemon, custom_log);
    // C prints an empty program name here (B22)
    tmlog!(
        "{} is exiting with rc=[{rc}]\n",
        if compat::modern() { "udpxrec" } else { "" }
    );
    log::set_sink(log::Sink::Null);
    rc
}

fn run(o: &mut UdpxrecOpt, args: &[OsString], no_daemon: bool, custom_log: bool) -> i32 {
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
    if default_ifc && compat::modern() {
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
fn subscribe(o: &UdpxrecOpt) -> Result<(Socket, Membership), i32> {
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
fn verify_channel(o: &UdpxrecOpt) -> (i32, Option<(Socket, Membership)>) {
    let (s, m) = match subscribe(o) {
        Ok(x) => x,
        Err(rc) => return (rc, None),
    };
    let mut rc = 0;
    {
        let mut buf = [0u8; 16];
        // 2 s like the original's SO_RCVTIMEO; a quit signal ends the wait
        let res = match sys::wait_readable(s.as_fd(), Some(Duration::from_secs(2))) {
            Readable::Yes if compat::modern() => {
                rustix::net::recv(&s, &mut buf, rustix::net::RecvFlags::PEEK)
                    .map(|(n, _)| n)
                    .map_err(|e| e.raw_os_error())
            }
            Readable::Yes => rustix::io::read(&s, &mut buf).map_err(|e| e.raw_os_error()),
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
    if rc == 0 && compat::modern() && o.bg_time <= ctime::now() {
        return (0, Some((s, m)));
    }
    sock::close_mcast_listener(s, &m);
    (rc, None)
}

/// `wait_till`: sleep until `endtime`, printing progress every `update_sec`.
fn wait_till(endtime: i64, update_sec: i32) -> i32 {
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

/// Open the destination like C: the permission bits are OR-ed into the open
/// flags, which on Linux adds `O_EXCL` (S_IWUSR == 0200) — an existing file is
/// not overwritten (issue B26). Large files are always enabled
/// (rustix adds `O_LARGEFILE` on 32-bit targets).
fn open_dest(path: &str) -> Result<OwnedFd, i32> {
    const MODE_BITS: u32 = 0o644; // S_IRUSR | S_IWUSR | S_IRGRP | S_IROTH
    let flags = if compat::modern() {
        // modern: overwrite as intended, but never through a symlink (B26)
        OFlags::CREATE | OFlags::TRUNC | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    } else {
        OFlags::CREATE | OFlags::TRUNC | OFlags::WRONLY | OFlags::from_bits_retain(MODE_BITS)
    };
    rustix::fs::open(path, flags, FileMode::from_bits_truncate(MODE_BITS))
        .map_err(|e| e.raw_os_error())
}

/// `record`: the recording loop.
fn record(o: &UdpxrecOpt, reuse: Option<(Socket, Membership)>) -> i32 {
    let bufsize = usize::try_from(o.bufsize).unwrap_or(0);
    // modern: room for a complete datagram (B15)
    let bufsize = if compat::modern() {
        bufsize.max(dstream::MAX_DATAGRAM)
    } else {
        bufsize
    };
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
                // modern: the end time (C: SIGALRM) or a stop signal is a normal end (B19)
                rc = if compat::modern() && sys::must_quit() {
                    0
                } else {
                    3
                };
                break;
            };
            if n_total == 0 {
                tmlog!("Recording to file=[{dst}] started.\n");
            }
            if nrcv > 0 && compat::modern() && o.max_fsize > 0 {
                // modern: fill the file up to exactly -M bytes (B20)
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
                if o.max_fsize != 0 && (n_total + nrcv as u64) as i64 >= o.max_fsize {
                    break;
                }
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
