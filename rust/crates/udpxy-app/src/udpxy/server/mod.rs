// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Server loop (`sloop_p.c`) and request handling (`udpxy.c`): accept queue,
//! request parsing, status/restart pages, client reaping, and forking relays.

use super::ctx::{Channel, ChannelKey, ServerCtx};
use super::{Config, fanout, relay};
use crate::stream::no_fault;
use crate::sys::{self, EAGAIN, EINTR, Wait};
use rustix::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use rustix::io::Errno;
use rustix::thread::CapabilitySet;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use udpxy_core::statuspage::{self, Page, ServerInfo};
use udpxy_core::{cstr, ctime, log, mperror, tmlog};
use udpxy_core::{http, rparse};
use udpxy_net::sock::{self, Socket};

mod command;
/// Size of the accepted-socket queue (`LQ_BACKLOG`).
mod request;
mod respond;
pub(crate) use command::*;
pub(crate) use request::*;
pub(crate) use respond::*;

/// `srv_loop`.
pub fn srv_loop(cfg: &Config, ipaddr: &str, port: u16, mcast_addr: &str) -> i32 {
    let o = &cfg.opt;
    tmlog!("Server is starting up, max clients = [{}]\n", o.max_clients);
    let Some(mcast_inaddr) = cstr::inet_aton(mcast_addr) else {
        mperror!(sys::EINVAL, "srv_loop: inet_aton");
        return 3;
    };
    let laddr = if ipaddr.is_empty() { "0.0.0.0" } else { ipaddr };
    let max = usize::try_from(o.max_clients).unwrap_or(1);
    let mut ctx = match ServerCtx::new(max, laddr, port, mcast_addr) {
        Ok(c) => c,
        Err(rc) => return rc,
    };
    ctx.rcv_tmout = o.rcv_tmout as u16;
    ctx.snd_tmout = udpxy_core::opt::RLY_SOCK_TIMEOUT as u16;
    ctx.mcast_inaddr = mcast_inaddr;

    if port < 1024 {
        // Non-root image user: use the file capability only for this bind.
        sys::raise_cap(CapabilitySet::NET_BIND_SERVICE);
    }
    let lsock = match sock::setup_listener(ipaddr, port, o.lq_backlog) {
        Ok(s) => s,
        Err(rc) => {
            ctx.close_pipes();
            return rc;
        }
    };
    // The nice increment (-n) applies to the server and, inherited, to every
    // relay process; set it while a negative value may still be allowed.
    let _ = sys::set_nice(o.nice_incr);
    // Least privilege from here on (hardening; no effect for unprivileged users).
    sys::drop_caps(CapabilitySet::empty());

    tmlog!("Entering server loop [poll(2)]\n");

    let mut asock: Vec<Accepted> = Vec::with_capacity(MAX_NASOCK);
    let mut rc = 0;
    let lfd = lsock.as_raw_fd();
    let pfd = ctx.pipe_r.as_ref().map_or(-1, AsRawFd::as_raw_fd);
    loop {
        let tmout = (!asock.is_empty() && o.ssel_tmout > 0)
            .then(|| Duration::from_secs(u64::try_from(o.ssel_tmout).unwrap_or(0)));
        let (res, ready_fds) = {
            let mut fds: Vec<BorrowedFd<'_>> = Vec::with_capacity(2 + asock.len());
            fds.push(lsock.as_fd());
            if let Some(r) = ctx.pipe_r.as_ref() {
                fds.push(r.as_fd());
            }
            fds.extend(ctx.channels.iter().map(|c| c.ctl.as_fd()));
            fds.extend(asock.iter().map(|a| a.sock.as_fd()));
            let w = sys::wait_ready(&fds, tmout);
            let r: Vec<RawFd> = match &w {
                Wait::Ready(idx) => idx.iter().map(|&i| fds[i].as_raw_fd()).collect(),
                _ => Vec::new(),
            };
            (w, r)
        };
        if sys::must_quit() {
            tmlog!("Must quit now\n");
            rc = 0;
            break;
        }
        wait_children(&mut ctx, true);
        let ready: Vec<RawFd> = match res {
            Wait::Signal => continue,
            Wait::Error(e) => {
                mperror!(e, "srv_loop: poll");
                break;
            }
            Wait::Timeout => {
                tmout_requests(cfg, &mut asock);
                continue;
            }
            Wait::Ready(_) => ready_fds,
        };
        let mut nrdy = ready.len();
        let nctl = channel_messages(&mut ctx, &ready);
        nrdy -= nctl;
        if nctl > 0 && nrdy == 0 {
            continue;
        }
        if ready.contains(&pfd) {
            ctx.tpstat_read();
            nrdy -= 1;
            if nrdy == 0 {
                continue;
            }
        }
        let lready = ready.contains(&lfd);
        if !asock.is_empty() && nrdy > usize::from(lready) {
            process_requests(cfg, &mut asock, &ready, &mut ctx);
        }
        if lready {
            if asock.len() >= MAX_NASOCK {
                tmlog!(
                    "Cannot accept sockets beyond the limit [{}/{}], skipping\n",
                    asock.len(),
                    MAX_NASOCK
                );
            } else {
                accept_requests(cfg, &lsock, &mut asock);
            }
        }
    }
    tmlog!("Exited server loop [poll(2)]\n");
    drop(asock);
    wait_children(&mut ctx, true);
    stop_all_clients(&mut ctx);
    drop(lsock);
    ctx.close_pipes();
    tmlog!("Server exits with rc=[{rc}]\n");
    rc
}

