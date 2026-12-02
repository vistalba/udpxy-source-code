// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Options and defaults from `uopt.h`/`uopt.c`.

use crate::cstr;
use crate::util::{get_flagval, get_sizeval, get_timeval};

pub const MIN_CLIENT_COUNT: i32 = 1;
pub const MAX_CLIENT_COUNT: i32 = 5000;
pub const DEFAULT_CLIENT_COUNT: i32 = 3;
pub const MIN_MCACHE_LEN: isize = 4 * 1024;
pub const MAX_MCACHE_LEN: isize = 2048 * 1024;
pub const DEFAULT_CACHE_LEN: isize = 2 * 1024;
pub const DEFAULT_MCAST_REFRESH: u16 = 0;
pub const MIN_SOCKBUF_LEN: usize = 64 * 1024;
pub const LQ_BACKLOG: i64 = 16;
pub const RCV_LWMARK: i64 = 0;
pub const RLY_SOCK_TIMEOUT: i64 = 5;
pub const SRVSOCK_TIMEOUT: i64 = 1;
pub const SSEL_TIMEOUT: i64 = 1;
pub const DHOLD_TIMEOUT: i64 = 1;
/// Size of `h200_ftr` in C (2048, NUL included).
const H200_FTR_LEN: usize = 2048;
/// Size of `cnt_type` in C (80, NUL included).
const CNT_TYPE_LEN: usize = 80;

/// `struct udpxy_opt`.
#[derive(Debug, Clone)]
pub struct UdpxyOpt {
    pub is_verbose: bool,
    pub cl_tpstat: bool,
    pub nice_incr: i32,
    pub rbuf_len: isize,
    pub rbuf_msgs: i32,
    pub max_clients: i32,
    pub mcast_refresh: u16,
    pub rcv_tmout: i64,
    pub dhold_tmout: i64,
    pub sr_tmout: i64,
    pub sw_tmout: i64,
    pub ssel_tmout: i64,
    pub lq_backlog: i32,
    pub rcv_lwmark: i32,
    pub nosync_sbuf: bool,
    pub nosync_dbuf: bool,
    /// Extra header line(s) for HTTP 200 (`UDPXY_HTTP200_FTR_LN` / `_FILE`).
    pub h200_ftr: String,
    /// Full header line, e.g. `Content-Type:application/octet-stream`.
    pub cnt_type: String,
    pub tcp_nodelay: bool,
    /// Hardening (not in C): `UDPXY_ALLOW_RESTART=0` disables `/restart/`.
    pub allow_restart: bool,
}

impl UdpxyOpt {
    /// `init_uopt`: defaults plus environment. The flag is false when the
    /// footer file could not be read (C returns -1 but keeps the values).
    pub fn from_env() -> (Self, bool) {
        let (ftr, ftr_ok) = read_http_footer();
        (Self::from_env_with_footer(ftr), ftr_ok)
    }

