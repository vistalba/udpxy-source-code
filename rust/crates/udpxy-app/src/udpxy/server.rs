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
use udpxy_core::{compat, http, rparse};
use udpxy_core::{cstr, ctime, log, mperror, tmlog};
use udpxy_net::sock::{self, Socket};

/// Size of the accepted-socket queue (`LQ_BACKLOG`).
const MAX_NASOCK: usize = 16;

/// An accepted connection waiting for its request (`tmfd_t`).
struct Accepted {
    sock: Socket,
    /// Accept time (monotonic).
    atime: Instant,
    /// Request bytes received so far (a request may arrive in pieces).
    buf: Vec<u8>,
}

impl Accepted {
    /// Idle limit for a connection without a complete request. The C code
    /// closes after `ssel_tmout` .. `ssel_tmout + 1` seconds (whole-second
    /// clock); the upper bound is used so no client is cut off earlier.
    fn timed_out(&self, ssel_tmout: i64) -> bool {
        let limit = u64::try_from(ssel_tmout.saturating_add(1)).unwrap_or(0);
        self.atime.elapsed() > Duration::from_secs(limit)
    }
}

/// Result of reading from an accepted connection.
enum ReadCmd {
    /// More bytes are needed for a complete request line.
    Pending,
    /// Parsed into `ctx.rq` (0) or failed with the original's error code.
    Done(i32),
}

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
    // Least privilege from here on (hardening; no effect for unprivileged users).
    sys::drop_caps(if o.nice_incr < 0 {
        CapabilitySet::SYS_NICE
    } else {
        CapabilitySet::empty()
    });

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

fn accept_requests(cfg: &Config, lsock: &Socket, asock: &mut Vec<Accepted>) {
    let nmax = MAX_NASOCK - asock.len();
    let mut naccepted = 0;
    while naccepted < nmax {
        // non-blocking and close-on-exec (relay processes never see it)
        let s = match sock::accept(lsock) {
            Ok(x) => x,
            Err(e) => {
                let c = sys::errno_of(&e);
                if c == EAGAIN {
                    break;
                }
                if [Errno::CONNABORTED, Errno::CONNRESET, Errno::PROTO]
                    .iter()
                    .any(|x| x.raw_os_error() == c)
                {
                    continue;
                }
                mperror!(c, "accept_requests: accept");
                break;
            }
        };
        if cfg.opt.rcv_lwmark > 0 {
            if let Err(e) = sock::set_rcvlowat(&s, cfg.opt.rcv_lwmark) {
                mperror!(
                    sys::errno_of(&e),
                    "accept_requests: setsockopt SO_RCVLOWAT [{}]",
                    cfg.opt.rcv_lwmark
                );
                continue;
            }
        }
        if cfg.opt.tcp_nodelay {
            if let Err(e) = sock::set_nodelay(&s) {
                mperror!(sys::errno_of(&e), "accept_requests setsockopt TCP_NODELAY");
            }
        }
        asock.push(Accepted {
            sock: s,
            atime: Instant::now(),
            buf: Vec::new(),
        });
        naccepted += 1;
    }
    if naccepted >= nmax {
        tmlog!("Accept limit max=[{nmax}] reached, {naccepted} already accepted");
    }
}

fn tmout_requests(cfg: &Config, asock: &mut Vec<Accepted>) {
    asock.retain(|a| !a.timed_out(cfg.opt.ssel_tmout));
}

fn process_requests(cfg: &Config, asock: &mut Vec<Accepted>, ready: &[RawFd], ctx: &mut ServerCtx) {
    for mut a in std::mem::take(asock) {
        if !ready.contains(&a.sock.as_raw_fd()) {
            if !a.timed_out(cfg.opt.ssel_tmout) {
                asock.push(a);
            } // else timed out: dropped (closed)
            continue;
        }
        match read_command(&mut a, ctx) {
            ReadCmd::Pending => {
                if !a.timed_out(cfg.opt.ssel_tmout) {
                    asock.push(a);
                } else if compat::modern() && !a.buf.is_empty() {
                    send_raw(
                        &a.sock,
                        &http::error_response(408, "request incomplete", &[], false),
                    );
                }
                continue;
            }
            ReadCmd::Done(rc) if rc != 0 => continue,
            ReadCmd::Done(_) => {}
        }
        let _ = process_command(cfg, &a.sock, ctx);
        // served: the socket is closed here (the relay process has its own)
    }
}

