//! Server loop (`sloop_p.c`) and request handling (`udpxy.c`): accept queue,
//! request parsing, status/restart pages, client reaping, and forking relays.

use super::ctx::ServerCtx;
use super::{relay, Config};
use crate::stream::no_fault;
use crate::sys::{self, Select, SigSet};
use socket2::Socket;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, RawFd};
use udpxy_core::rparse;
use udpxy_core::statuspage::{self, Page, ServerInfo};
use udpxy_core::{cstr, ctime, log, mperror, tmlog};
use udpxy_net::sock;

/// Size of the accepted-socket queue (`LQ_BACKLOG`).
const MAX_NASOCK: usize = 16;

/// An accepted connection waiting for its request (`tmfd_t`).
struct Accepted {
    sock: Socket,
    atime: i64,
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

    let lsock = match sock::setup_listener(ipaddr, port, o.lq_backlog) {
        Ok(s) => s,
        Err(rc) => {
            ctx.close_pipes();
            return rc;
        }
    };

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
    terminate_all_clients(&ctx);
    wait_children(&mut ctx, false);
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
            atime: ctime::now(),
        });
        naccepted += 1;
    }
    if naccepted >= nmax {
        tmlog!("Accept limit max=[{nmax}] reached, {naccepted} already accepted");
    }
}

fn tmout_requests(cfg: &Config, asock: &mut Vec<Accepted>) {
    let now = ctime::now();
    asock.retain(|a| a.atime + cfg.opt.ssel_tmout >= now);
}

fn process_requests(
    cfg: &Config,
    asock: &mut Vec<Accepted>,
    ready: &[RawFd],
    ctx: &mut ServerCtx,
    lsock: &Socket,
) {
    let now = ctime::now();
    let mut pending: Vec<Option<Accepted>> = std::mem::take(asock).into_iter().map(Some).collect();
    for i in 0..pending.len() {
        let Some(a) = pending[i].take() else { continue };
        let fd = a.sock.as_raw_fd();
        if !ready.contains(&fd) {
            if a.atime + cfg.opt.ssel_tmout < now {
                continue; // timed out: dropped (closed)
            }
            asock.push(a);
            continue;
        }
        if read_command(&a.sock, ctx) == 0 {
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

/// `read_command`: one `recv` of up to 2048 bytes, parsed into `ctx.rq`.
fn read_command(s: &Socket, ctx: &mut ServerCtx) -> i32 {
    let mut buf = [0u8; rparse::DBUF_SZ];
    let n = match sys::read(s.as_raw_fd(), &mut buf) {
        Ok(n) => n,
        Err(e) => {
            let c = e.raw_os_error().unwrap_or(0);
            if !no_fault(c) {
                mperror!(c, "read_command - recv ({c})");
            }
            return c;
        }
    };
    if n == 0 {
        tmlog!("read_command: client closed socket [{}]\n", s.as_raw_fd());
        return 1;
    }
    let request = match rparse::get_request(&buf[..n]) {
        Ok(r) => r,
        Err(rc) => return rc,
    };
    ctx.rq = rparse::Request::default();
    match rparse::parse_param(&request) {
        Ok(rq) => {
            ctx.rq = rq;
            0
        }
        Err(rc) => rc,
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
            terminate_all_clients(ctx);
            wait_children(ctx, false);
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
            mperror!(e.raw_os_error().unwrap_or(0), "udp_relay: fork");
            -1
        }
    };
    ctx.add_client(pid, &parsed.mcast_addr, parsed.port, sock::peer_v4(s))
}
