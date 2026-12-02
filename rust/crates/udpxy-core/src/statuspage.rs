// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! HTML status and restart pages (`mkpg.c`, `statpg.h`), byte-identical to the
//! original templates.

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

/// The HTML document only (modern mode sends its own HTTP/1.1 head).
pub fn render_html(info: &ServerInfo<'_>, page: Page) -> String {
    let full = render(info, page);
    full.strip_prefix(HTML_PAGE_HEADER)
        .map(str::to_owned)
        .unwrap_or(full)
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
}
