// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTTP/1.1 request line parsing and response heads (modern mode).
//!
//! udpxy only needs the request line: method, target and version. Header
//! fields are read (so the connection is drained before answering) but not
//! interpreted — `Range`, `Icy-MetaData`, `Connection: keep-alive` and the like
//! are ignored; every response closes the connection.

use crate::{appinfo, ctime};

/// Max bytes of a request (line + headers), as in the original (`DBUF_SZ`).
pub const MAX_REQUEST: usize = 2048;

/// Request method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`: headers only.
    Head,
    /// Any other method (answered with `405`).
    Other(String),
}

/// A parsed request line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLine {
    /// Request method.
    pub method: Method,
    /// Path without the leading `/` (what the original handed to
    /// `parse_param`): `udp/239.1.1.1:5000/?x`.
    pub path: Vec<u8>,
}

/// Why a request cannot be answered normally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Need more bytes (request line or header block not complete yet).
    Incomplete,
    /// Not an HTTP request line.
    BadRequest,
    /// Request exceeds [`MAX_REQUEST`] without completing the request line.
    TooLong,
}

/// End of the header block (`\r\n\r\n` or `\n\n`), if complete.
///
/// ```
/// use udpxy_core::http::headers_end;
/// assert_eq!(headers_end(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"), Some(27));
/// assert_eq!(headers_end(b"GET / HTTP/1.1\r\n"), None);
/// ```
pub fn headers_end(buf: &[u8]) -> Option<usize> {
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|p| p + 2);
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Parse the request line at the start of `buf`.
///
/// Accepts `METHOD SP target SP HTTP/1.x` with CRLF or LF, a missing version
/// (`GET /path`, HTTP/0.9 style) and absolute-form targets
/// (`http://host:port/path`).
///
/// # Errors
/// [`ParseError`] for a malformed line or one longer than [`MAX_REQUEST`].
///
/// ```
/// use udpxy_core::http::{parse_request_line, Method};
/// let rl = parse_request_line(b"HEAD http://box:4022/udp/239.1.1.1:5000/ HTTP/1.1\r\n").unwrap();
/// assert_eq!(rl.method, Method::Head);
/// assert_eq!(rl.path, b"udp/239.1.1.1:5000/");
/// assert!(parse_request_line(b"GET /status/ FOO/1\r\n").is_err());
/// ```
pub fn parse_request_line(buf: &[u8]) -> Result<RequestLine, ParseError> {
    let Some(eol) = buf.iter().position(|&c| c == b'\n') else {
        return Err(if buf.len() >= MAX_REQUEST {
            ParseError::TooLong
        } else {
            ParseError::Incomplete
        });
    };
    let mut line = &buf[..eol];
    if line.last() == Some(&b'\r') {
        line = &line[..line.len() - 1];
    }
    let mut parts = line.split(|&c| c == b' ').filter(|p| !p.is_empty());
    let method = parts.next().ok_or(ParseError::BadRequest)?;
    let target = parts.next().ok_or(ParseError::BadRequest)?;
    if let Some(version) = parts.next() {
        if !(version.starts_with(b"HTTP/1.") || version == b"HTTP/0.9") {
            return Err(ParseError::BadRequest);
        }
    }
    if parts.next().is_some() || !method.iter().all(|c| c.is_ascii_uppercase()) {
        return Err(ParseError::BadRequest);
    }
    let method = match method {
        b"GET" => Method::Get,
        b"HEAD" => Method::Head,
        m => {
            // Any other method gets 405, whatever its target (e.g. `OPTIONS *`).
            return Ok(RequestLine {
                method: Method::Other(String::from_utf8_lossy(m).into_owned()),
                path: Vec::new(),
            });
        }
    };
    let path = origin_path(target).ok_or(ParseError::BadRequest)?;
    if path.iter().any(|&c| c < 0x21 || c == 0x7f) {
        return Err(ParseError::BadRequest);
    }
    Ok(RequestLine {
        method,
        path: path.to_vec(),
    })
}

