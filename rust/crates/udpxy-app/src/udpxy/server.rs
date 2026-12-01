//! Server loop (`sloop_p.c`) and request handling (`udpxy.c`): accept queue,
//! request parsing, status/restart pages, client reaping, and forking relays.

use super::ctx::ServerCtx;
use super::{relay, Config};
use crate::stream::no_fault;
use crate::sys::{self, Select, SigSet};
use socket2::Socket;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};
use udpxy_core::rparse;
use udpxy_core::statuspage::{self, Page, ServerInfo};
use udpxy_core::{cstr, ctime, log, mperror, tmlog};
use udpxy_net::sock;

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
        mperror!(sys::errno(), "srv_loop: inet_aton");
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
        sys::raise_cap(sys::CAP_NET_BIND_SERVICE);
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
        &[sys::CAP_SYS_NICE]
    } else {
        &[]
    });

    let bset = SigSet::of(&[libc::SIGINT, libc::SIGQUIT, libc::SIGCHLD, libc::SIGTERM]);
    let oset = match sys::sigprocmask(libc::SIG_BLOCK, &bset) {
        Ok(s) => s,
        Err(_) => SigSet::of(&[]),
    };
    tmlog!("Entering server loop [pselect(2)]\n");

    let mut asock: Vec<Accepted> = Vec::with_capacity(MAX_NASOCK);
    let mut rc = 0;
    let lfd = lsock.as_raw_fd();
    loop {
        let mut fds: Vec<RawFd> = Vec::with_capacity(2 + asock.len());
        fds.push(lfd);
        fds.push(ctx.cpipe[0]);
        fds.extend(asock.iter().map(|a| a.sock.as_raw_fd()));
        let tmout = (!asock.is_empty() && o.ssel_tmout > 0).then_some(o.ssel_tmout);
        let res = sys::pselect_read(&fds, tmout, &oset);
        if sys::must_quit() {
            tmlog!("Must quit now\n");
            rc = 0;
            break;
        }
        wait_children(&mut ctx, true);
        let ready = match res {
            Select::Interrupted => continue,
            Select::Error(e) => {
                mperror!(e, "srv_loop: pselect");
                break;
            }
            Select::Timeout => {
                tmout_requests(cfg, &mut asock);
                continue;
            }
            Select::Ready(r) => r,
        };
        let mut nrdy = ready.len();
        if ready.contains(&ctx.cpipe[0]) {
            ctx.tpstat_read();
            nrdy -= 1;
            if nrdy == 0 {
                continue;
            }
        }
        let lready = ready.contains(&lfd);
        if !asock.is_empty() && nrdy > usize::from(lready) {
            process_requests(cfg, &mut asock, &ready, &mut ctx, &lsock);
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
    tmlog!("Exited server loop [pselect(2)]\n");
    drop(asock);
    sys::sigsetmask(&oset);
    wait_children(&mut ctx, true);
    stop_all_clients(&mut ctx);
    drop(lsock);
    ctx.close_pipes();
    tmlog!("Server exits with rc=[{rc}]\n");
    rc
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
                if e != libc::ECHILD {
                    mperror!(e, "wait_children: waitpid");
                }
                break;
            }
        }
    }
}

