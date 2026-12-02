// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! `udpxy`: UDP-multicast-to-HTTP relay (`udpxy.c` main part).

mod ctx;
mod fanout;
pub(crate) mod relay;
mod server;

use crate::getopt::{Getopt, Opt};
use crate::{eprint_raw, sys};
use std::ffi::OsString;
use udpxy_core::opt::{self, UdpxyOpt};
use udpxy_core::{appinfo, compat, log, mperror, util};
use udpxy_net::ifaddr;

/// Immutable run configuration shared by the server and its relay children.
pub struct Config {
    pub opt: UdpxyOpt,
    /// `g_app_info`, e.g. `udpxy 1.0-25.2 (prod) standard [Linux 6.1 x86_64]`.
    pub app_info: String,
    /// Executable started for each relay process.
    pub exe: std::path::PathBuf,
}

pub(crate) const OPTMASK: &str = "TvSa:l:p:m:c:B:n:R:H:M:";

fn usage(app: &str, cfg: &Config) {
    let o = &cfg.opt;
    let all = appinfo::IPV4_ALL;
    eprint_raw(&format!(
        "{}\n\
usage: {app} [-vTS] [-a listenaddr] -p port [-m mcast_ifc_addr] [-c clients] [-l logfile] [-B sizeK] [-n nice_incr]\n\
\t-v : enable verbose output [default = disabled]\n\
\t-S : enable client statistics [default = disabled]\n\
\t-T : do NOT run as a daemon [default = daemon if root]\n\
\t-a : (IPv4) address/interface to listen on [default = {all}]\n\
\t-p : port to listen on\n\
\t-m : (IPv4) address/interface of (multicast) source [default = {all}]\n\
\t-c : max clients to serve [default = {}, max = {}]\n\
\t-l : log output to file [default = stderr]\n\
\t-B : buffer size (65536, 32Kb, 1Mb) for inbound (multicast) data [default = {} bytes]\n\
\t-R : maximum messages to store in buffer (-1 = all) [default = {}]\n\
\t-H : maximum time (sec) to hold data in buffer (-1 = unlimited) [default = {}]\n\
\t-n : nice value increment [default = {}]\n\
\t-M : periodically renew multicast subscription (skip if 0 sec) [default = {} sec]\n\
Examples:\n\
\x20 {app} -p 4022 \n\
\tlisten for HTTP requests on port 4022, all network interfaces\n\
\x20 {app} -a lan0 -p 4022 -m lan1\n\
\tlisten for HTTP requests on interface lan0, port 4022;\n\
\tsubscribe to multicast groups on interface lan1\n\
\n  {}\n  {}\n\n",
        cfg.app_info,
        opt::DEFAULT_CLIENT_COUNT,
        opt::MAX_CLIENT_COUNT,
        opt::DEFAULT_CACHE_LEN,
        // modern: the real defaults, not the current values (B6)
        if compat::modern() { 1 } else { o.rbuf_msgs },
        opt::DHOLD_TIMEOUT,
        if compat::modern() { 0 } else { o.nice_incr },
        if compat::modern() { 0 } else { o.mcast_refresh },
        appinfo::COPYRIGHT_NOTICE,
        appinfo::contact(),
    ));
}

fn open_log_append(path: &str) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
}

