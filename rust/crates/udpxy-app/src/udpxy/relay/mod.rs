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
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ffi::OsString;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use udpxy_core::dstream::{self, DStream, Mode, ReadOpt};
use udpxy_core::opt::{RLY_SOCK_TIMEOUT, UdpxyOpt, calc_buf_settings};
use udpxy_core::util::{get_flagval, get_sizeval};
use udpxy_core::{appinfo, log, mperror, tmlog};
use udpxy_net::sock::{self, Membership, Socket};

mod drain;
/// Program name of a relay process.
mod traffic;
pub(crate) use drain::*;
pub(crate) use traffic::*;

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
    // the daemon marker of the server is not passed on
    cmd.env_remove(sys::DAEMON_ENV);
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
    // The server set up descriptor 0 as this client's connection or, for a
    // fan-out relay, as the control socket (and 1 as the statistics pipe with
    // -S). Duplicates are used; the originals close when the process exits.
    let fd0 = match std::io::stdin().as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(e) => {
            mperror!(sys::errno_of(&e), "relay: dup(0)");
            return 3;
        }
    };
    let stats = if p.tpstat {
        std::io::stdout().as_fd().try_clone_to_owned().ok()
    } else {
        None
    };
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
        // a 500 after the 200 head would corrupt the stream
        if !sent_ok {
            send_error(&client, 500, "cannot receive the multicast group", false);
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

/// Default minimum receive buffer of the multicast socket (C: 64 KiB).
const DEFAULT_RCVBUF: usize = 1024 * 1024;