/// Grace period for relays to exit after SIGQUIT before they are killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Stop every relay and reap it: SIGQUIT, wait up to [`STOP_GRACE`], then
/// SIGKILL. Unlike C's `wait_all` (which returns at once when no SIGCHLD is
/// pending, LIKELY_ISSUES B12), the client table is accurate afterwards and no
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
                if e != libc::ECHILD {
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
                    let _ = sys::kill(c.pid, libc::SIGKILL);
                }
            }
            killed = true;
        } else if !killed {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    sys::CHILD_EXIT.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// `terminate_all_clients`: SIGQUIT every relay.
pub fn terminate_all_clients(ctx: &ServerCtx) {
    for c in &ctx.cl {
        if c.pid > 0 {
            if let Err(e) = sys::kill(c.pid, libc::SIGQUIT) {
                if e != libc::ESRCH {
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
        let (s, _) = match lsock.accept() {
            Ok(x) => x,
            Err(e) => {
                let c = e.raw_os_error().unwrap_or(0);
                if c == libc::EWOULDBLOCK || c == libc::EAGAIN {
                    break;
                }
                if c == libc::ECONNABORTED || c == libc::ECONNRESET || c == libc::EPROTO {
                    continue;
                }
                mperror!(c, "accept_requests: accept");
                break;
            }
        };
        let fd = s.as_raw_fd();
        if sock::set_nblock(fd, true).is_err() {
            continue;
        }
        if cfg.opt.rcv_lwmark > 0 {
            if let Err(e) =
                sock::setsockopt_int(fd, libc::SOL_SOCKET, libc::SO_RCVLOWAT, cfg.opt.rcv_lwmark)
            {
                mperror!(
                    e.raw_os_error().unwrap_or(0),
                    "accept_requests: setsockopt SO_RCVLOWAT [{}]",
                    cfg.opt.rcv_lwmark
                );
                continue;
            }
        }
        if cfg.opt.tcp_nodelay {
            if let Err(e) = s.set_tcp_nodelay(true) {
                mperror!(
                    e.raw_os_error().unwrap_or(0),
                    "accept_requests setsockopt TCP_NODELAY"
                );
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

fn process_requests(
    cfg: &Config,
    asock: &mut Vec<Accepted>,
    ready: &[RawFd],
    ctx: &mut ServerCtx,
    lsock: &Socket,
) {
    let mut pending: Vec<Option<Accepted>> = std::mem::take(asock).into_iter().map(Some).collect();
    for i in 0..pending.len() {
        let Some(a) = pending[i].take() else { continue };
        let fd = a.sock.as_raw_fd();
        if !ready.contains(&fd) {
            if a.timed_out(cfg.opt.ssel_tmout) {
                continue; // timed out: dropped (closed)
            }
            asock.push(a);
            continue;
        }
        let mut a = a;
        match read_command(&mut a, ctx) {
            ReadCmd::Pending => {
                if !a.timed_out(cfg.opt.ssel_tmout) {
                    asock.push(a);
                }
                continue;
            }
            ReadCmd::Done(rc) if rc != 0 => continue,
            ReadCmd::Done(_) => {}
        }
        {
            // Connections of other clients that are still open here; a relay
            // child closes its copies of them (LIKELY_ISSUES B17, hardened).
            let others: Vec<RawFd> = asock
                .iter()
                .map(|o| o.sock.as_raw_fd())
                .chain(
                    pending[i + 1..]
                        .iter()
                        .flatten()
                        .map(|o| o.sock.as_raw_fd()),
                )
                .collect();
            let _ = process_command(cfg, &a.sock, ctx, lsock, &others);
        }
        // served: the socket is closed here (the relay child keeps its copy)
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
    let n = match sys::read(a.sock.as_raw_fd(), &mut chunk[..room]) {
        Ok(n) => n,
        Err(e) => {
            let c = e.raw_os_error().unwrap_or(0);
            if c == libc::EAGAIN || c == libc::EINTR {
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

/// `send_http_response`.
pub fn send_http_response(cfg: &Config, fd: RawFd, code: u16, reason: &str) -> i32 {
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
            tmlog!("Sent HTTP response code=[{code}], reason=[{reason}] to socket=[{fd}]\n{msg}\n");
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

/// `send(fd, buf, len, 0)` once (no retry, like C).
fn send(fd: RawFd, buf: &[u8]) -> Result<usize, i32> {
    // SAFETY: buf is valid for buf.len() bytes; MSG_NOSIGNAL is not used because
    // SIGPIPE is ignored process-wide, exactly like the original.
    let n = unsafe { libc::send(fd, buf.as_ptr().cast(), buf.len(), 0) };
    usize::try_from(n).map_err(|_| sys::errno())
}

fn report_status(s: &Socket, ctx: &ServerCtx, page: Page) -> i32 {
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
    let body = statuspage::render(&info, page);
    let fd = s.as_raw_fd();
    let _ = sock::set_nblock(fd, false);
    let mut rc = 0;
    if let Err(c) = send(fd, body.as_bytes()) {
        if c != libc::EINTR {
            mperror!(c, "report_status: send");
            rc = 3;
        }
    }
    let _ = sock::set_nblock(fd, true);
    rc
}

fn process_command(
    cfg: &Config,
    s: &Socket,
    ctx: &mut ServerCtx,
    lsock: &Socket,
    others: &[RawFd],
) -> i32 {
    let fd = s.as_raw_fd();
    match ctx.rq.cmd.as_str() {
        "udp" | "rtp" => {
            if ctx.clfree > 0 {
                udp_relay(cfg, s, ctx, lsock, others)
            } else {
                send_http_response(cfg, fd, 503, "Client limit reached");
                tmlog!("Client limit [{}] has been reached.\n", ctx.cl.len());
                0
            }
        }
        "status" => report_status(s, ctx, Page::Status),
        // UDPXY_ALLOW_RESTART=0 (opt-in hardening) answers /restart/ like an
        // unknown command, so no client can terminate all streams.
        "restart" if cfg.opt.allow_restart => {
            let _ = report_status(s, ctx, Page::Restart);
            stop_all_clients(ctx);
            0
        }
        _ => {
            tmlog!(
                "Unrecognized command [{}] - ignoring.\n",
                log::sanitize(&ctx.rq.cmd)
            );
            send_http_response(cfg, fd, 400, "Unrecognized request");
            0
        }
    }
}

/// `udp_relay`: validate the address, fork, and run the relay in the child.
fn udp_relay(
    cfg: &Config,
    s: &Socket,
    ctx: &mut ServerCtx,
    lsock: &Socket,
    others: &[RawFd],
) -> i32 {
    let fd = s.as_raw_fd();
    let parsed = match rparse::parse_udprelay(&ctx.rq.param) {
        Ok(r) => r,
        Err(rc) => {
            tmlog!(
                "Error [{rc}] parsing parameters [{}]\n",
                log::sanitize(&ctx.rq.param)
            );
            send_http_response(cfg, fd, 400, "Invalid address");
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
                send_http_response(cfg, fd, 400, "Invalid address");
                return 3;
            }
        }
    };
    let Some(group) = cstr::inet_pton(&parsed.mcast_addr) else {
        tmlog!("Invalid address: [{}]\n", log::sanitize(&parsed.mcast_addr));
        send_http_response(cfg, fd, 400, "Invalid address");
        return 3;
    };

    let pid = match sys::fork() {
        Ok(None) => {
            // child: never returns. Unlike C, it closes its copies of the other
            // clients' connections (LIKELY_ISSUES B17).
            for &fd in others {
                let _ = sys::close(fd);
            }
            relay::run_child(cfg, s, ctx, lsock.as_raw_fd(), group, parsed.port, src)
        }
        Ok(Some(pid)) => pid,
        Err(e) => {
            // C treats fork() == -1 like a parent with pid -1.
            // C registers a client with pid -1 here and leaks the slot;
            // answer the request instead (hardening).
            mperror!(e.raw_os_error().unwrap_or(0), "udp_relay: fork");
            send_http_response(cfg, fd, 500, "Service error");
            return 3;
        }
    };
    ctx.add_client(pid, &parsed.mcast_addr, parsed.port, sock::peer_v4(s))
}
