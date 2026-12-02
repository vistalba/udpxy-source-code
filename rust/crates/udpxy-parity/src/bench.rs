// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `parity bench`: load test of one udpxy binary. N HTTP clients relay one or
//! more multicast channels (client i watches channel i mod `channels`) while a
//! sender pushes TS datagrams at a fixed rate into every channel; reports
//! delivered bytes, loss and the CPU time / RSS of the server and its relays.

use crate::payload;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub struct BenchOpt {
    pub clients: usize,
    /// Number of multicast channels the clients are spread over.
    pub channels: usize,
    pub seconds: u64,
    pub rate: u64,
    pub extra_args: Vec<String>,
}

pub struct BenchResult {
    /// Bytes sent into each channel.
    pub sent_bytes: u64,
    pub min_client_bytes: u64,
    pub max_client_bytes: u64,
    pub cpu_seconds: f64,
    pub rss_kb: u64,
}

fn proc_stat(pid: u32) -> Option<(u32, u64, u64)> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &s[s.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // after "pid (comm) ": state(0) ppid(1) ... utime(11) stime(12)
    Some((
        f.get(1)?.parse().ok()?,
        f.get(11)?.parse().ok()?,
        f.get(12)?.parse().ok()?,
    ))
}

fn rss_kb(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0)
}

/// Server pid plus all direct children (the relays).
fn process_tree(server: u32) -> Vec<u32> {
    let mut pids = vec![server];
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) {
                if proc_stat(pid).is_some_and(|(ppid, _, _)| ppid == server) {
                    pids.push(pid);
                }
            }
        }
    }
    pids
}

/// `USER_HZ`: the unit of the CPU times in `/proc/<pid>/stat`, fixed at 100
/// by the Linux ABI on every architecture (`sysconf(_SC_CLK_TCK)`).
fn ticks_per_sec() -> f64 {
    100.0
}

pub fn run(bin: &Path, o: &BenchOpt) -> Result<BenchResult, String> {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|l| l.local_addr())
        .map_err(|e| e.to_string())?
        .port();
    let channels = o.channels.max(1);
    let groups: Vec<Ipv4Addr> = (0..channels)
        .map(|c| Ipv4Addr::new(239, 10, 200, u8::try_from(c + 1).unwrap_or(1)))
        .collect();
    let gport = 7001u16;
    let mut child = Command::new(bin)
        .arg0("udpxy")
        .args([
            "-T",
            "-a",
            "127.0.0.1",
            "-m",
            "127.0.0.1",
            "-p",
            &port.to_string(),
        ])
        .args(["-c", &o.clients.max(1).to_string()])
        .args(&o.extra_args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let server_pid = child.id();
    let start = Instant::now();
    while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            return Err("server did not start".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(100));

    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for i in 0..o.clients {
        let group = groups[i % channels];
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| e.to_string())?;
        s.write_all(format!("GET /udp/{group}:{gport}/ HTTP/1.1\r\n\r\n").as_bytes())
            .map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        let stop = Arc::clone(&stop);
        readers.push(std::thread::spawn(move || {
            let mut buf = vec![0u8; 256 * 1024];
            let mut total = 0u64;
            let mut header_done = false;
            let mut idle_after_stop = 0;
            loop {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut data = &buf[..n];
                        if !header_done {
                            if let Some(p) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_done = true;
                                data = &data[p + 4..];
                            } else {
                                continue;
                            }
                        }
                        total += data.len() as u64;
                    }
                    Err(_) => {
                        if stop.load(Ordering::SeqCst) {
                            idle_after_stop += 1;
                            if idle_after_stop > 3 {
                                break;
                            }
                        }
                    }
                }
            }
            total
        }));
    }
    std::thread::sleep(Duration::from_millis(500));

    // Sender: `rate` datagrams per second in 10 ms slices.
    let tx = crate::mcast_sender(Ipv4Addr::LOCALHOST)?;
    let dsts: Vec<SocketAddrV4> = groups
        .iter()
        .map(|&g| SocketAddrV4::new(g, gport))
        .collect();
    let per_slice = (o.rate / 100).max(1);
    let slices = o.seconds * 100;
    let pkt = payload::datagram("ts", 0)?;
    let cpu_before: u64 = process_tree(server_pid)
        .iter()
        .filter_map(|&p| proc_stat(p).map(|(_, u, s)| u + s))
        .sum();
    let t0 = Instant::now();
    let mut sent = 0u64;
    for i in 0..slices {
        for _ in 0..per_slice {
            for (k, dst) in dsts.iter().enumerate() {
                if tx.send_to(&pkt, dst).is_ok() && k == 0 {
                    sent += pkt.len() as u64;
                }
            }
        }
        let next = Duration::from_millis(10 * (i + 1));
        if let Some(d) = next.checked_sub(t0.elapsed()) {
            std::thread::sleep(d);
        }
    }
    let tree = process_tree(server_pid);
    let rss: u64 = tree.iter().map(|&p| rss_kb(p)).sum();
    let cpu_after: u64 = tree
        .iter()
        .filter_map(|&p| proc_stat(p).map(|(_, u, s)| u + s))
        .sum();
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    crate::sigterm(server_pid);
    let totals: Vec<u64> = readers.into_iter().map(|h| h.join().unwrap_or(0)).collect();
    let _ = child.wait();
    Ok(BenchResult {
        sent_bytes: sent,
        min_client_bytes: totals.iter().copied().min().unwrap_or(0),
        max_client_bytes: totals.iter().copied().max().unwrap_or(0),
        cpu_seconds: cpu_after.saturating_sub(cpu_before) as f64 / ticks_per_sec(),
        rss_kb: rss,
    })
}
