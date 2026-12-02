// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Helpers: running commands, minimal HTTP client, multicast sender.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Workspace root (`rust/`).
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Run a command, fail with its output if it does not succeed. Returns stdout.
pub fn run(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed ({}):\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `docker` with the extra build flags from `DOCKER_BUILD_FLAGS` for builds.
pub fn docker(args: &[&str]) -> Command {
    let mut c = Command::new("docker");
    c.args(args);
    c
}

pub fn build_flags() -> Vec<String> {
    std::env::var("DOCKER_BUILD_FLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// An HTTP response (head and the body bytes read before the deadline/EOF).
pub struct Response {
    pub head: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn status(&self) -> u16 {
        self.head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// Send `request` (complete head) to `port` on 127.0.0.1 and read the answer
/// until EOF, `max_body` body bytes or `timeout`.
pub fn http(
    port: u16,
    request: &str,
    max_body: usize,
    timeout: Duration,
) -> Result<Response, String> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut s = TcpStream::connect_timeout(&addr.into(), Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    s.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let end = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let mut head_len = None;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        s.set_read_timeout(Some(left)).map_err(|e| e.to_string())?;
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
        if head_len.is_none() {
            head_len = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
        }
        if let Some(h) = head_len {
            if buf.len() - h >= max_body {
                break;
            }
        }
    }
    let h =
        head_len.ok_or_else(|| format!("no HTTP head in {:?}", String::from_utf8_lossy(&buf)))?;
    Ok(Response {
        head: String::from_utf8_lossy(&buf[..h]).into_owned(),
        body: buf[h..].to_vec(),
    })
}

/// `GET path` with `Connection: close`.
pub fn get(
    port: u16,
    path: &str,
    extra: &str,
    max_body: usize,
    timeout: Duration,
) -> Result<Response, String> {
    http(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}Connection: close\r\n\r\n"),
        max_body,
        timeout,
    )
}

/// UDP socket sending multicast through loopback.
pub fn mcast_sender() -> Result<UdpSocket, String> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| e.to_string())?;
    rustix::net::sockopt::set_ip_multicast_if(&s, &Ipv4Addr::LOCALHOST)
        .map_err(|e| e.to_string())?;
    s.set_multicast_ttl_v4(1).map_err(|e| e.to_string())?;
    Ok(s)
}

/// Wait until 127.0.0.1:`port` accepts connections.
pub fn wait_port(port: u16, timeout: Duration) -> Result<(), String> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        // ignore a TCP self-connect (no listener yet, ephemeral port)
        if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .is_ok_and(|c| c.local_addr().ok() != c.peer_addr().ok())
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("port {port} not open after {timeout:?}"))
}

/// Pass/fail bookkeeping.
#[derive(Default)]
pub struct Checks {
    pub failed: Vec<String>,
}

impl Checks {
    pub fn check(&mut self, name: &str, r: Result<(), String>) {
        match r {
            Ok(()) => println!("PASS  {name}"),
            Err(e) => {
                println!("FAIL  {name}");
                for l in e.lines().take(8) {
                    println!("      {l}");
                }
                self.failed.push(name.to_owned());
            }
        }
    }

    pub fn result(self, what: &str) -> Result<(), String> {
        if self.failed.is_empty() {
            println!("{what}: all passed");
            Ok(())
        } else {
            Err(format!("{what}: failed: {}", self.failed.join(", ")))
        }
    }
}

pub fn ensure(cond: bool, msg: impl FnOnce() -> String) -> Result<(), String> {
    if cond { Ok(()) } else { Err(msg()) }
}
