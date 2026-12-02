// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Options and defaults from `uopt.h`/`uopt.c`.

use crate::cstr;
use crate::util::{get_flagval, get_sizeval, get_timeval};

/// Smallest allowed `-c`.
pub const MIN_CLIENT_COUNT: i32 = 1;
/// Largest allowed `-c`.
pub const MAX_CLIENT_COUNT: i32 = 5000;
/// Default `-c`.
pub const DEFAULT_CLIENT_COUNT: i32 = 3;
/// Smallest allowed `-B` (bytes).
pub const MIN_MCACHE_LEN: isize = 4 * 1024;
/// Largest allowed `-B` (bytes).
pub const MAX_MCACHE_LEN: isize = 2048 * 1024;
/// Default `-B` (bytes).
pub const DEFAULT_CACHE_LEN: isize = 2 * 1024;
/// Default multicast refresh period (`-M`, 0 = off).
pub const DEFAULT_MCAST_REFRESH: u16 = 0;
/// Smallest multicast receive buffer requested (bytes).
pub const MIN_SOCKBUF_LEN: usize = 64 * 1024;
/// Default listen backlog.
pub const LQ_BACKLOG: i64 = 16;
/// Default receive and send timeout of a relay (seconds).
pub const RLY_SOCK_TIMEOUT: i64 = 5;
/// Default read/write timeout of server sockets (seconds; parsed, unused).
pub const SRVSOCK_TIMEOUT: i64 = 1;
/// Default time a connection may take to send its request (seconds).
pub const SSEL_TIMEOUT: i64 = 1;
/// Default maximum time to hold buffered data (`-H`, seconds).
pub const DHOLD_TIMEOUT: i64 = 1;
/// Size of `h200_ftr` in C (2048, NUL included).
const H200_FTR_LEN: usize = 2048;
/// Size of `cnt_type` in C (80, NUL included).
const CNT_TYPE_LEN: usize = 80;

/// `struct udpxy_opt`.
#[derive(Debug, Clone)]
pub struct UdpxyOpt {
    /// `-v`: verbose log.
    pub is_verbose: bool,
    /// `-S`: throughput statistics per client.
    pub cl_tpstat: bool,
    /// `-n`: nice value increment.
    pub nice_incr: i32,
    /// `-B`: buffer size for inbound multicast data (bytes).
    pub rbuf_len: isize,
    /// `-R`: maximum datagrams per batch (-1 = as many as fit).
    pub rbuf_msgs: i32,
    /// `-c`: maximum number of clients.
    pub max_clients: i32,
    /// `-M`: multicast refresh period (seconds, 0 = off).
    pub mcast_refresh: u16,
    /// `UDPXY_RCV_TMOUT`: seconds without multicast data before a relay ends.
    pub rcv_tmout: i64,
    /// `-H` / `UDPXY_DHOLD_TMOUT`: maximum seconds to hold buffered data.
    pub dhold_tmout: i64,
    /// `UDPXY_SREAD_TMOUT` (parsed, unused like in the original).
    pub sr_tmout: i64,
    /// `UDPXY_SWRITE_TMOUT` (parsed, unused like in the original).
    pub sw_tmout: i64,
    /// `UDPXY_SSEL_TMOUT`: seconds a connection may take to send its request.
    pub ssel_tmout: i64,
    /// `UDPXY_LQ_BACKLOG`: listen backlog.
    pub lq_backlog: i32,
    /// `UDPXY_SSOCKBUF_NOSYNC`: do not resize the multicast receive buffer.
    pub nosync_sbuf: bool,
    /// `UDPXY_DSOCKBUF_NOSYNC`: do not resize the client send buffer.
    pub nosync_dbuf: bool,
    /// Extra header line(s) for HTTP 200 (`UDPXY_HTTP200_FTR_LN` / `_FILE`).
    pub h200_ftr: String,
    /// Full header line, e.g. `Content-Type:application/octet-stream`.
    pub cnt_type: String,
    /// `UDPXY_TCP_NODELAY`: `TCP_NODELAY` on client sockets.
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
    /// `-v`: verbose log.
    pub is_verbose: bool,
    /// `-n`: nice value increment.
    pub nice_incr: i32,
    /// `-b`: start time (Unix seconds, 0 = now).
    pub bg_time: i64,
    /// `-e`: end time (Unix seconds, 0 = none).
    pub end_time: i64,
    /// `-M`: maximum file size in bytes (0 = unlimited).
    pub max_fsize: i64,
    /// `-B`: buffer size for inbound data (bytes).
    pub bufsize: isize,
    /// `-R`: maximum datagrams per batch.
    pub rbuf_msgs: i32,
    /// `-i`: multicast refresh period (seconds, 0 = off).
    pub mcast_refresh: u16,
    /// `-m`: multicast interface address.
    pub mcast_addr: String,
    /// `-c`: multicast group to record.
    pub rec_channel: String,
    /// `-c`: port of the group.
    pub rec_port: i32,
    /// `-s`: SSM source address.
    pub ssm_addr: String,
    /// `-u`: seconds between progress messages while waiting for `-b`.
    pub waitupd_sec: i32,
    /// `UDPXREC_SSOCKBUF_NOSYNC`: do not resize the receive buffer.
    pub nosync_sbuf: bool,
    /// `UDPXREC_DSOCKBUF_NOSYNC` (parsed for compatibility).
    pub nosync_dbuf: bool,
    /// `-p`: pidfile.
    pub pidfile: Option<String>,
    /// Destination file.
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
