// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTTP answers: errors, the stream head and the status page.

use super::*;

/// Send a complete response (blocking, all bytes); errors are only logged.
pub(crate) fn send_raw(fd: impl AsFd, msg: &str) {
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

/// Error answer: status code with a short plain-text body.
pub fn send_error(fd: impl AsFd, code: u16, detail: &str, head_only: bool) {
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

/// `200 OK` for a stream.
pub fn send_stream_ok(cfg: &Config, fd: impl AsFd) -> i32 {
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

/// `send(fd, buf, len, MSG_NOSIGNAL)` once (no retry, like C, where SIGPIPE
/// is ignored process-wide).
pub(crate) fn send(fd: impl AsFd, buf: &[u8]) -> Result<usize, i32> {
    rustix::net::send(fd, buf, rustix::net::SendFlags::NOSIGNAL).map_err(|e| e.raw_os_error())
}

pub(crate) fn report_status(s: &Socket, ctx: &ServerCtx, page: Page, head_only: bool) -> i32 {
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
    {
        let html = statuspage::render(&info, page);
        let mut headers = vec![
            ("Content-Type", "text/html; charset=utf-8".to_owned()),
            ("Content-Length", html.len().to_string()),
            ("Cache-Control", "no-store".to_owned()),
            ("Content-Security-Policy", statuspage::CSP.to_owned()),
        ];
        headers.extend(
            statuspage::SECURITY_HEADERS
                .iter()
                .map(|&(k, v)| (k, v.to_owned())),
        );
        let mut msg = http::response_head(200, &headers);
        if !head_only {
            msg.push_str(&html);
        }
        send_raw(fd, &msg);
        let _ = sock::set_nblock(fd, true);
    }
    0
}
