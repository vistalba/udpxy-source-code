// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Accepting connections and reading requests (the original's\n`accept_requests`, `read_command`).

use super::*;

pub(crate) const MAX_NASOCK: usize = 16;

/// An accepted connection waiting for its request (`tmfd_t`).
pub(crate) struct Accepted {
    pub(crate) sock: Socket,
    /// Accept time (monotonic).
    pub(crate) atime: Instant,
    /// Request bytes received so far (a request may arrive in pieces).
    pub(crate) buf: Vec<u8>,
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
pub(crate) enum ReadCmd {
    /// More bytes are needed for a complete request line.
    Pending,
    /// Parsed into `ctx.rq` (0) or failed with the original's error code.
    Done(i32),
}

pub(crate) fn accept_requests(cfg: &Config, lsock: &Socket, asock: &mut Vec<Accepted>) {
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

pub(crate) fn tmout_requests(cfg: &Config, asock: &mut Vec<Accepted>) {
    asock.retain(|a| {
        let keep = !a.timed_out(cfg.opt.ssel_tmout);
        if !keep {
            answer_timeout(a);
        }
        keep
    });
}

/// A connection timed out before its request was complete: `408` if anything
/// was received (closed silently otherwise, e.g. a bare TCP probe).
pub(crate) fn answer_timeout(a: &Accepted) {
    if !a.buf.is_empty() {
        send_raw(
            &a.sock,
            &http::error_response(408, "request incomplete", &[], false),
        );
    }
}

pub(crate) fn process_requests(
    cfg: &Config,
    asock: &mut Vec<Accepted>,
    ready: &[RawFd],
    ctx: &mut ServerCtx,
) {
    for mut a in std::mem::take(asock) {
        if !ready.contains(&a.sock.as_raw_fd()) {
            if a.timed_out(cfg.opt.ssel_tmout) {
                answer_timeout(&a);
            } else {
                asock.push(a);
            }
            continue;
        }
        match read_command(&mut a, ctx) {
            ReadCmd::Pending => {
                if a.timed_out(cfg.opt.ssel_tmout) {
                    answer_timeout(&a);
                } else {
                    asock.push(a);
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
pub(crate) fn read_command(a: &mut Accepted, ctx: &mut ServerCtx) -> ReadCmd {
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
    read_command_modern(a, ctx, n == 0)
}

/// Modern request handling: wait for the complete header block (so the
/// connection is drained before the answer), parse the request line strictly
/// at the start, and answer every error.
pub(crate) fn read_command_modern(a: &mut Accepted, ctx: &mut ServerCtx, eof: bool) -> ReadCmd {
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
