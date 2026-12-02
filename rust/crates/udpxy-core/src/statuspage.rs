// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTML status and restart pages: the original templates (`mkpg.c`,
//! `statpg.h`, byte-identical, legacy mode) and the modern page (default):
//! HTML5, responsive, light/dark, clients grouped by channel, no JavaScript,
//! served with a strict Content-Security-Policy ([`MODERN_CSP`]).

use crate::appinfo;
use std::fmt::Write as _;

/// One active client (subset of `struct client_ctx`).
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    pub pid: i32,
    pub src_addr: String,
    pub src_port: u16,
    pub mcast_addr: String,
    pub mcast_port: u16,
    pub tail: String,
    /// `tput_stat`: sender id, bytes, seconds.
    pub sender_id: i32,
    pub nbytes: f64,
    pub nsec: f64,
}

/// Server data shown on the page.
#[derive(Debug, Clone)]
pub struct ServerInfo<'a> {
    pub pid: u32,
    pub listen_addr: &'a str,
    pub listen_port: u16,
    pub mcast_ifc_addr: &'a str,
    /// Slots in table order (`ctx->cl[0..clmax]`); `None` = free slot.
    pub clients: &'a [Option<ClientInfo>],
    /// `Zasctime(localtime(now))`.
    pub now: &'a str,
}

/// Page variants (`MSO_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Status,
    /// `MSO_RESTART | MSO_SKIP_CLIENTS`.
    Restart,
}

const HTML_PAGE_HEADER: &str = "HTTP/1.0 200 OK\nContent-type: text/html\n\n";

const STAT_PAGE_BASE: &str = concat!(
    "<html>\n",
    "<head>\n",
    "<style type=\"text/css\">\n",
    "h1 {\n",
    "    margin: 0;\n",
    "    padding: 1em 0.5em 0.5em;\n",
    "    font-size: 120%;\n",
    "    letter-spacing:0.1em;\n",
    "    font-family: serif; \n",
    "}\n",
    "h3{\n",
    "    margin: 1em 0 0;\n",
    "    font-weight:bold;\n",
    "    font-size: 110%;\n",
    "    letter-spacing:0.1em;\n",
    "}\n",
    "table {\n",
    "    margin:0.5em auto 0.2em auto;\n",
    "    padding:0;\n",
    "    background:#fff;\n",
    "    font-size: 100%;\n",
    "    border-collapse:collapse;\n",
    "}\n",
    "th {\n",
    "    font-weight:bold;\n",
    "    font-size: 110%;\n",
    "    border: 1px solid #333;\n",
    "    padding: 0.5em 0.5em 0.2em;\n",
    "}\n",
    "td {\n",
    "    border: 1px solid #333;\n",
    "    padding: 0.2em 0.5em;\n",
    "}\n",
    ".proctabl th {\n",
    "    background: #FFF;\n",
    "    color:#000;\n",
    "}\n",
    ".proctabl tr.uneven{\n",
    "    background: #dde;\n",
    "}\n",
    "#bodyCon{\n",
    "    margin:0;\n",
    "    padding:0;\n",
    "    border: 1px solid #334;\n",
    "    width: 750px;\n",
    "    font: 90% Arial, sans-serif;\n",
    "    text-align:center;\n",
    "}\n",
    "#pgCont {\n",
    "    margin: 1em;\n",
    "    padding: 2em 2em 0.5em;\n",
    "}\n",
    "#footer {\n",
    "    margin: 2em 0 0.5em;\n",
    "    font-size: 80%;\n",
    "    color:#555;\n",
    "    letter-spacing:0.1em;\n",
    "    font-family: Verdana,Arial,sans-serif;\n",
    "}\n",
    "</style>\n",
    "</head>\n",
);

const SERVER_TABLE: &str = concat!(
    "<table cellspacing=\"0\">\n",
    "<tr>\n",
    "    <th>Server Process ID</th>\n",
    "    <th>Accepting clients on</th>\n",
    "    <th>Multicast address</th>\n",
    "    <th>Active clients</th>\n",
    "</tr>\n",
);

const ACLIENT_TABLE_HEAD: &str = concat!(
    "<h3>Active clients:</h3>\n",
    "<table cellspacing=\"0\" class=\"proctabl\">\n",
    "<tr><th>Process ID</th><th>Source</th><th>Destination</th><th>Throughput</th></tr>\n",
);
const ACLIENT_TABLE_FOOT: &str = "</table>\n";