/// `/path` → `path`; `http://host[:port]/path` → `path`.
fn origin_path(target: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = target.strip_prefix(b"/") {
        return Some(rest);
    }
    let lower: Vec<u8> = target.iter().take(8).map(u8::to_ascii_lowercase).collect();
    let rest = if lower.starts_with(b"http://") {
        &target[7..]
    } else if lower.starts_with(b"https://") {
        &target[8..]
    } else {
        return None;
    };
    let slash = rest.iter().position(|&c| c == b'/')?;
    Some(&rest[slash + 1..])
}

/// Value of the `Server` header (no kernel details, unlike the original).
pub fn server_header() -> String {
    format!(
        "udpxy/{}-{}.{}",
        appinfo::VERSION,
        appinfo::BUILDNUM,
        appinfo::PATCH
    )
}

/// Response head: status line, `Server`, `Date`, `Connection: close`, the
/// given extra fields and an empty line.
pub fn response_head(code: u16, extra: &[(&str, String)]) -> String {
    let mut s = format!(
        "HTTP/1.1 {code} {}\r\nServer: {}\r\nDate: {}\r\n",
        reason(code),
        server_header(),
        ctime::http_date(ctime::now())
    );
    for (k, v) in extra {
        s.push_str(k);
        s.push_str(": ");
        s.push_str(v);
        s.push_str("\r\n");
    }
    s.push_str("Connection: close\r\n\r\n");
    s
}

/// Complete error response with a short plain-text body.
pub fn error_response(
    code: u16,
    detail: &str,
    extra: &[(&str, String)],
    head_only: bool,
) -> String {
    let body = format!("{code} {}: {detail}\n", reason(code));
    let mut fields: Vec<(&str, String)> = vec![
        ("Content-Type", "text/plain; charset=utf-8".to_owned()),
        ("Content-Length", body.len().to_string()),
        ("Cache-Control", "no-store".to_owned()),
    ];
    fields.extend(extra.iter().cloned());
    let mut s = response_head(code, &fields);
    if !head_only {
        s.push_str(&body);
    }
    s
}

/// Standard reason phrase.
pub fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        414 => "URI Too Long",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_lines() {
        let r = parse_request_line(b"GET /udp/239.1.1.1:5000/ HTTP/1.1\r\nHost: x\r\n\r\n");
        assert_eq!(
            r,
            Ok(RequestLine {
                method: Method::Get,
                path: b"udp/239.1.1.1:5000/".to_vec()
            })
        );
        assert_eq!(
            parse_request_line(b"HEAD http://h:4022/status/ HTTP/1.0\n\n")
                .map(|r| (r.method, r.path)),
            Ok((Method::Head, b"status/".to_vec()))
        );
        assert_eq!(
            parse_request_line(b"GET /status/\r\n").map(|r| r.path),
            Ok(b"status/".to_vec())
        );
        assert_eq!(parse_request_line(b"GET /sta"), Err(ParseError::Incomplete));
        assert_eq!(
            parse_request_line(b"GARBAGE\r\n\r\n"),
            Err(ParseError::BadRequest)
        );
        assert_eq!(
            parse_request_line(b"GET status HTTP/1.1\r\n"),
            Err(ParseError::BadRequest)
        );
        assert_eq!(
            parse_request_line(b"GET / SPDY/3\r\n"),
            Err(ParseError::BadRequest)
        );
        assert_eq!(
            parse_request_line(b"POST /status/ HTTP/1.1\r\n").map(|r| r.method),
            Ok(Method::Other("POST".into()))
        );
        assert_eq!(parse_request_line(&[b'a'; 3000]), Err(ParseError::TooLong));
    }

    #[test]
    fn heads() {
        let h = response_head(200, &[("Content-Type", "video/mp2t".into())]);
        assert!(h.starts_with("HTTP/1.1 200 OK\r\nServer: udpxy/1.0-25.2\r\nDate: "));
        assert!(h.ends_with("Content-Type: video/mp2t\r\nConnection: close\r\n\r\n"));
        let e = error_response(404, "unknown command", &[], false);
        assert!(e.contains("Content-Length: 31\r\n"));
        assert!(e.ends_with("\r\n\r\n404 Not Found: unknown command\n"));
        assert!(headers_end(b"GET / HTTP/1.1\r\nA: b\r\n\r\nxx") == Some(24));
    }
}
