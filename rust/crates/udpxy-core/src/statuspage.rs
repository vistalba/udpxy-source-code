// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTML status and restart pages: HTML5, responsive, light/dark, clients
//! grouped by channel, no JavaScript, served with a strict
//! Content-Security-Policy ([`CSP`]).

use crate::appinfo;
use std::fmt::Write as _;

/// One active client (subset of `struct client_ctx`).
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    /// Process id of the relay serving the client.
    pub pid: i32,
    /// Client address.
    pub src_addr: String,
    /// Client port.
    pub src_port: u16,
    /// Multicast group.
    pub mcast_addr: String,
    /// Multicast port.
    pub mcast_port: u16,
    /// URL tail (`?…`) sent by the client.
    pub tail: String,
    /// `tput_stat`: sender id, bytes, seconds.
    pub sender_id: i32,
    /// Bytes in the last statistics period.
    pub nbytes: f64,
    /// Seconds of the last statistics period.
    pub nsec: f64,
}

/// Server data shown on the page.
#[derive(Debug, Clone)]
pub struct ServerInfo<'a> {
    /// Process id of the server.
    pub pid: u32,
    /// Listen address.
    pub listen_addr: &'a str,
    /// Listen port.
    pub listen_port: u16,
    /// Multicast interface address.
    pub mcast_ifc_addr: &'a str,
    /// Slots in table order (`ctx->cl[0..clmax]`); `None` = free slot.
    pub clients: &'a [Option<ClientInfo>],
    /// `Zasctime(localtime(now))`.
    pub now: &'a str,
}

/// Page variants (`MSO_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The status page.
    Status,
    /// `MSO_RESTART | MSO_SKIP_CLIENTS`.
    Restart,
}

/// HTML-escape text from untrusted sources (the request tail is chosen by any
/// HTTP client). The C original inserts it verbatim, which allows stored XSS
/// on the status page (issue A9). Ordinary values (IPs, `?a=1`) are
/// unchanged; `&` becomes `&amp;`, which browsers render identically.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push_str(&format!("&#{};", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// Stylesheet of the page (inline, allowed by its hash in [`CSP`]).
const CSS: &str = ":root{--bg:#f6f7f9;--fg:#1c1d21;--muted:#5d616b;--card:#fff;--line:#e2e4e9;--accent:#0b62c4;--warn:#b3261e}\
@media (prefers-color-scheme:dark){:root{--bg:#121316;--fg:#e9eaee;--muted:#9fa3ad;--card:#1b1d22;--line:#2d3038;--accent:#79aefc;--warn:#f28b82}}\
*{box-sizing:border-box}\
body{margin:0;font:15px/1.5 system-ui,-apple-system,\"Segoe UI\",Roboto,sans-serif;background:var(--bg);color:var(--fg)}\
header,main,footer{max-width:960px;margin:0 auto;padding:0 16px}\
header{padding-top:24px}\
h1{font-size:1.5rem;margin:0}\
h2{font-size:1.05rem;margin:28px 0 10px}\
h3{font-size:1rem;margin:0 0 8px;font-variant-numeric:tabular-nums}\
.sub,.empty,footer,.badge{color:var(--muted)}\
.sub{margin:4px 0 0;font-size:.9rem}\
.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:14px 16px;margin-bottom:12px}\
.kv{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:12px;margin:0}\
.kv dt{font-size:.8rem;color:var(--muted)}\
.kv dd{margin:0;font-weight:600;font-variant-numeric:tabular-nums}\
form{margin:12px 0 0}\
button{font:inherit;color:var(--warn);background:transparent;border:1px solid var(--warn);border-radius:8px;padding:6px 14px;cursor:pointer}\
button:hover,button:focus-visible{background:var(--warn);color:var(--card)}\
.badge{font-size:.8rem;font-weight:500;margin-left:6px}\
table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}\
th,td{text-align:left;padding:6px 8px;border-top:1px solid var(--line);overflow-wrap:anywhere}\
th{font-size:.8rem;color:var(--muted);font-weight:500;border-top:0}\
code{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:.9em}\
ul{padding-left:18px;margin:0}\
li{margin:4px 0}\
a{color:var(--accent)}\
footer{font-size:.8rem;padding-top:16px;padding-bottom:24px;margin-top:32px;border-top:1px solid var(--line)}\
@media (max-width:600px){thead{display:none}tr{display:block;border-top:1px solid var(--line);padding:6px 0}td{display:flex;justify-content:space-between;gap:12px;border:0;padding:2px 0}td::before{content:attr(data-label);color:var(--muted)}}";