    /// Like [`UdpxyOpt::from_env`], with the HTTP 200 footer given (a relay
    /// process gets it from the server instead of reading the file again).
    pub fn from_env_with_footer(ftr: String) -> Self {
        UdpxyOpt {
            is_verbose: false,
            cl_tpstat: false,
            nice_incr: 0,
            rbuf_len: DEFAULT_CACHE_LEN,
            rbuf_msgs: 1,
            max_clients: DEFAULT_CLIENT_COUNT,
            mcast_refresh: DEFAULT_MCAST_REFRESH,
            rcv_tmout: get_timeval("UDPXY_RCV_TMOUT", RLY_SOCK_TIMEOUT),
            dhold_tmout: get_timeval("UDPXY_DHOLD_TMOUT", DHOLD_TIMEOUT),
            sr_tmout: get_timeval("UDPXY_SREAD_TMOUT", SRVSOCK_TIMEOUT),
            sw_tmout: get_timeval("UDPXY_SWRITE_TMOUT", SRVSOCK_TIMEOUT),
            ssel_tmout: get_timeval("UDPXY_SSEL_TMOUT", SSEL_TIMEOUT),
            lq_backlog: get_sizeval("UDPXY_LQ_BACKLOG", LQ_BACKLOG) as i32,
            rcv_lwmark: get_sizeval("UDPXY_RCV_LWMARK", RCV_LWMARK) as i32,
            nosync_sbuf: (get_flagval("UDPXY_SSOCKBUF_NOSYNC", 0) as u16) != 0,
            nosync_dbuf: (get_flagval("UDPXY_DSOCKBUF_NOSYNC", 0) as u16) != 0,
            h200_ftr: ftr,
            cnt_type: content_type(),
            tcp_nodelay: (get_flagval("UDPXY_TCP_NODELAY", 1) as u16) != 0,
            allow_restart: get_flagval("UDPXY_ALLOW_RESTART", 1) != 0,
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

/// `read_http_footer`: one line from `UDPXY_HTTP200_FTR_LN`, else the contents
/// of `UDPXY_HTTP200_FTR_FILE` (max 2047 bytes, up to the first NUL).
fn read_http_footer() -> (String, bool) {
    if let Some(ln) = env("UDPXY_HTTP200_FTR_LN") {
        return (cstr::truncate(&ln, H200_FTR_LEN - 1), true);
    }
    let Some(path) = env("UDPXY_HTTP200_FTR_FILE") else {
        return (String::new(), true);
    };
    match std::fs::read(&path) {
        Ok(mut data) => {
            data.truncate(H200_FTR_LEN - 1);
            let text = cstr::c_str(&data);
            (String::from_utf8_lossy(text).into_owned(), true)
        }
        Err(e) => {
            // txtf_read reports through mperror(stderr, …): syslog + stderr.
            let errno = e.raw_os_error().unwrap_or(0);
            let msg = format!("txtf_read open {path}: {}", cstr::strerror(errno));
            crate::log::syslog(crate::log::LOG_ERR | crate::log::LOG_LOCAL0, &msg);
            let _ = std::io::Write::write_all(&mut std::io::stderr(), stamp(&msg).as_bytes());
            (String::new(), false)
        }
    }
}

fn stamp(msg: &str) -> String {
    let (s, us) = crate::ctime::now_tv();
    format!(
        "{}\t{}\t{msg}\n",
        crate::ctime::tvstamp(s, us),
        std::process::id()
    )
}

/// `get_content_type`.
fn content_type() -> String {
    match env("UDPXY_CONTENT_TYPE") {
        Some(v) if !v.is_empty() => cstr::truncate(&format!("Content-Type:{v}"), CNT_TYPE_LEN - 2),
        _ => "Content-Type:application/octet-stream".to_owned(),
    }
}

/// `struct udpxrec_opt`.
#[derive(Debug, Clone)]
pub struct UdpxrecOpt {
    pub is_verbose: bool,
    pub nice_incr: i32,
    pub bg_time: i64,
    pub end_time: i64,
    pub max_fsize: i64,
    pub bufsize: isize,
    pub rbuf_msgs: i32,
    pub mcast_refresh: u16,
    pub mcast_addr: String,
    pub rec_channel: String,
    pub rec_port: i32,
    pub ssm_addr: String,
    pub waitupd_sec: i32,
    pub nosync_sbuf: bool,
    pub nosync_dbuf: bool,
    pub pidfile: Option<String>,
    pub dstfile: Option<String>,
}

impl UdpxrecOpt {
    /// `init_recopt`.
    pub fn from_env() -> Self {
        UdpxrecOpt {
            is_verbose: false,
            nice_incr: 0,
            bg_time: 0,
            end_time: 0,
            max_fsize: 0,
            bufsize: DEFAULT_CACHE_LEN,
            rbuf_msgs: 1,
            mcast_refresh: DEFAULT_MCAST_REFRESH,
            mcast_addr: String::new(),
            rec_channel: String::new(),
            rec_port: 0,
            ssm_addr: String::new(),
            waitupd_sec: -1,
            nosync_sbuf: get_flagval("UDPXY_SSOCKBUF_NOSYNC", 0) as u16 != 0,
            nosync_dbuf: get_flagval("UDPXY_DSOCKBUF_NOSYNC", 0) as u16 != 0,
            pidfile: None,
            dstfile: None,
        }
    }
}

/// `calc_buf_settings`: (messages per batch, minimal socket receive buffer).
pub fn calc_buf_settings(rbuf_msgs: i32, rbuf_len: isize, env_sockbuf: &str) -> (isize, usize) {
    const MTU: isize = crate::dstream::ETHERNET_MTU as isize;
    let nmsgs: isize = if rbuf_msgs > 0 {
        rbuf_msgs as isize
    } else {
        (rbuf_len as i32 / MTU as i32) as isize
    };
    let mut max_buf_used = if rbuf_msgs > 0 {
        nmsgs.wrapping_mul(MTU)
    } else {
        rbuf_len
    };
    if max_buf_used > rbuf_len {
        max_buf_used = rbuf_len;
    }
    let max_used = usize::try_from(max_buf_used).unwrap_or(0);
    let env_len = get_sizeval(env_sockbuf, 0);
    let mut buflen = if env_len > 0 {
        usize::try_from(env_len).unwrap_or(usize::MAX)
    } else {
        max_used
    };
    if buflen < MIN_SOCKBUF_LEN {
        buflen = MIN_SOCKBUF_LEN;
    }
    if buflen < max_used {
        buflen = max_used;
    }
    (nmsgs, buflen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buf_settings() {
        assert_eq!(calc_buf_settings(1, 2048, "UDPXY_TEST_UNSET_X"), (1, 65536));
        assert_eq!(
            calc_buf_settings(-1, 2048, "UDPXY_TEST_UNSET_X"),
            (1, 65536)
        );
        assert_eq!(
            calc_buf_settings(5, 65536, "UDPXY_TEST_UNSET_X"),
            (5, 65536)
        );
        assert_eq!(
            calc_buf_settings(-1, 1 << 20, "UDPXY_TEST_UNSET_X"),
            (699, 1 << 20)
        );
    }
}