/// `read_command`: read the request (up to 2048 bytes) and parse it into
/// `ctx.rq`. The C code parses the first `recv` only, so a request split
/// over several TCP segments got no answer; here bytes are collected until the
/// request line is complete (space after the path or a line end), 2048 bytes,
/// end of stream, or the accept timeout. Complete requests are parsed exactly
/// as before.
fn read_command(a: &mut Accepted, ctx: &mut ServerCtx) -> ReadCmd {
    let mut chunk = [0u8; rparse::DBUF_SZ];
    let room = rparse::DBUF_SZ - a.buf.len().min(rparse::DBUF_SZ);
    let n = match rustix::io::read(&a.sock, &mut chunk[..room]) {
        Ok(n) => n,
        Err(e) => {
            let c = e.raw_os_error();
            if c == EAGAIN || c == EINTR {
                return ReadCmd::Pending;
            }
            if !no_fault(c) {
                mperror!(c, "read_command - recv ({c})");
            }
            return ReadCmd::Done(c);
        }
    };
    if n == 0 && a.buf.is_empty() {
        tmlog!(
            "read_command: client closed socket [{}]\n",
            a.sock.as_raw_fd()
        );
        return ReadCmd::Done(1);
    }
    a.buf.extend_from_slice(&chunk[..n]);
    if compat::modern() {
        return read_command_modern(a, ctx, n == 0);
    }
    let parsed = rparse::get_request(&a.buf);
    let complete =
        parsed.is_ok() || n == 0 || a.buf.len() >= rparse::DBUF_SZ || a.buf.contains(&b'\n');
    if !complete {
        return ReadCmd::Pending;
    }
    let request = match parsed {
        Ok(r) => r,
        Err(rc) => return ReadCmd::Done(rc),
    };
    ctx.rq = rparse::Request::default();
    match rparse::parse_param(&request) {
        Ok(rq) => {
            ctx.rq = rq;
            ReadCmd::Done(0)
        }
        Err(rc) => ReadCmd::Done(rc),
    }
}

/// Modern request handling: wait for the complete header block (so the
/// connection is drained before the answer), parse the request line strictly
/// at the start, and answer every error.
fn read_command_modern(a: &mut Accepted, ctx: &mut ServerCtx, eof: bool) -> ReadCmd {
    let fd = a.sock.as_fd();
    let complete = http::headers_end(&a.buf).is_some() || eof || a.buf.len() >= http::MAX_REQUEST;
    if !complete {
        return ReadCmd::Pending;
    }
    let mut line = a.buf.clone();
    if !line.contains(&b'\n') && line.len() < http::MAX_REQUEST {
        line.push(b'\n'); // request line ended by EOF
    }
    let rl = match http::parse_request_line(&line) {
        Ok(rl) => rl,
        Err(http::ParseError::TooLong) => {
            send_raw(
                fd,
                &http::error_response(414, "request line too long", &[], false),
            );
            return ReadCmd::Done(3);
        }
        Err(_) => {
            send_raw(
                fd,
                &http::error_response(400, "malformed request", &[], false),
            );
            return ReadCmd::Done(3);
        }
    };
    ctx.head_only = rl.method == http::Method::Head;
    if let http::Method::Other(m) = &rl.method {
        tmlog!("Unsupported method [{}]\n", log::sanitize(m));
        send_raw(
            fd,
            &http::error_response(
                405,
                "only GET and HEAD are supported",
                &[("Allow", "GET, HEAD".to_owned())],
                false,
            ),
        );
        return ReadCmd::Done(3);
    }
    ctx.rq = rparse::Request::default();
    // B11: the original silently cuts a tail (`?…`) after 255 bytes
    let tail = rl
        .path
        .iter()
        .position(|&c| c == b'?')
        .map_or(0, |q| rl.path.len() - q);
    if tail > rparse::MAX_TAIL_LEN {
        send_raw(
            fd,
            &http::error_response(414, "query too long", &[], ctx.head_only),
        );
        return ReadCmd::Done(3);
    }
    match rparse::parse_param(&rl.path) {
        Ok(rq) => {
            ctx.rq = rq;
            ReadCmd::Done(0)
        }
        Err(_) => {
            send_raw(
                fd,
                &http::error_response(414, "path too long", &[], ctx.head_only),
            );
            ReadCmd::Done(3)
        }
    }
}