/// Departures reported by fan-out relays (control sockets in `ready`).
/// Returns how many control sockets were ready. A relay whose last client
/// left is ended by closing its control socket.
fn channel_messages(ctx: &mut ServerCtx, ready: &[RawFd]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < ctx.channels.len() {
        if !ready.contains(&ctx.channels[i].ctl.as_raw_fd()) {
            i += 1;
            continue;
        }
        n += 1;
        let mut closed = false;
        loop {
            match fanout::recv_gone(&ctx.channels[i].ctl) {
                Ok(Some(id)) => {
                    let pid = ctx.channels[i].pid;
                    if ctx.delete_client_id(pid, id) {
                        let ch = &mut ctx.channels[i];
                        ch.clients = ch.clients.saturating_sub(1);
                    }
                }
                Ok(None) => {
                    closed = true; // the relay exited; SIGCHLD cleans up
                    break;
                }
                Err(Errno::INTR) => continue,
                Err(_) => break,
            }
        }
        if closed || ctx.channels[i].clients == 0 {
            let ch = ctx.channels.remove(i);
            tmlog!("Channel relay [{}] released\n", ch.pid);
        } else {
            i += 1;
        }
    }
    n
}

/// `wait_children`: reap exited relays (only if SIGCHLD was seen).
pub fn wait_children(ctx: &mut ServerCtx, nohang: bool) {
    if !sys::CHILD_EXIT.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    loop {
        match sys::waitpid_any(nohang) {
            Ok(Some(pid)) => {
                tmlog!("Client [{pid}] has exited.\n");
                ctx.delete_client(pid);
            }
            Ok(None) => break,
            Err(e) => {
                if e != Errno::CHILD.raw_os_error() {
                    mperror!(e, "wait_children: waitpid");
                }
                break;
            }
        }
    }
}

/// Grace period for relays to exit after SIGQUIT before they are killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Stop every relay and reap it: SIGTERM, wait up to [`STOP_GRACE`], then
/// SIGKILL. Unlike C's `wait_all` (which returns at once when no SIGCHLD is
/// pending, issue B12), the client table is accurate afterwards and no
/// zombies remain.
pub fn stop_all_clients(ctx: &mut ServerCtx) {
    terminate_all_clients(ctx);
    let deadline = Instant::now() + STOP_GRACE;
    let mut killed = false;
    while ctx.cl.iter().any(|c| c.pid > 0) {
        match sys::waitpid_any(!killed) {
            Ok(Some(pid)) => {
                tmlog!("Client [{pid}] has exited.\n");
                ctx.delete_client(pid);
                continue;
            }
            Ok(None) => {}
            Err(e) => {
                if e != Errno::CHILD.raw_os_error() {
                    mperror!(e, "stop_all_clients: waitpid");
                }
                // Nothing left to reap: forget stale entries.
                for c in ctx.cl.iter_mut() {
                    if c.pid > 0 {
                        c.pid = 0;
                        c.tail.clear();
                    }
                }
                ctx.clfree = ctx.cl.len();
                break;
            }
        }
        if !killed && Instant::now() >= deadline {
            for c in &ctx.cl {
                if c.pid > 0 {
                    let _ = sys::kill_hard(c.pid);
                }
            }
            killed = true;
        } else if !killed {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    sys::CHILD_EXIT.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// `terminate_all_clients`: SIGTERM every relay (C: SIGQUIT; the relay
/// handles both the same way).
pub fn terminate_all_clients(ctx: &ServerCtx) {
    for c in &ctx.cl {
        if c.pid > 0 {
            if let Err(e) = sys::terminate(c.pid) {
                if e != Errno::SRCH.raw_os_error() {
                    mperror!(e, "terminate - kill");
                }
            }
        }
    }
}
