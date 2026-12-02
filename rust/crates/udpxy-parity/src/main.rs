// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `parity` – black-box test harness: record transcripts of a build and replay
//! them against any build.
//!
//! ```text
//! parity replay --bin target/release/udpxy [--cases cases] [--case FILTER] [--jobs N]
//! parity record --bin target/release/udpxy --case modern/http/new-case [--runs 2]
//! parity bench  --bin [NAME=]A [--bin …] [--clients N] [--channels N] [--rate PPS] [--runs N]
//! ```
//!
//! `record` runs every case `--runs` times and refuses to write an `.expected`
//! file when the runs differ (noise must be normalized or the case fixed first).
//! `replay` compares a build's transcript with the `.expected` files. Cases run
//! in parallel (`--jobs`, default: 4 per CPU, at most 16); cases that use the same
//! multicast group are never run at the same time.

mod bench;
mod case;
mod normalize;
mod payload;
mod run;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Condvar, Mutex};

struct Args {
    cmd: String,
    bin: PathBuf,
    cases: PathBuf,
    filter: Option<String>,
    runs: usize,
    jobs: usize,
    env: Vec<(String, String)>,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().ok_or_else(usage)?;
    let mut bin = None;
    let mut cases = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../cases"));
    let mut filter = None;
    // Cases mostly wait (timeouts, idle detection): 4 per CPU, at most 16.
    let mut jobs = std::thread::available_parallelism().map_or(4, |n| (n.get() * 4).min(16));
    let mut env = Vec::new();
    let mut runs = 2;
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--bin" => bin = Some(PathBuf::from(val()?)),
            "--cases" => cases = PathBuf::from(val()?),
            "--case" => filter = Some(val()?),
            "--jobs" => jobs = val()?.parse().map_err(|e| format!("--jobs: {e}"))?,
            "--env" => {
                let kv = val()?;
                let (k, v) = kv.split_once('=').ok_or("--env needs KEY=VALUE")?;
                env.push((k.to_owned(), v.to_owned()));
            }
            "--runs" => runs = val()?.parse().map_err(|e| format!("--runs: {e}"))?,
            _ => return Err(usage()),
        }
    }
    let bin = bin.ok_or_else(usage)?;
    let bin = std::fs::canonicalize(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    Ok(Args {
        cmd,
        bin,
        cases,
        filter,
        runs: runs.max(1),
        jobs: jobs.max(1),
        env,
    })
}

fn usage() -> String {
    "usage: parity (record|replay) --bin PATH [--cases DIR] [--case FILTER] [--runs N] [--jobs N] [--env KEY=VAL]".to_owned()
}

/// UDP socket that sends multicast through the interface with address `ifaddr`
/// (loopback in tests), TTL 1, loopback delivery on.
pub(crate) fn mcast_sender(ifaddr: std::net::Ipv4Addr) -> Result<std::net::UdpSocket, String> {
    let s = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|e| e.to_string())?;
    rustix::net::sockopt::set_ip_multicast_if(&s, &ifaddr).map_err(|e| e.to_string())?;
    s.set_multicast_loop_v4(true).map_err(|e| e.to_string())?;
    s.set_multicast_ttl_v4(1).map_err(|e| e.to_string())?;
    Ok(s)
}

/// `kill(pid, SIGTERM)` for a process this harness started.
pub(crate) fn sigterm(pid: u32) {
    if let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
    }
}

fn main() -> ExitCode {
    match real_main() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("parity: {e}");
            ExitCode::from(2)
        }
    }
}

/// Median, minimum and maximum of `v` (not empty).
fn stats(v: &[f64]) -> (f64, f64, f64) {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    let med = if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    };
    (med, s[0], s[n - 1])
}