/// Send a complete response (blocking, all bytes); errors are only logged.
fn send_raw(fd: impl AsFd, msg: &str) {
    let fd = fd.as_fd();
    let _ = sock::set_nblock(fd, false);
    let mut b = msg.as_bytes();
    while !b.is_empty() {
        match send(fd, b) {
            Ok(0) => break,
            Ok(n) => b = &b[n..],
            Err(c) if c == EINTR => continue,
            Err(c) => {
                if !no_fault(c) {
                    mperror!(c, "send_raw: send");
                }
                break;
            }
        }
    }
}

/// Error answer: modern status code with a short body, or the original's
/// `HTTP/1.1 <legacy_code> <legacy_reason>` head in legacy mode.
pub fn send_error(
    cfg: &Config,
    fd: impl AsFd,
    code: u16,
    detail: &str,
    legacy: (u16, &str),
    head_only: bool,
) {
    if compat::legacy() {
        send_http_response(cfg, fd, legacy.0, legacy.1);
        return;
    }
    let extra: Vec<(&str, String)> = if code == 503 {
        vec![("Retry-After", "5".to_owned())]
    } else {
        Vec::new()
    };
    send_raw(fd, &http::error_response(code, detail, &extra, head_only));
}

/// Head of a stream response: modern HTTP/1.1 (`Connection: close`,
/// `Cache-Control: no-cache`, footer lines from `UDPXY_HTTP200_FTR_*`).
pub fn stream_head(cfg: &Config) -> String {
    let ctype = cfg
        .opt
        .cnt_type
        .strip_prefix("Content-Type:")
        .unwrap_or(&cfg.opt.cnt_type)
        .trim()
        .to_owned();
    let mut s = format!(
        "HTTP/1.1 200 OK\r\nServer: {}\r\nDate: {}\r\nContent-Type: {ctype}\r\nCache-Control: no-cache\r\n",
        http::server_header(),
        ctime::http_date(ctime::now())
    );
    if !cfg.opt.h200_ftr.is_empty() {
        s.push_str(&cfg.opt.h200_ftr);
        s.push_str("\r\n");
    }
    s.push_str("Connection: close\r\n\r\n");
    s
}

/// `200 OK` for a stream (legacy: the original's head).
pub fn send_stream_ok(cfg: &Config, fd: impl AsFd) -> i32 {
    if compat::legacy() {
        return send_http_response(cfg, fd, 200, "OK");
    }
    let msg = stream_head(cfg);
    match send(fd, msg.as_bytes()) {
        Ok(_) => 0,
        Err(c) => {
            if !no_fault(c) {
                mperror!(c, "send_stream_ok - send");
            }
            3
        }
    }
}

/// `send_http_response`.
pub fn send_http_response(cfg: &Config, fd: impl AsFd, code: u16, reason: &str) -> i32 {
    let fd = fd.as_fd();
    let msg = if code == 200 && !cfg.opt.h200_ftr.is_empty() {
        format!(
            "HTTP/1.1 {code} {reason}\r\nServer: {}\r\n{}\r\n{}\r\n\r\n",
            cfg.app_info, cfg.opt.cnt_type, cfg.opt.h200_ftr
        )
    } else {
        format!(
            "HTTP/1.1 {code} {reason}\r\nServer: {}\r\n{}\r\n\r\n",
            cfg.app_info, cfg.opt.cnt_type
        )
    };
    match send(fd, msg.as_bytes()) {
        Ok(_) => {
            tmlog!(
                "Sent HTTP response code=[{code}], reason=[{reason}] to socket=[{}]\n{msg}\n",
                fd.as_raw_fd()
            );
            0
        }
        Err(c) => {
            if !no_fault(c) {
                mperror!(c, "send_http_response - send");
            }
            3
        }
    }
}