/// `udpxy_main`. Returns the process exit status.
pub fn main(args: &[OsString]) -> i32 {
    let app_info = appinfo::app_info("udpxy");
    log::reset_pidstr(Some("S"));
    let (uopt, ftr_ok) = UdpxyOpt::from_env();
    let mut rc = if ftr_ok { 0 } else { -1 };
    let argv0 = args
        .first()
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut cfg = Config {
        opt: uopt,
        app_info,
        exe: sys::self_exe(&argv0),
    };

    let mut port: i32 = -1;
    let mut custom_log = false;
    let mut no_daemon = false;
    let mut ipaddr = String::new();
    let mut mcast_addr = String::new();

    if rc == 0 {
        let mut g = Getopt::new(args, OPTMASK);
        while rc == 0 {
            let Some(o) = g.next() else { break };
            let o_ = &mut cfg.opt;
            match o {
                Opt::Flag('v', _) => o_.is_verbose = true,
                Opt::Flag('T', _) => no_daemon = true,
                Opt::Flag('S', _) => o_.cl_tpstat = true,
                Opt::Flag('a', Some(a)) => match ifaddr::get_ipv4_address(&a) {
                    Some(s) => ipaddr = s,
                    None => {
                        eprint_raw(&format!("Invalid address: [{a}]\n"));
                        rc = 1;
                    }
                },
                Opt::Flag('p', Some(a)) => {
                    port = udpxy_core::cstr::atoi(a.as_bytes());
                    if compat::modern() && !(1..=65535).contains(&port) {
                        // modern: show the input, reject ports > 65535 (B2)
                        eprint_raw(&format!("Invalid port number: [{a}]\n"));
                        rc = 1;
                    } else if port <= 0 {
                        eprint_raw(&format!("Invalid port number: [{port}]\n"));
                        rc = 1;
                    }
                }
                Opt::Flag('m', Some(a)) => match ifaddr::get_ipv4_address(&a) {
                    Some(s) => mcast_addr = s,
                    None => {
                        eprint_raw(&format!("Invalid multicast address: [{a}]\n"));
                        rc = 1;
                    }
                },
                Opt::Flag('c', Some(a)) => {
                    o_.max_clients = udpxy_core::cstr::atoi(a.as_bytes());
                    if o_.max_clients < opt::MIN_CLIENT_COUNT
                        || o_.max_clients > opt::MAX_CLIENT_COUNT
                    {
                        eprint_raw(&format!(
                            "Client count should be between {} and {}\n",
                            opt::MIN_CLIENT_COUNT,
                            opt::MAX_CLIENT_COUNT
                        ));
                        rc = 1;
                    }
                }
                Opt::Flag('l', Some(a)) => match open_log_append(&a) {
                    Ok(f) => {
                        log::set_sink(log::Sink::File(f));
                        custom_log = true;
                    }
                    Err(e) => {
                        eprint_raw(&format!(
                            "Error opening logfile [{a}]: {}\n",
                            udpxy_core::cstr::strerror(e.raw_os_error().unwrap_or(0))
                        ));
                        rc = 1;
                    }
                },
                Opt::Flag('B', Some(a)) => match util::a2size(&a) {
                    Err(_) => {
                        eprint_raw(&format!("Invalid buffer size: [{a}]\n"));
                        std::process::exit(1);
                    }
                    Ok(v) => {
                        o_.rbuf_len = v;
                        if !(opt::MIN_MCACHE_LEN..=opt::MAX_MCACHE_LEN).contains(&v) {
                            eprint_raw(&format!(
                                "Buffer size must be within [{}-{}] bytes\n",
                                opt::MIN_MCACHE_LEN,
                                opt::MAX_MCACHE_LEN
                            ));
                            rc = 1;
                        }
                    }
                },
                Opt::Flag('n', Some(a)) => {
                    o_.nice_incr = udpxy_core::cstr::atoi(a.as_bytes());
                    if o_.nice_incr == 0 {
                        eprint_raw(&format!("Invalid nice-value increment: [{a}]\n"));
                        rc = 1;
                    }
                }
                Opt::Flag('R', Some(a)) => {
                    o_.rbuf_msgs = udpxy_core::cstr::atoi(a.as_bytes());
                    if o_.rbuf_msgs <= 0 && o_.rbuf_msgs != -1 {
                        eprint_raw(&format!("Invalid Rmsgs size: [{a}]\n"));
                        rc = 1;
                    }
                }
                Opt::Flag('H', Some(a)) => {
                    o_.dhold_tmout = i64::from(udpxy_core::cstr::atoi(a.as_bytes()));
                    if o_.dhold_tmout == 0 || (o_.dhold_tmout < 0 && o_.dhold_tmout != -1) {
                        eprint_raw(&format!(
                            "Invalid value for max time to hold buffered data: [{a}]\n"
                        ));
                        rc = 1;
                    }
                }
                Opt::Flag('M', Some(a)) => {
                    // C casts to u_short before the range check (issue B1);
                    // modern checks the value as given.
                    let v = udpxy_core::cstr::atoi(a.as_bytes());
                    o_.mcast_refresh = v as u16;
                    let r = if compat::modern() {
                        v
                    } else {
                        i32::from(o_.mcast_refresh)
                    };
                    if r != 0 && !(30..=64000).contains(&r) {
                        eprint_raw(&format!(
                            "Invalid multicast refresh period [{r}] seconds, min=[30] sec, max=[64000] sec\n"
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
                    usage(&argv0, &cfg);
                    rc = 1;
                }
            }
        }
    }
    if rc != 0 {
        return rc;
    }

    log::openlog("udpxy");
    let mut pidfile: Option<String> = None;
    rc = run(
        &cfg,
        args,
        port,
        no_daemon,
        custom_log,
        &ipaddr,
        &mut mcast_addr,
        &argv0,
        &mut pidfile,
    );

    if let Some(p) = pidfile {
        sys::unlink_pidfile(&p);
    }
    log::set_sink(log::Sink::Null);
    log::closelog();
    rc
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the locals of udpxy_main"
)]
fn run(
    cfg: &Config,
    args: &[OsString],
    port: i32,
    no_daemon: bool,
    custom_log: bool,
    ipaddr: &str,
    mcast_addr: &mut String,
    argv0: &str,
    pidfile: &mut Option<String>,
) -> i32 {
    if args.len() < 2 || port <= 0 {
        usage(argv0, cfg);
        return 1;
    }
    if mcast_addr.is_empty() {
        *mcast_addr = appinfo::IPV4_ALL.to_owned();
    }
    if !custom_log {
        log::set_sink(if cfg.opt.is_verbose {
            log::Sink::Stderr
        } else {
            log::Sink::Null
        });
    }
    let mut daemon = false;
    if sys::is_root() {
        if !no_daemon {
            if log::is_stderr() {
                eprint_raw("Logfile must be specified to run in verbose mode in background\n");
                return 1;
            }
            if sys::daemonize(args) != 0 {
                return 3;
            }
            daemon = true;
        }
        match sys::pidfile_path("udpxy", port) {
            Ok(p) => {
                *pidfile = Some(p.clone());
                let r = sys::make_pidfile(&p, std::process::id());
                if r != 0 {
                    return r;
                }
            }
            Err(e) => {
                mperror!(e, "set_pidfile");
                return 3;
            }
        }
    }
    // Signals are blocked and read from a signalfd in the server loop
    // (SIGPIPE is ignored by the Rust runtime; a daemon ignores SIGHUP).
    let mut signals = vec![sys::SIGTERM, sys::SIGQUIT, sys::SIGINT, sys::SIGCHLD];
    if daemon {
        signals.push(sys::SIGHUP);
    }
    if let Err(e) = sys::init_signals(&signals) {
        eprint_raw(&format!(
            "sigaction-quit: {}\n",
            udpxy_core::cstr::strerror(sys::errno_of(&e))
        ));
        return 3;
    }
    log::syslog(log::LOG_NOTICE, &format!("{} is starting\n", cfg.app_info));
    let port16 = u16::try_from(port).unwrap_or(0);
    let rc = server::srv_loop(cfg, ipaddr, port16, mcast_addr);
    log::syslog(
        log::LOG_NOTICE,
        &format!("{} is exiting with rc=[{rc}]\n", cfg.app_info),
    );
    udpxy_core::tmlog!("udpxy is exiting with rc=[{rc}]\n");
    rc
}
