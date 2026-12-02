// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! `udpxy-healthcheck`: container health probe (new; not part of the original).
//!
//! Reads `UDPXY_OPTS` (or the command-line arguments, if given) with the same
//! `getopt` rules as udpxy, requests `/status/` from the configured listen
//! address and port, and exits 0 when the server answers `200`.

use crate::eprint_raw;
use crate::getopt::{Getopt, Opt};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;
use udpxy_net::ifaddr;

const TIMEOUT: Duration = Duration::from_secs(3);

pub fn main(args: &[OsString]) -> i32 {
    let mut argv: Vec<OsString> = vec![OsString::from("udpxy")];
    if args.len() > 1 {
        argv.extend(args[1..].iter().cloned());
    } else if let Some(opts) = std::env::var_os("UDPXY_OPTS") {
        argv.extend(
            opts.to_string_lossy()
                .split_whitespace()
                .map(OsString::from),
        );
    }
    let mut addr = Ipv4Addr::LOCALHOST;
    let mut port: Option<u16> = None;
    for o in Getopt::new(&argv, super::udpxy::OPTMASK) {
        match o {
            Opt::Flag('p', Some(p)) => port = p.parse().ok(),
            Opt::Flag('a', Some(a)) => {
                if let Some(ip) =
                    ifaddr::get_ipv4_address(&a).and_then(|s| s.parse::<Ipv4Addr>().ok())
                {
                    if !ip.is_unspecified() {
                        addr = ip;
                    }
                }
            }
            _ => {}
        }
    }
    let Some(port) = port else {
        eprint_raw("udpxy-healthcheck: no -p port in UDPXY_OPTS\n");
        return 1;
    };
    match probe(SocketAddrV4::new(addr, port)) {
        Ok(()) => 0,
        Err(e) => {
            eprint_raw(&format!("udpxy-healthcheck: {addr}:{port}: {e}\n"));
            1
        }
    }
}

fn probe(target: SocketAddrV4) -> Result<(), String> {
    let mut s = TcpStream::connect_timeout(&target.into(), TIMEOUT).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(TIMEOUT))
        .map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(TIMEOUT))
        .map_err(|e| e.to_string())?;
    s.write_all(b"GET /status/ HTTP/1.0\r\n\r\n")
        .map_err(|e| e.to_string())?;
    let mut head = [0u8; 12];
    let mut n = 0;
    while n < head.len() {
        match s.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(e.to_string()),
        }
    }
    // HTTP/1.1 (HTTP/1.0 accepted, e.g. from the original udpxy)
    if head[..n].starts_with(b"HTTP/1.0 200") || head[..n].starts_with(b"HTTP/1.1 200") {
        Ok(())
    } else {
        Err(format!(
            "unexpected answer {:?}",
            String::from_utf8_lossy(&head[..n])
        ))
    }
}
