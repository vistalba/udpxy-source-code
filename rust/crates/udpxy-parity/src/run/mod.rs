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

mod io;
pub(crate) use io::*;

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
    // Coverage runs: instrumented binaries write their profiles here.
    if let Some(v) = std::env::var_os("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", v);
    }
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

/// Ensure `p` exists as a directory.
pub fn ensure_dir(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}
