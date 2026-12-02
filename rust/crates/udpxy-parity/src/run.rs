// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Execute one case against a binary and produce its normalized transcript.

use crate::case::{Case, Kind, Spec, Step};
use crate::{normalize, payload};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LOCALHOST: Ipv4Addr = Ipv4Addr::LOCALHOST;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const EXIT_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Ctx<'a> {
    pub bin: &'a Path,
    pub workdir: &'a Path,
    /// Absolute path of the cases directory (`{CASES}` in env values).
    pub cases: &'a Path,
    /// Extra environment for every case (`--env KEY=VAL`), e.g. `UDPXY_FANOUT=0`.
    pub extra_env: &'a [(String, String)],
}

pub fn run(ctx: &Ctx<'_>, case: &Case) -> Result<String, String> {
    match case.spec.kind {
        Kind::Cli => run_cli(ctx, &case.spec),
        Kind::Server => run_server(ctx, &case.spec),
        Kind::Rec => run_rec(ctx, &case.spec, &case.name),
    }
}

fn command(ctx: &Ctx<'_>, spec: &Spec, port: Option<u16>, out: Option<&Path>) -> Command {
    let mut cmd = Command::new(ctx.bin);
    cmd.arg0(&spec.app);
    for a in &spec.args {
        let mut a = a.clone();
        if let Some(p) = port {
            a = a.replace("{PORT}", &p.to_string());
        }
        if let Some(o) = out {
            a = a.replace("{OUT}", &o.to_string_lossy());
        }
        cmd.arg(a);
    }
    cmd.env_clear();
    cmd.env("PATH", "/usr/bin:/bin");
    cmd.env("TZ", "UTC");
    cmd.env("LC_ALL", "C");
    for (k, v) in ctx.extra_env {
        cmd.env(k, v);
    }
    let cases = ctx.cases.to_string_lossy();
    for (k, v) in &spec.env {
        cmd.env(k, v.replace("{CASES}", &cases));
    }
    cmd.current_dir(ctx.workdir);
    cmd.stdin(Stdio::null());
    cmd
}

fn run_cli(ctx: &Ctx<'_>, spec: &Spec) -> Result<String, String> {
    let sp = spawn(command(ctx, spec, None, None), ctx)?;
    let (status, stdout, stderr) = wait_output(sp, EXIT_TIMEOUT)?;
    let mut t = String::new();
    let _ = writeln!(t, "exit: {status}");
    let _ = writeln!(t, "--- stdout");
    t.push_str(&normalize::text(&normalize::bytes(&stdout), None, None)?);
    let _ = writeln!(t, "--- stderr");
    t.push_str(&normalize::text(&normalize::bytes(&stderr), None, None)?);
    Ok(t)
}

fn run_server(ctx: &Ctx<'_>, spec: &Spec) -> Result<String, String> {
    let port = free_port()?;
    let mut sp = spawn(command(ctx, spec, Some(port), None), ctx)?;

    if let Err(e) = wait_listening(port, &mut sp.child) {
        let _ = sp.child.kill();
        let _ = sp.child.wait();
        return Err(e);
    }

    let mut t = String::new();
    let res = run_steps(&spec.steps, Some(port), &mut t);

    // Graceful stop like an admin would do.
    terminate(&sp.child);
    let (status, stdout, stderr) = wait_output(sp, EXIT_TIMEOUT)?;
    res?;
    let _ = writeln!(t, "=== server exit: {status}");
    let _ = writeln!(t, "--- stdout");
    t.push_str(&normalize::text(
        &normalize::bytes(&stdout),
        Some(port),
        None,
    )?);
    let _ = writeln!(t, "--- stderr");
    t.push_str(&normalize::text(
        &normalize::bytes(&stderr),
        Some(port),
        None,
    )?);
    Ok(t)
}