fn bench_main() -> Result<bool, String> {
    let mut it = std::env::args().skip(2);
    let mut bins: Vec<(String, PathBuf)> = Vec::new();
    let mut runs = 1usize;
    let mut markdown = false;
    let mut o = bench::BenchOpt {
        clients: 10,
        channels: 1,
        seconds: 10,
        rate: 5000,
        extra_args: Vec::new(),
    };
    let usage = "usage: parity bench --bin [NAME=]PATH [--bin …] [--clients N] [--channels N] \
                 [--seconds S] [--rate PPS] [--runs N] [--markdown] [-- udpxy args]";
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--bin" => {
                let v = val()?;
                let (name, path) = match v.split_once('=') {
                    Some((n, p)) => (n.to_owned(), PathBuf::from(p)),
                    None => (v.clone(), PathBuf::from(&v)),
                };
                bins.push((name, path));
            }
            "--clients" => o.clients = val()?.parse().map_err(|e| format!("--clients: {e}"))?,
            "--channels" => o.channels = val()?.parse().map_err(|e| format!("--channels: {e}"))?,
            "--seconds" => o.seconds = val()?.parse().map_err(|e| format!("--seconds: {e}"))?,
            "--rate" => o.rate = val()?.parse().map_err(|e| format!("--rate: {e}"))?,
            "--runs" => runs = val()?.parse().map_err(|e| format!("--runs: {e}"))?,
            "--markdown" => markdown = true,
            "--" => o.extra_args = it.by_ref().collect(),
            _ => return Err(usage.into()),
        }
    }
    if bins.is_empty() {
        return Err(usage.into());
    }
    let runs = runs.max(1);
    println!(
        "{} clients on {} channel(s), {} s, {} datagrams/s of 1316 bytes per channel \
         ({:.1} Mbit/s per client), {runs} run(s), interleaved\n",
        o.clients,
        o.channels.max(1),
        o.seconds,
        o.rate,
        o.rate as f64 * 1316.0 * 8.0 / 1e6
    );
    println!(
        "{:<4} {:<20} {:>10} {:>10} {:>7} {:>8} {:>8}",
        "run", "binary", "sent MB", "min rcv MB", "loss %", "CPU s", "RSS MB"
    );
    // results[b] = (loss %, CPU s, RSS MB) per run
    let mut results: Vec<Vec<(f64, f64, f64)>> = vec![Vec::new(); bins.len()];
    for run in 1..=runs {
        for (k, (name, path)) in bins.iter().enumerate() {
            let r = bench::run(path, &o)?;
            let sent = r.sent_bytes.max(1) as f64;
            let loss = (1.0 - r.min_client_bytes as f64 / sent).max(0.0) * 100.0;
            let rss = r.rss_kb as f64 / 1024.0;
            println!(
                "{run:<4} {name:<20} {:>10.1} {:>10.1} {loss:>7.2} {:>8.2} {rss:>8.1}",
                r.sent_bytes as f64 / 1e6,
                r.min_client_bytes as f64 / 1e6,
                r.cpu_seconds
            );
            let _ = r.max_client_bytes;
            results[k].push((loss, r.cpu_seconds, rss));
        }
    }
    println!("\nmedian [min – max] over {runs} run(s)");
    if markdown {
        println!("\n| Binary | Loss % | CPU s | RSS MB |\n|---|---|---|---|");
    }
    for (k, (name, _)) in bins.iter().enumerate() {
        let col = |f: fn(&(f64, f64, f64)) -> f64| {
            let v: Vec<f64> = results[k].iter().map(f).collect();
            stats(&v)
        };
        let (l, c, m) = (col(|r| r.0), col(|r| r.1), col(|r| r.2));
        if markdown {
            println!(
                "| {name} | {:.2} [{:.2}–{:.2}] | {:.2} [{:.2}–{:.2}] | {:.1} [{:.1}–{:.1}] |",
                l.0, l.1, l.2, c.0, c.1, c.2, m.0, m.1, m.2
            );
        } else {
            println!(
                "{name:<20} loss {:.2} % [{:.2}–{:.2}]  CPU {:.2} s [{:.2}–{:.2}]  RSS {:.1} MB [{:.1}–{:.1}]",
                l.0, l.1, l.2, c.0, c.1, c.2, m.0, m.1, m.2
            );
        }
    }
    Ok(true)
}