/// `sha256-…` of [`CSS`]; the test checks it and its use in [`CSP`].
#[cfg(test)]
const CSS_HASH: &str = "sha256-o9rVBPMmtTZAOnh/kJt0SbqR7hGbxFqDFff7MKyBq2I=";

/// Content-Security-Policy of the page: no scripts, no external
/// resources, only the inline stylesheet above; forms only to udpxy itself;
/// the page cannot be framed.
pub const CSP: &str = concat!(
    "default-src 'none'; style-src 'sha256-o9rVBPMmtTZAOnh/kJt0SbqR7hGbxFqDFff7MKyBq2I='; ",
    "form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
);

/// Further security headers of the page.
pub const SECURITY_HEADERS: [(&str, &str); 3] = [
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
];

/// Seconds between automatic reloads of the status page.
const REFRESH_SECS: u32 = 5;

fn mbit_str(c: &ClientInfo) -> String {
    if c.sender_id != 0 && c.nsec > 0.0 {
        format!("{:.2} Mbit/s", c.nbytes * 8.0 / c.nsec / 1e6)
    } else {
        "–".to_owned()
    }
}

/// The status / restart page (HTML document only; the caller sends
/// the HTTP head with [`CSP`] and [`SECURITY_HEADERS`]).
pub fn render(info: &ServerInfo<'_>, page: Page) -> String {
    let active: Vec<&ClientInfo> = info
        .clients
        .iter()
        .flatten()
        .filter(|c| c.pid > 0)
        .collect();
    // channels in order of first appearance
    let mut channels: Vec<((&str, u16), Vec<&ClientInfo>)> = Vec::new();
    for c in &active {
        let key = (c.mcast_addr.as_str(), c.mcast_port);
        match channels.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(c),
            None => channels.push((key, vec![c])),
        }
    }
    let restart = page == Page::Restart;
    let mut s = String::with_capacity(6144 + 256 * active.len());
    s.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    s.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    s.push_str("<meta name=\"color-scheme\" content=\"light dark\">\n");
    if restart {
        s.push_str("<meta http-equiv=\"refresh\" content=\"3; url=../status/\">\n");
    } else {
        let _ = writeln!(
            s,
            "<meta http-equiv=\"refresh\" content=\"{REFRESH_SECS}\">"
        );
    }
    let _ = write!(
        s,
        "<title>udpxy {}</title>\n<style>{CSS}</style>\n</head>\n<body>\n<header>\n",
        if restart { "restart" } else { "status" }
    );
    if restart {
        s.push_str("<h1>Restarting</h1>\n<p class=\"sub\">All clients are disconnected. Back to the status in 3 s.</p>\n");
    } else {
        let _ = writeln!(
            s,
            "<h1>udpxy status</h1>\n<p class=\"sub\">{} · refreshes every {REFRESH_SECS} s</p>",
            html_escape(info.now)
        );
    }
    s.push_str("</header>\n<main>\n<section aria-labelledby=\"srv\">\n<h2 id=\"srv\">Server</h2>\n<div class=\"card\">\n<dl class=\"kv\">\n");
    let _ = write!(
        s,
        "<div><dt>Process</dt><dd class=\"pid\">{}</dd></div>\n\
         <div><dt>Listening on</dt><dd>{}:{}</dd></div>\n\
         <div><dt>Multicast interface</dt><dd>{}</dd></div>\n\
         <div><dt>Clients</dt><dd>{} of {}</dd></div>\n\
         <div><dt>Channels</dt><dd>{}</dd></div>\n</dl>\n",
        info.pid,
        html_escape(info.listen_addr),
        info.listen_port,
        html_escape(info.mcast_ifc_addr),
        active.len(),
        info.clients.len(),
        channels.len()
    );
    if !restart {
        s.push_str("<form action=\"../restart/\" method=\"get\"><button type=\"submit\">Restart (disconnects all clients)</button></form>\n");
    }
    s.push_str("</div>\n</section>\n");
    if !restart {
        s.push_str("<section aria-labelledby=\"ch\">\n<h2 id=\"ch\">Channels</h2>\n");
        if channels.is_empty() {
            s.push_str("<p class=\"empty\">No active clients.</p>\n");
        }
        for ((addr, port), list) in &channels {
            let _ = write!(
                s,
                "<article class=\"card\">\n<h3>{}:{port}<span class=\"badge\">{} client{}</span></h3>\n\
                 <table>\n<thead><tr><th scope=\"col\">Client</th><th scope=\"col\">Process</th>\
                 <th scope=\"col\">Throughput</th><th scope=\"col\">URL tail</th></tr></thead>\n<tbody>\n",
                html_escape(addr),
                list.len(),
                if list.len() == 1 { "" } else { "s" }
            );
            for c in list {
                let _ = writeln!(
                    s,
                    "<tr><td data-label=\"Client\" class=\"peer\">{}:{}</td>\
                     <td data-label=\"Process\" class=\"pid\">{}</td>\
                     <td data-label=\"Throughput\">{}</td>\
                     <td data-label=\"URL tail\">{}</td></tr>",
                    html_escape(&c.src_addr),
                    c.src_port,
                    c.pid,
                    mbit_str(c),
                    html_escape(&c.tail)
                );
            }
            s.push_str("</tbody>\n</table>\n</article>\n");
        }
        s.push_str("</section>\n");
    }
    s.push_str(concat!(
        "<section aria-labelledby=\"use\">\n<h2 id=\"use\">Usage</h2>\n<div class=\"card\">\n<ul>\n",
        "<li><code>/udp/<i>group</i>:<i>port</i>/</code> relay a multicast channel</li>\n",
        "<li><code>/udp/<i>source</i>@<i>group</i>:<i>port</i>/</code> relay a source-specific (SSM) channel</li>\n",
        "<li><code>/rtp/<i>group</i>:<i>port</i>/</code> relay an RTP channel (headers removed)</li>\n",
        "<li><code>/status/</code> this page · <code>/restart/</code> disconnect all clients</li>\n",
        "</ul>\n</div>\n</section>\n</main>\n"
    ));
    let _ = writeln!(
        s,
        "<footer>udpxy-rust {}-{}.{} · Rust port © 2026 vistalba · based on udpxy © 2008–2018 Pavel V. Cherenkov · \
         GPL-3.0-or-later · <a href=\"https://github.com/vistalba/udpxy-source-code\" rel=\"noopener noreferrer\">source</a></footer>\n</body>\n</html>",
        appinfo::VERSION,
        appinfo::BUILDNUM,
        appinfo::PATCH
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample<'a>(clients: &'a [Option<ClientInfo>]) -> ServerInfo<'a> {
        ServerInfo {
            pid: 7,
            listen_addr: "0.0.0.0",
            listen_port: 4022,
            mcast_ifc_addr: "0.0.0.0",
            clients,
            now: "Tue Dec  1 07:51:59 2026",
        }
    }

    #[test]
    fn modern_page_groups_by_channel_and_escapes() {
        let c = |pid, port, tail: &str| {
            Some(ClientInfo {
                pid,
                src_addr: "10.0.0.5".into(),
                src_port: port,
                mcast_addr: "239.1.1.1".into(),
                mcast_port: 5000,
                tail: tail.into(),
                sender_id: pid,
                nbytes: 2_500_000.0,
                nsec: 2.0,
            })
        };
        let clients = vec![c(42, 1, ""), None, c(42, 2, "?<b>x</b>")];
        let p = render(&sample(&clients), Page::Status);
        assert!(p.starts_with("<!DOCTYPE html>"));
        assert_eq!(p.matches("<article").count(), 1);
        assert!(p.contains("2 clients"));
        assert!(p.contains("<dd>2 of 3</dd>"));
        assert!(p.contains("10.00 Mbit/s"));
        assert!(p.contains("?&lt;b&gt;x&lt;/b&gt;"));
        assert!(!p.contains("<script"));
        assert!(p.contains("Rust port © 2026 vistalba"));
        let r = render(&sample(&clients), Page::Restart);
        assert!(r.contains("url=../status/") && !r.contains("<article"));
        let empty = render(&sample(&[]), Page::Status);
        assert!(empty.contains("No active clients."));
    }

    /// The CSP allows exactly the inline stylesheet.
    #[test]
    fn csp_hash_matches_stylesheet() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(CSS.as_bytes());
        let b64 = base64(&digest);
        assert_eq!(CSS_HASH, format!("sha256-{b64}"));
        assert!(CSP.contains(&format!("'{CSS_HASH}'")));
    }

    fn base64(data: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for ch in data.chunks(3) {
            let b = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= ch.len() {
                    out.push(char::from(T[((n >> (18 - 6 * i)) & 63) as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}
