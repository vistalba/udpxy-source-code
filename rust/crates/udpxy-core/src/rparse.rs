// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTTP request parsing from `rparse.c`: `get_request`, `parse_param`,
//! `parse_udprelay`. Limits and error codes match the original.

use crate::cstr;

/// Max command length (`MAX_CMD_LEN`).
pub const MAX_CMD_LEN: usize = 31;
/// Max parameter length (`MAX_PARAM_LEN`).
pub const MAX_PARAM_LEN: usize = 79;
/// Max tail length (`MAX_TAIL_LEN`).
pub const MAX_TAIL_LEN: usize = 255;
/// Size of the request buffer in `read_command` (`RBUF_SZ`).
pub const RBUF_SZ: usize = 512;
/// Max bytes read for one HTTP request (`DBUF_SZ`).
pub const DBUF_SZ: usize = 2048;

/// A parsed request: `cmd/param?tail`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    pub cmd: String,
    pub param: String,
    /// Starts with `?` when present.
    pub tail: String,
}

/// `get_request`: find `GET /` in the received bytes and return what follows up
/// to the next space. Errors: 1 = no `GET /`, 2 = nothing after it, 3 = no space
/// / too long.
pub fn get_request(src: &[u8]) -> Result<Vec<u8>, i32> {
    const HEAD: &[u8] = b"GET /";
    // C runs strstr on the buffer: it stops at the first NUL.
    let s = cstr::c_str(src);
    let srclen = src.len();
    let pos = s.windows(HEAD.len()).position(|w| w == HEAD).ok_or(1)?;
    let p = pos + HEAD.len();
    // EOD = src + srclen - 1; `p >= EOD` → no request
    if srclen == 0 || p >= srclen - 1 {
        return Err(2);
    }
    let rest = &s[p..];
    let n = rest.iter().position(|&c| c == b' ').ok_or(3)?;
    if p + n > srclen - 1 || n >= RBUF_SZ {
        return Err(3);
    }
    Ok(rest[..n].to_vec())
}

/// `EOVERFLOW` as returned by `parse_param`.
pub const EOVERFLOW: i32 = 75;
/// `EINVAL` (Linux).
pub const EINVAL: i32 = 22;

/// `parse_param`: split `[/]cmd[/param[?tail]]`.
pub fn parse_param(s: &[u8]) -> Result<Request, i32> {
    let slen = s.len();
    let mut rq = Request::default();
    if slen == 0 {
        return Ok(rq);
    }
    let mut i = usize::from(s[0] == b'/');
    let start = i;
    while i < slen && s[i] != 0 && s[i] != b'/' {
        if i - start > MAX_CMD_LEN {
            return Err(EOVERFLOW);
        }
        i += 1;
    }
    if i - start > MAX_CMD_LEN {
        return Err(EOVERFLOW);
    }
    rq.cmd = String::from_utf8_lossy(&s[start..i]).into_owned();
    if i < slen && s[i] == b'/' {
        i += 1;
    }
    if i >= slen {
        return Ok(rq);
    }
    let rest = cstr::c_str(&s[i..]);
    let n = rest.iter().position(|&c| c == b'?').unwrap_or(rest.len());
    if n > MAX_PARAM_LEN {
        return Err(EOVERFLOW);
    }
    rq.param = String::from_utf8_lossy(&rest[..n]).into_owned();
    i += n;
    if i >= slen {
        return Ok(rq);
    }
    let tail = cstr::c_str(&s[i..]);
    let tail = &tail[..tail.len().min(MAX_TAIL_LEN)];
    rq.tail = String::from_utf8_lossy(tail).into_owned();
    Ok(rq)
}

/// Result of [`parse_udprelay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relay {
    /// SSM source (empty: none).
    pub src_addr: String,
    pub mcast_addr: String,
    pub port: u16,
}

/// Size of the address buffers (`IPADDR_STR_SIZE`).
pub const IPADDR_STR_SIZE: usize = 16;