fn run_rec(ctx: &Ctx<'_>, spec: &Spec, name: &str) -> Result<String, String> {
    let out: PathBuf = ctx.workdir.join(format!("{}.rec", name.replace('/', "_")));
    let _ = std::fs::remove_file(&out);
    if spec.precreate_out {
        std::fs::write(&out, b"old content that must be replaced").map_err(|e| e.to_string())?;
    }
    let sp = spawn(command(ctx, spec, None, Some(&out)), ctx)?;

    let mut t = String::new();
    let res = run_steps(&spec.steps, None, &mut t);
    let (status, stdout, stderr) = wait_output(sp, EXIT_TIMEOUT)?;
    res?;
    let out_s = out.to_string_lossy().into_owned();
    let _ = writeln!(t, "=== exit: {status}");
    match std::fs::read(&out) {
        Ok(data) => {
            let _ = writeln!(t, "file: len={} sha256={}", data.len(), sha256(&data));
        }
        Err(_) => {
            let _ = writeln!(t, "file: missing");
        }
    }
    let _ = writeln!(t, "--- stdout");
    t.push_str(&normalize::text(
        &normalize::bytes(&stdout),
        None,
        Some(&out_s),
    )?);
    let _ = writeln!(t, "--- stderr");
    t.push_str(&normalize::text(
        &normalize::bytes(&stderr),
        None,
        Some(&out_s),
    )?);
    Ok(t)
}

fn run_steps(steps: &[Step], port: Option<u16>, t: &mut String) -> Result<(), String> {
    let mut conns: BTreeMap<String, TcpStream> = BTreeMap::new();
    for (i, step) in steps.iter().enumerate() {
        let n = i + 1;
        match step {
            Step::Request { raw } => {
                let mut s = connect(port)?;
                s.write_all(raw.as_bytes()).map_err(|e| e.to_string())?;
                let resp = read_until_eof(&mut s, RESPONSE_TIMEOUT)?;
                let _ = writeln!(t, "=== {n} request {:?}", raw);
                t.push_str(&normalize::text(&normalize::bytes(&resp), port, None)?);
                t.push('\n');
            }
            Step::Open { id, raw } => {
                let mut s = connect(port)?;
                s.write_all(raw.as_bytes()).map_err(|e| e.to_string())?;
                let hdr = read_header(&mut s, RESPONSE_TIMEOUT)?;
                let _ = writeln!(t, "=== {n} open {id} {:?}", raw);
                t.push_str(&normalize::text(&normalize::bytes(&hdr), port, None)?);
                t.push('\n');
                conns.insert(id.clone(), s);
            }
            Step::Send {
                group,
                port: gport,
                payload: kind,
                count,
                interval_ms,
            } => {
                send_mcast(group, *gport, kind, *count, *interval_ms)?;
                let _ = writeln!(t, "=== {n} send {count}x {kind} -> {group}:{gport}");
            }
            Step::Drain { id, idle_ms } => {
                let s = conns
                    .get_mut(id)
                    .ok_or_else(|| format!("drain: no connection [{id}]"))?;
                let (body, eof) = read_idle(s, Duration::from_millis(*idle_ms))?;
                let _ = writeln!(
                    t,
                    "=== {n} drain {id}: len={} sha256={} eof={eof}",
                    body.len(),
                    sha256(&body)
                );
            }
            Step::Close { id } => {
                conns.remove(id);
                let _ = writeln!(t, "=== {n} close {id}");
            }
            Step::Sleep { ms } => std::thread::sleep(Duration::from_millis(*ms)),
            Step::Split { parts, delay_ms } => {
                let mut s = connect(port)?;
                let _ = s.set_nodelay(true);
                for (k, part) in parts.iter().enumerate() {
                    if k > 0 {
                        std::thread::sleep(Duration::from_millis(*delay_ms));
                    }
                    s.write_all(part.as_bytes()).map_err(|e| e.to_string())?;
                }
                let resp = read_until_eof(&mut s, RESPONSE_TIMEOUT)?;
                let _ = writeln!(t, "=== {n} split {:?}", parts);
                t.push_str(&normalize::text(&normalize::bytes(&resp), port, None)?);
                t.push('\n');
            }
        }
    }
    Ok(())
}