fn real_main() -> Result<bool, String> {
    if std::env::args().nth(1).as_deref() == Some("bench") {
        return bench_main();
    }
    let args = parse_args()?;
    let cases = case::load_all(&args.cases, args.filter.as_deref())?;
    if cases.is_empty() {
        return Err("no cases found".to_owned());
    }
    let workdir = std::env::temp_dir().join(format!("udpxy-parity-{}", std::process::id()));
    run::ensure_dir(&workdir)?;
    let cases_dir = std::fs::canonicalize(&args.cases).map_err(|e| e.to_string())?;
    if !matches!(args.cmd.as_str(), "record" | "replay") {
        return Err(usage());
    }

    // Cases run in parallel; two cases that use the same multicast group
    // never run at the same time (they would see each other's datagrams).
    struct Sched {
        next: Vec<usize>,
        busy: Vec<String>,
        ok: usize,
        failed: Vec<String>,
    }
    let state = Mutex::new(Sched {
        next: (0..cases.len()).collect(),
        busy: Vec::new(),
        ok: 0,
        failed: Vec::new(),
    });
    let wake = Condvar::new();
    let worker = || {
        loop {
            let idx = {
                let Ok(mut st) = state.lock() else { return };
                loop {
                    if st.next.is_empty() {
                        return;
                    }
                    let pos = st
                        .next
                        .iter()
                        .position(|&i| cases[i].groups.iter().all(|g| !st.busy.contains(g)));
                    if let Some(pos) = pos {
                        let i = st.next.remove(pos);
                        st.busy.extend(cases[i].groups.iter().cloned());
                        break i;
                    }
                    st = match wake.wait(st) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
            };
            let c = &cases[idx];
            let wd = workdir.join(idx.to_string());
            let result = run::ensure_dir(&wd).and_then(|()| {
                let ctx = run::Ctx {
                    bin: &args.bin,
                    workdir: &wd,
                    cases: &cases_dir,
                    extra_env: &args.env,
                };
                if args.cmd == "record" {
                    record(&ctx, c, args.runs)
                } else {
                    replay(&ctx, c)
                }
            });
            let Ok(mut st) = state.lock() else { return };
            for g in &c.groups {
                if let Some(p) = st.busy.iter().position(|b| b == g) {
                    st.busy.swap_remove(p);
                }
            }
            match result {
                Ok(()) => {
                    st.ok += 1;
                    println!("ok    {}", c.name);
                }
                Err(e) => {
                    println!("FAIL  {}\n{}", c.name, indent(&e));
                    st.failed.push(c.name.clone());
                }
            }
            wake.notify_all();
        }
    };
    std::thread::scope(|sc| {
        for _ in 0..args.jobs.min(cases.len()) {
            sc.spawn(worker);
        }
    });
    let _ = std::fs::remove_dir_all(&workdir);
    let st = state
        .into_inner()
        .map_err(|_| "worker panicked".to_owned())?;
    let mut failed = st.failed;
    failed.sort();
    println!("\n{}/{} cases passed", st.ok, cases.len());
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
    }
    Ok(failed.is_empty())
}

fn record(ctx: &run::Ctx<'_>, c: &case::Case, runs: usize) -> Result<(), String> {
    let first = run::run(ctx, c)?;
    for i in 2..=runs {
        let again = run::run(ctx, c)?;
        if again != first {
            return Err(format!(
                "run 1 and run {i} differ (noise):\n{}",
                diff(&first, &again)
            ));
        }
    }
    std::fs::write(c.expected_path(), first).map_err(|e| e.to_string())
}

fn replay(ctx: &run::Ctx<'_>, c: &case::Case) -> Result<(), String> {
    let path = c.expected_path();
    let expected = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e} (record first)", path.display()))?;
    let actual = run::run(ctx, c)?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{}\n{}", c.spec.note, diff(&expected, &actual)))
    }
}

/// Minimal line diff: shows the first differing lines with context.
fn diff(expected: &str, actual: &str) -> String {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    let first = e
        .iter()
        .zip(a.iter())
        .position(|(x, y)| x != y)
        .unwrap_or(e.len().min(a.len()));
    let mut out = String::new();
    let from = first.saturating_sub(2);
    for (i, l) in e.iter().enumerate().skip(from).take(8) {
        out.push_str(&format!("- {:4} {l}\n", i + 1));
    }
    for (i, l) in a.iter().enumerate().skip(from).take(8) {
        out.push_str(&format!("+ {:4} {l}\n", i + 1));
    }
    out
}

fn indent(s: &str) -> String {
    s.lines().map(|l| format!("      {l}\n")).collect()
}
