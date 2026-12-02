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
use udpxy_core::{appinfo, cstr, ctime, log, mperror, tmlog, util};
use udpxy_net::ifaddr;
use udpxy_net::sock::{self, Membership, Socket};

mod record;
pub(crate) use record::*;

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
        1,
        o.nice_incr,
        o.mcast_refresh,
        appinfo::COPYRIGHT_NOTICE,
        appinfo::PORT_NOTICE,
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
                if o.bg_time == 0 && valid {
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
                // the original failed without a message here (issue B3)
                Err(_) => {
                    eprint_raw(&format!(
                        "Invalid multicast channel: [{a}] (expected ipv4addr:port)\n"
                    ));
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
                let r = v;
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
    tmlog!("{} is exiting with rc=[{rc}]\n", "udpxrec");
    log::set_sink(log::Sink::Null);
    rc
}
