// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Remove run-dependent noise (PIDs, ports, timestamps, uname) from recorded output.

use regex::Regex;
use std::sync::OnceLock;

struct Rules {
    uname: Regex,
    asctime: Regex,
    srv_pid: Regex,
    client_row: Regex,
    tput: Regex,
    logstamp: Regex,
    httpdate: Regex,
    clen: Regex,
    modern_pid: Regex,
    modern_peer: Regex,
    mbit: Regex,
}

fn rules() -> Result<&'static Rules, String> {
    static R: OnceLock<Result<Rules, String>> = OnceLock::new();
    R.get_or_init(|| {
        let re = |s: &str| Regex::new(s).map_err(|e| e.to_string());
        Ok(Rules {
            // "udpxy 1.0-25.2 (prod) standard [Linux 6.18 x86_64]"
            uname: re(r"\[(?:Linux|FreeBSD|Darwin) [^\]\n]*\]")?,
            // asctime: "Tue Dec  1 07:51:59 2026"
            asctime: re(r"[A-Z][a-z]{2} [A-Z][a-z]{2} [ \d]\d \d\d:\d\d:\d\d \d{4}")?,
            // status page: server PID cell is the first cell of the 2nd row
            srv_pid: re(r"(<tr>\n    <td>)\d+(</td>)")?,
            // status page client row: pid + peer port
            client_row: re(r#"(<tr(?: class="uneven")?><td>)\d+(</td><td>[\d.]+:)\d+(</td>)"#)?,
            // -S throughput values depend on timing
            tput: re(r"\d+\.\d\d Kb/sec")?,
            // tmfprintf prefix: "2026-12-01 09:55:00.123456 UTC\tS(123)\t"
            // HTTP Date header (modern mode)
            httpdate: re(r"[A-Z][a-z]{2}, \d\d [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d GMT")?,
            // status page length depends on PID / port digits
            clen: re(r"(Content-Type: text/html; charset=utf-8\\r\nContent-Length: )\d+")?,
            // modern status page: process ids, client peer ports, throughput
            modern_pid: re(r#"(class="pid">)\d+(<)"#)?,
            modern_peer: re(r#"(class="peer">[\d.]+:)\d+(<)"#)?,
            mbit: re(r"\d+\.\d\d Mbit/s")?,
            logstamp: re(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{6} [^\t\n]*\t[^\t\n]*\t")?,
        })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Normalize text output. `http_port` is replaced by `[PORT]`, `out` by `[OUT]`.
pub fn text(s: &str, http_port: Option<u16>, out: Option<&str>) -> Result<String, String> {
    let r = rules()?;
    let mut s = r.logstamp.replace_all(s, "[STAMP]\t").into_owned();
    s = r.httpdate.replace_all(&s, "[HTTPDATE]").into_owned();
    s = r.clen.replace_all(&s, "${1}[LEN]").into_owned();
    s = r.asctime.replace_all(&s, "[DATE]").into_owned();
    s = r.uname.replace_all(&s, "[UNAME]").into_owned();
    s = r.srv_pid.replace_all(&s, "${1}[PID]${2}").into_owned();
    s = r
        .client_row
        .replace_all(&s, "${1}[PID]${2}[PEERPORT]${3}")
        .into_owned();
    s = r.tput.replace_all(&s, "[TPUT] Kb/sec").into_owned();
    s = r.modern_pid.replace_all(&s, "${1}[PID]${2}").into_owned();
    s = r
        .modern_peer
        .replace_all(&s, "${1}[PEERPORT]${2}")
        .into_owned();
    s = r.mbit.replace_all(&s, "[TPUT] Mbit/s").into_owned();
    if let Some(p) = http_port {
        s = s.replace(&format!(":{p}"), ":[PORT]");
    }
    if let Some(o) = out {
        s = s.replace(o, "[OUT]");
    }
    Ok(s)
}

/// Render bytes as text: printable ASCII and CR/LF/TAB as-is, everything else as `\xNN`.
pub fn bytes(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len());
    for &c in b {
        match c {
            b'\n' | b'\t' | 0x20..=0x7e if c != b'\\' => s.push(c as char),
            b'\r' => s.push_str("\\r"),
            _ => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s
}