/// `send(fd, buf, len, MSG_NOSIGNAL)` once (no retry, like C, where SIGPIPE
/// is ignored process-wide).
fn send(fd: impl AsFd, buf: &[u8]) -> Result<usize, i32> {
    rustix::net::send(fd, buf, rustix::net::SendFlags::NOSIGNAL).map_err(|e| e.raw_os_error())
}

fn report_status(s: &Socket, ctx: &ServerCtx, page: Page, head_only: bool) -> i32 {
    let clients: Vec<_> = ctx
        .cl
        .iter()
        .map(|c| (c.pid > 0).then(|| c.info()))
        .collect();
    let now = ctime::zasctime(ctime::now());
    let info = ServerInfo {
        pid: std::process::id(),
        listen_addr: &ctx.listen_addr,
        listen_port: ctx.listen_port,
        mcast_ifc_addr: &ctx.mcast_ifc_addr,
        clients: &clients,
        now: &now,
    };
    let fd = s.as_fd();
    if compat::modern() {
        let html = statuspage::render_modern(&info, page);
        let mut headers = vec![
            ("Content-Type", "text/html; charset=utf-8".to_owned()),
            ("Content-Length", html.len().to_string()),
            ("Cache-Control", "no-store".to_owned()),
            ("Content-Security-Policy", statuspage::MODERN_CSP.to_owned()),
        ];
        headers.extend(
            statuspage::MODERN_HEADERS
                .iter()
                .map(|&(k, v)| (k, v.to_owned())),
        );
        let mut msg = http::response_head(200, &headers);
        if !head_only {
            msg.push_str(&html);
        }
        send_raw(fd, &msg);
        let _ = sock::set_nblock(fd, true);
        return 0;
    }
    let body = statuspage::render(&info, page);
    let _ = sock::set_nblock(fd, false);
    let mut rc = 0;
    if let Err(c) = send(fd, body.as_bytes()) {
        if c != EINTR {
            mperror!(c, "report_status: send");
            rc = 3;
        }
    }
    let _ = sock::set_nblock(fd, true);
    rc
}

fn process_command(cfg: &Config, s: &Socket, ctx: &mut ServerCtx) -> i32 {
    let fd = s.as_fd();
    let head = ctx.head_only && compat::modern();
    match ctx.rq.cmd.as_str() {
        "udp" | "rtp" => {
            if ctx.clfree > 0 {
                udp_relay(cfg, s, ctx)
            } else {
                send_error(
                    cfg,
                    fd,
                    503,
                    "client limit reached",
                    (503, "Client limit reached"),
                    head,
                );
                tmlog!("Client limit [{}] has been reached.\n", ctx.cl.len());
                0
            }
        }
        "status" => report_status(s, ctx, Page::Status, head),
        // UDPXY_ALLOW_RESTART=0 (opt-in hardening) answers /restart/ like an
        // unknown command, so no client can terminate all streams.
        "restart" if cfg.opt.allow_restart => {
            let _ = report_status(s, ctx, Page::Restart, head);
            if !head {
                stop_all_clients(ctx);
            }
            0
        }
        _ => {
            tmlog!(
                "Unrecognized command [{}] - ignoring.\n",
                log::sanitize(&ctx.rq.cmd)
            );
            send_error(
                cfg,
                fd,
                404,
                "unknown request",
                (400, "Unrecognized request"),
                head,
            );
            0
        }
    }
}