/// A free TCP port, never handed out twice in this run (cases run in parallel).
fn free_port() -> Result<u16, String> {
    static USED: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    for _ in 0..100 {
        let l = TcpListener::bind((LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let p = l
            .local_addr()
            .map(|a| a.port())
            .map_err(|e| e.to_string())?;
        let mut used = USED.lock().map_err(|_| "port table poisoned".to_owned())?;
        if !used.contains(&p) {
            used.push(p);
            return Ok(p);
        }
    }
    Err("no free port".to_owned())
}

fn wait_listening(port: u16, child: &mut Child) -> Result<(), String> {
    let start = Instant::now();
    loop {
        // A connect to a free port in the ephemeral range can succeed by
        // connecting the socket to itself (TCP self-connect): not the server.
        let listening = TcpStream::connect((LOCALHOST, port))
            .is_ok_and(|c| c.local_addr().ok() != c.peer_addr().ok());
        if listening {
            // The probe connection is closed right away; give the server a moment
            // to drop it so it does not count against anything.
            std::thread::sleep(Duration::from_millis(100));
            return Ok(());
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("server exited early: {st}"));
        }
        if start.elapsed() > CONNECT_TIMEOUT {
            return Err("server did not start listening".to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn connect(port: Option<u16>) -> Result<TcpStream, String> {
    let port = port.ok_or("request step needs a server")?;
    let s = TcpStream::connect((LOCALHOST, port)).map_err(|e| format!("connect: {e}"))?;
    s.set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(|e| e.to_string())?;
    Ok(s)
}

fn read_until_eof(s: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while start.elapsed() < timeout {
        match s.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if is_timeout(&e) => {}
            Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok(out),
            Err(e) => return Err(e.to_string()),
        }
    }
    out.extend_from_slice(b"\n<<timeout>>");
    Ok(out)
}

fn read_header(s: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while start.elapsed() < timeout {
        match s.read(&mut b) {
            Ok(0) => {
                out.extend_from_slice(b"<<eof>>");
                return Ok(out);
            }
            Ok(_) => {
                out.push(b[0]);
                if out.ends_with(b"\r\n\r\n") {
                    return Ok(out);
                }
            }
            Err(e) if is_timeout(&e) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    out.extend_from_slice(b"<<timeout>>");
    Ok(out)
}

fn read_idle(s: &mut TcpStream, idle: Duration) -> Result<(Vec<u8>, bool), String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 65536];
    let mut last = Instant::now();
    loop {
        match s.read(&mut buf) {
            Ok(0) => return Ok((out, true)),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                last = Instant::now();
            }
            Err(e) if is_timeout(&e) => {
                if last.elapsed() >= idle {
                    return Ok((out, false));
                }
            }
            Err(e) if e.kind() == ErrorKind::ConnectionReset => return Ok((out, true)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Read errors after which the loop simply tries again: timeouts and
/// interrupted system calls.
fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn send_mcast(
    group: &str,
    port: u16,
    kind: &str,
    count: u32,
    interval_ms: u64,
) -> Result<(), String> {
    let g: Ipv4Addr = group.parse().map_err(|e| format!("group {group}: {e}"))?;
    let s = crate::mcast_sender(LOCALHOST)?;
    let dst = SocketAddrV4::new(g, port);
    for i in 0..count {
        let d = payload::datagram(kind, i)?;
        loop {
            match s.send_to(&d, dst) {
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        if interval_ms > 0 {
            std::thread::sleep(Duration::from_millis(interval_ms));
        }
    }
    Ok(())
}

fn terminate(child: &Child) {
    crate::sigterm(child.id());
}

/// Spawn with stdout/stderr redirected to files in the workdir. Files instead of
/// pipes: forked relay children may inherit and keep the descriptors open.
fn spawn(mut cmd: Command, ctx: &Ctx<'_>) -> Result<Spawned, String> {
    let out = ctx.workdir.join("stdout.log");
    let err = ctx.workdir.join("stderr.log");
    let fo = std::fs::File::create(&out).map_err(|e| e.to_string())?;
    let fe = std::fs::File::create(&err).map_err(|e| e.to_string())?;
    cmd.stdout(fo).stderr(fe);
    let child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
    Ok(Spawned { child, out, err })
}

struct Spawned {
    child: Child,
    out: PathBuf,
    err: PathBuf,
}

/// Wait for exit (killing after `timeout`), then return status, stdout, stderr.
fn wait_output(sp: Spawned, timeout: Duration) -> Result<(String, Vec<u8>, Vec<u8>), String> {
    let Spawned {
        mut child,
        out,
        err,
    } = sp;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => break describe(st),
            None if start.elapsed() > timeout => {
                let _ = child.kill();
                let st = child.wait().map_err(|e| e.to_string())?;
                break format!("killed after timeout ({})", describe(st));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    // Let forked children finish their last writes.
    std::thread::sleep(Duration::from_millis(100));
    let stdout = std::fs::read(&out).map_err(|e| e.to_string())?;
    let stderr = std::fs::read(&err).map_err(|e| e.to_string())?;
    Ok((status, stdout, stderr))
}

fn describe(st: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (st.code(), st.signal()) {
        (Some(c), _) => format!("code {c}"),
        (None, Some(s)) => format!("signal {s}"),
        _ => "unknown".to_owned(),
    }
}

fn sha256(b: &[u8]) -> String {
    let d = Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// Ensure `p` exists as a directory.
pub fn ensure_dir(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}