/// `parse_udprelay`: `[src@]addr<sep>port` with `sep` one of `:%~+-^`.
/// Errors: 1 = no address/separator, 3 = bad port, `-EINVAL` = source too long.
pub fn parse_udprelay(param: &str) -> Result<Relay, i32> {
    const SEP: &[u8] = b":%~+-^";
    const MAX_PORT: i32 = 65535;
    // `optlen` is sizeof(rq.param) in the caller.
    let mut optlen: isize = (MAX_PARAM_LEN + 1) as isize;
    let mut s = cstr::c_str(param.as_bytes());
    let mut src_addr = String::new();
    let modern = crate::compat::modern();
    if let Some(at) = s.iter().position(|&c| c == b'@') {
        if at >= IPADDR_STR_SIZE || (modern && at == 0) {
            // modern: an empty SSM source is an error (issue A3)
            return Err(-EINVAL);
        }
        src_addr = String::from_utf8_lossy(&s[..at]).into_owned();
        s = &s[at + 1..];
        optlen -= at as isize + 1;
    }
    let n = s.iter().position(|c| SEP.contains(c)).unwrap_or(s.len());
    if n == 0 || n as isize >= optlen {
        return Err(1);
    }
    if modern && n >= IPADDR_STR_SIZE {
        // modern: no silent truncation of the group address (B10)
        return Err(1);
    }
    let addr = &s[..n.min(IPADDR_STR_SIZE - 1)];
    let pval = cstr::atoi(s.get(n + 1..).unwrap_or(&[]));
    // modern: port 65535 is valid (B10)
    let max_ok = if modern { MAX_PORT } else { MAX_PORT - 1 };
    if pval <= 0 || pval > max_ok {
        return Err(3);
    }
    Ok(Relay {
        src_addr,
        mcast_addr: String::from_utf8_lossy(addr).into_owned(),
        // INFALLIBLE: 0 < pval < 65535
        port: u16::try_from(pval).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_line() {
        assert_eq!(
            get_request(b"GET /udp/1.2.3.4:5/ HTTP/1.1\r\n\r\n"),
            Ok(b"udp/1.2.3.4:5/".to_vec())
        );
        assert_eq!(get_request(b"POST /x HTTP/1.1"), Err(1));
        assert_eq!(get_request(b"GET /status/"), Err(3));
        assert_eq!(get_request(b"GET /"), Err(2));
        assert_eq!(get_request(b"GET / "), Err(2));
        assert_eq!(get_request(b"GET /a "), Ok(b"a".to_vec()));
        assert_eq!(get_request(b"X GET /a b"), Ok(b"a".to_vec()));
    }

    #[test]
    fn params() {
        let r = parse_param(b"udp/239.1.1.1:5000/?a=b").ok();
        assert_eq!(
            r,
            Some(Request {
                cmd: "udp".into(),
                param: "239.1.1.1:5000/".into(),
                tail: "?a=b".into()
            })
        );
        assert_eq!(parse_param(b"status").map(|r| r.cmd), Ok("status".into()));
        assert_eq!(parse_param(b"").map(|r| r.cmd), Ok(String::new()));
        assert_eq!(parse_param(&[b'a'; 31]).map(|r| r.cmd.len()), Ok(31));
        assert_eq!(parse_param(&[b'a'; 32]), Err(EOVERFLOW));
        let long = format!("udp/{}", "1".repeat(80));
        assert_eq!(parse_param(long.as_bytes()), Err(EOVERFLOW));
        let ok = format!("udp/{}", "1".repeat(79));
        assert!(parse_param(ok.as_bytes()).is_ok());
        let t = format!("status/?{}", "t".repeat(300));
        assert_eq!(parse_param(t.as_bytes()).map(|r| r.tail.len()), Ok(255));
    }

    #[test]
    fn udprelay_legacy() {
        crate::compat::with_legacy(true, || {
            let r = parse_udprelay("239.1.1.1:5000/");
            assert_eq!(
                r,
                Ok(Relay {
                    src_addr: String::new(),
                    mcast_addr: "239.1.1.1".into(),
                    port: 5000
                })
            );
            assert_eq!(
                parse_udprelay("1.2.3.4@239.1.1.1%5000").map(|r| r.src_addr),
                Ok("1.2.3.4".into())
            );
            assert_eq!(parse_udprelay("239.1.1.1/"), Err(3));
            assert_eq!(parse_udprelay(""), Err(1));
            assert_eq!(parse_udprelay("239.1.1.1:0"), Err(3));
            assert_eq!(parse_udprelay("239.1.1.1:65535"), Err(3));
            assert_eq!(parse_udprelay("239.1.1.1:65534").map(|r| r.port), Ok(65534));
            assert_eq!(parse_udprelay("1234567890123456@1.1.1.1:5"), Err(-EINVAL));
            assert_eq!(
                parse_udprelay("239.100.100.1001:5").map(|r| r.mcast_addr),
                Ok("239.100.100.100".into())
            );
        });
    }

    #[test]
    fn udprelay_modern() {
        crate::compat::with_legacy(false, || {
            assert_eq!(parse_udprelay("239.1.1.1:65535").map(|r| r.port), Ok(65535));
            assert_eq!(parse_udprelay("@239.1.1.1:5000"), Err(-EINVAL));
            assert_eq!(parse_udprelay("239.100.100.1001:5"), Err(1));
            assert_eq!(parse_udprelay("239.1.1.1:5000/").map(|r| r.port), Ok(5000));
        });
    }
}