/// `udp_relay`: validate the address and start the relay process.
fn udp_relay(cfg: &Config, s: &Socket, ctx: &mut ServerCtx) -> i32 {
    let fd = s.as_fd();
    let head = ctx.head_only && compat::modern();
    let parsed = match rparse::parse_udprelay(&ctx.rq.param) {
        Ok(r) => r,
        Err(rc) => {
            tmlog!(
                "Error [{rc}] parsing parameters [{}]\n",
                log::sanitize(&ctx.rq.param)
            );
            send_error(
                cfg,
                fd,
                400,
                "invalid address",
                (400, "Invalid address"),
                head,
            );
            return rc;
        }
    };
    let src = if parsed.src_addr.is_empty() {
        Ipv4Addr::UNSPECIFIED
    } else {
        match cstr::inet_pton(&parsed.src_addr) {
            Some(a) => a,
            None => {
                tmlog!("Invalid  address: [{}]\n", log::sanitize(&parsed.src_addr));
                send_error(
                    cfg,
                    fd,
                    400,
                    "invalid source address",
                    (400, "Invalid address"),
                    head,
                );
                return 3;
            }
        }
    };
    let Some(group) = cstr::inet_pton(&parsed.mcast_addr) else {
        tmlog!("Invalid address: [{}]\n", log::sanitize(&parsed.mcast_addr));
        send_error(
            cfg,
            fd,
            400,
            "invalid multicast address",
            (400, "Invalid address"),
            head,
        );
        return 3;
    };
    if head {
        // HEAD: the stream exists and is answerable; no subscription, no fork.
        if !group.is_multicast() {
            send_error(
                cfg,
                fd,
                400,
                "not a multicast address",
                (400, "Invalid address"),
                true,
            );
            return 3;
        }
        send_raw(fd, &stream_head(cfg));
        return 0;
    }

    let peer = sock::peer_v4(s);
    let key = ChannelKey {
        rtp: ctx.rq.cmd == "rtp",
        group,
        port: parsed.port,
        src,
        ifaddr: ctx.mcast_inaddr,
    };
    let use_fanout = fanout::enabled();
    let id = ctx.next_client_id();
    if use_fanout {
        if peer.is_err() {
            return ctx.add_client(0, id, &parsed.mcast_addr, parsed.port, peer);
        }
        if let Some(ch) = ctx.channels.iter_mut().find(|c| c.open && c.key == key) {
            match fanout::send_client(&ch.ctl, id, fd) {
                Ok(()) => {
                    ch.clients += 1;
                    let pid = ch.pid;
                    return ctx.add_client(pid, id, &parsed.mcast_addr, parsed.port, peer);
                }
                Err(e) => {
                    // the relay keeps its clients; this one gets a new relay
                    mperror!(
                        sys::errno_of(&e),
                        "udp_relay: hand-over to relay [{}]",
                        ch.pid
                    );
                    ch.open = false;
                }
            }
        }
    }
    let o = &cfg.opt;
    let params = relay::Params {
        rtp: ctx.rq.cmd == "rtp",
        group,
        port: parsed.port,
        src,
        ifaddr: ctx.mcast_inaddr,
        log: !log::is_null(),
        verbose: o.is_verbose,
        tpstat: o.cl_tpstat,
        rbuf_len: o.rbuf_len,
        rbuf_msgs: o.rbuf_msgs,
        dhold_tmout: o.dhold_tmout,
        nice_incr: o.nice_incr,
        nice_from: rustix::process::getpriority_process(None).unwrap_or(0),
        mcast_refresh: o.mcast_refresh,
        footer: o.h200_ftr.clone(),
        client: id,
        fanout: use_fanout,
    };
    let started = if use_fanout {
        fanout::control_pair().and_then(|(srv, rel)| {
            let pid = relay::spawn(cfg, &rel, ctx.pipe_w.as_ref(), &params)?;
            drop(rel);
            fanout::send_client(&srv, id, fd)?;
            ctx.channels.push(Channel {
                key,
                pid,
                ctl: srv,
                clients: 1,
                open: true,
            });
            Ok(pid)
        })
    } else {
        relay::spawn(cfg, s, ctx.pipe_w.as_ref(), &params)
    };
    let pid = match started {
        Ok(pid) => pid,
        Err(e) => {
            // C registers a client with pid -1 when fork() fails and leaks the
            // slot; answer the request instead (hardening).
            mperror!(sys::errno_of(&e), "udp_relay: fork");
            send_error(
                cfg,
                fd,
                500,
                "cannot start relay",
                (500, "Service error"),
                false,
            );
            return 3;
        }
    };
    ctx.add_client(pid, id, &parsed.mcast_addr, parsed.port, peer)
}