const REDIRECT_SCRIPT: &str = concat!(
    "<script type=\"text/JavaScript\" language=\"Javascript\">",
    "function body_onload(){",
    "  var t=setTimeout(\"window.location = '../status/'\",3000)",
    "}",
    "</script>",
);

const REQUEST_GUIDE: &str = concat!(
    "<h3>Available HTTP requests:</h3>\n",
    "<table cellspacing=\"0\">\n",
    "<tr><th>Request template</th><th>Function</th></tr>\n",
    "<tr><td><small>http://<i>address:port</i>/udp/<i>mcast_addr:mport/</i></small></td>\n",
    "<td>Relay multicast traffic from mcast_addr:mport</td></tr>",
    "<tr><td><small>http://<i>address:port</i>/udp/<i>source_addr@mcast_addr:mport/</i></small></td>\n",
    "<td>Relay SSM traffic from source_addr@mcast_addr:mport</td></tr>",
    "<tr><td><small>http://<i>address:port</i>/status/</small></td><td>Display udpxy status</td></tr>\n",
    "<tr><td><small>http://<i>address:port</i>/restart/</small></td><td>Restart udpxy</td></tr>\n",
    "</table>\n",
);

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

/// `tpstat_str`.
fn tpstat_str(c: &ClientInfo) -> String {
    if c.sender_id != 0 && c.nsec > 0.0 {
        format!("{:.2} Kb/sec", (c.nbytes / 1024.0) / c.nsec)
    } else {
        "N/A".to_owned()
    }
}

fn client_entries(info: &ServerInfo<'_>) -> String {
    let mut s = String::from(ACLIENT_TABLE_HEAD);
    for (i, slot) in info.clients.iter().enumerate() {
        let Some(c) = slot else { continue };
        if c.pid <= 0 {
            continue;
        }
        let tr = if i % 2 == 0 {
            "<tr>"
        } else {
            "<tr class=\"uneven\">"
        };
        let _ = writeln!(
            s,
            "{tr}<td>{}</td><td>{}:{}</td><td>{}:{}{}</td><td>{}</td></tr>",
            c.pid,
            html_escape(&c.src_addr),
            c.src_port,
            html_escape(&c.mcast_addr),
            c.mcast_port,
            html_escape(&c.tail),
            tpstat_str(c)
        );
    }
    s.push_str(ACLIENT_TABLE_FOOT);
    s
}

// ---- modern page ------------------------------------------------------------

/// Stylesheet of the modern page (inline, allowed by its hash in [`MODERN_CSP`]).
const MODERN_CSS: &str = ":root{--bg:#f6f7f9;--fg:#1c1d21;--muted:#5d616b;--card:#fff;--line:#e2e4e9;--accent:#0b62c4;--warn:#b3261e}\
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

/// `sha256-…` of [`MODERN_CSS`]; the test checks it and its use in [`MODERN_CSP`].
#[cfg(test)]
const MODERN_CSS_HASH: &str = "sha256-o9rVBPMmtTZAOnh/kJt0SbqR7hGbxFqDFff7MKyBq2I=";

/// Content-Security-Policy of the modern page: no scripts, no external
/// resources, only the inline stylesheet above; forms only to udpxy itself;
/// the page cannot be framed.
pub const MODERN_CSP: &str = concat!(
    "default-src 'none'; style-src 'sha256-o9rVBPMmtTZAOnh/kJt0SbqR7hGbxFqDFff7MKyBq2I='; ",
    "form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
);

/// Further security headers of the modern page.
pub const MODERN_HEADERS: [(&str, &str); 3] = [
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

/// The modern status / restart page (HTML document only; the caller sends
/// the HTTP head with [`MODERN_CSP`] and [`MODERN_HEADERS`]).
pub fn render_modern(info: &ServerInfo<'_>, page: Page) -> String {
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
        "<title>udpxy {}</title>\n<style>{MODERN_CSS}</style>\n</head>\n<body>\n<header>\n",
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

/// `mk_status_page(…, options | MSO_HTTP_HEADER)`.
pub fn render(info: &ServerInfo<'_>, page: Page) -> String {
    let num_clients = info
        .clients
        .iter()
        .filter(|c| c.as_ref().is_some_and(|c| c.pid > 0))
        .count();
    let mut s = String::with_capacity(4096 + 256 * num_clients);
    s.push_str(HTML_PAGE_HEADER);
    if page == Page::Restart {
        s.push_str(REDIRECT_SCRIPT);
    }
    s.push_str(STAT_PAGE_BASE);
    match page {
        Page::Status => s.push_str(concat!(
            "<body>\n",
            "<div id=\"bodyCon\">\n",
            "<h1>udpxy status:</h1>\n",
            "<div id=\"pgCont\">\n",
        )),
        Page::Restart => s.push_str(concat!(
            "<body onload=\"body_onload();\">\n",
            "<div id=\"bodyCon\">\n",
            "<h1>udpxy is RESTARTING - This page will refresh automatically</h1>\n",
            "<div id=\"pgCont\">\n",
        )),
    }
    s.push_str(SERVER_TABLE);
    let _ = write!(
        s,
        "<tr>\n    <td>{}</td>\n    <td>{}:{}</td>\n    <td>{}</td>\n    <td>{}</td>\n</tr>\n</table>\n",
        info.pid,
        html_escape(info.listen_addr),
        info.listen_port,
        html_escape(info.mcast_ifc_addr),
        num_clients
    );
    match page {
        Page::Status => {
            s.push_str(concat!(
                "<form action=\"../restart/\" method=\"get\">\n",
                "<input type=\"submit\" value=\"Restart\">\n",
                "</form>\n",
                "\n",
            ));
            if num_clients > 0 {
                s.push_str(&client_entries(info));
            }
        }
        Page::Restart => s.push('\n'),
    }
    s.push_str(REQUEST_GUIDE);
    let _ = write!(
        s,
        "</div>\n<div id=\"footer\">udpxy v. {} (Build {}) {} - [{}]<br>{}</div>\n</div>\n</body>\n</html>\n",
        appinfo::VERSION,
        appinfo::BUILDNUM,
        appinfo::COMPILE_MODE,
        info.now,
        appinfo::COPYRIGHT_NOTICE
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_page_shape() {
        let clients = vec![
            None,
            Some(ClientInfo {
                pid: 42,
                src_addr: "127.0.0.1".into(),
                src_port: 5555,
                mcast_addr: "239.1.1.1".into(),
                mcast_port: 5000,
                tail: "?x".into(),
                ..ClientInfo::default()
            }),
        ];
        let info = ServerInfo {
            pid: 7,
            listen_addr: "0.0.0.0",
            listen_port: 4022,
            mcast_ifc_addr: "0.0.0.0",
            clients: &clients,
            now: "Tue Dec  1 07:51:59 2026",
        };
        let p = render(&info, Page::Status);
        assert!(p.starts_with("HTTP/1.0 200 OK\nContent-type: text/html\n\n<html>"));
        assert!(p.contains("<tr class=\"uneven\"><td>42</td><td>127.0.0.1:5555</td><td>239.1.1.1:5000?x</td><td>N/A</td></tr>\n"));
        assert!(p.contains("    <td>1</td>\n"));
        let evil = vec![Some(ClientInfo {
            pid: 1,
            tail: "?<script>alert(1)</script>&x=\"'".into(),
            ..ClientInfo::default()
        })];
        let e = render(
            &ServerInfo {
                clients: &evil,
                ..info.clone()
            },
            Page::Status,
        );
        assert!(!e.contains("<script>"));
        assert!(e.contains("?&lt;script&gt;alert(1)&lt;/script&gt;&amp;x=&quot;&#39;"));
        let r = render(&info, Page::Restart);
        assert!(!r.contains("Active clients:"));
        assert!(r.contains("RESTARTING"));
    }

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
        let p = render_modern(&sample(&clients), Page::Status);
        assert!(p.starts_with("<!DOCTYPE html>"));
        assert_eq!(p.matches("<article").count(), 1);
        assert!(p.contains("2 clients"));
        assert!(p.contains("<dd>2 of 3</dd>"));
        assert!(p.contains("10.00 Mbit/s"));
        assert!(p.contains("?&lt;b&gt;x&lt;/b&gt;"));
        assert!(!p.contains("<script"));
        assert!(p.contains("Rust port © 2026 vistalba"));
        let r = render_modern(&sample(&clients), Page::Restart);
        assert!(r.contains("url=../status/") && !r.contains("<article"));
        let empty = render_modern(&sample(&[]), Page::Status);
        assert!(empty.contains("No active clients."));
    }

    /// The CSP allows exactly the inline stylesheet.
    #[test]
    fn csp_hash_matches_stylesheet() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(MODERN_CSS.as_bytes());
        let b64 = base64(&digest);
        assert_eq!(MODERN_CSS_HASH, format!("sha256-{b64}"));
        assert!(MODERN_CSP.contains(&format!("'{MODERN_CSS_HASH}'")));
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
