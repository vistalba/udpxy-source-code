// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Network and process helpers of the harness: ports, connections with
//! timeouts, multicast sending, child processes.

use super::*;

/// A free TCP port, never handed out twice in this run (cases run in parallel).
pub(crate) fn free_port() -> Result<u16, String> {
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

pub(crate) fn wait_listening(port: u16, child: &mut Child) -> Result<(), String> {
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

pub(crate) fn connect(port: Option<u16>) -> Result<TcpStream, String> {
    let port = port.ok_or("request step needs a server")?;
    // The server was seen listening; a refused connect under heavy load (all
    // cases in parallel, instrumented debug builds) is retried for up to 1 s.
    let start = Instant::now();
    let s = loop {
        match TcpStream::connect((LOCALHOST, port)) {
            Ok(s) => break s,
            Err(e)
                if e.kind() == ErrorKind::ConnectionRefused
                    && start.elapsed() < Duration::from_secs(1) =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("connect: {e}")),
        }
    };
    s.set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(|e| e.to_string())?;
    Ok(s)
}

pub(crate) fn read_until_eof(s: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, String> {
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

pub(crate) fn read_header(s: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, String> {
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

pub(crate) fn read_idle(s: &mut TcpStream, idle: Duration) -> Result<(Vec<u8>, bool), String> {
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
pub(crate) fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

pub(crate) fn send_mcast(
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

pub(crate) fn terminate(child: &Child) {
    crate::sigterm(child.id());
}

/// Spawn with stdout/stderr redirected to files in the workdir. Files instead of
/// pipes: forked relay children may inherit and keep the descriptors open.
pub(crate) fn spawn(mut cmd: Command, ctx: &Ctx<'_>) -> Result<Spawned, String> {
    let out = ctx.workdir.join("stdout.log");
    let err = ctx.workdir.join("stderr.log");
    let fo = std::fs::File::create(&out).map_err(|e| e.to_string())?;
    let fe = std::fs::File::create(&err).map_err(|e| e.to_string())?;
    cmd.stdout(fo).stderr(fe);
    let child = cmd.spawn().map_err(|e| format!("spawn: {e}"))?;
    Ok(Spawned { child, out, err })
}

pub(crate) struct Spawned {
    pub(crate) child: Child,
    pub(crate) out: PathBuf,
    pub(crate) err: PathBuf,
}

/// Wait for exit (killing after `timeout`), then return status, stdout, stderr.
pub(crate) fn wait_output(
    sp: Spawned,
    timeout: Duration,
) -> Result<(String, Vec<u8>, Vec<u8>), String> {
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

pub(crate) fn describe(st: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (st.code(), st.signal()) {
        (Some(c), _) => format!("code {c}"),
        (None, Some(s)) => format!("signal {s}"),
        _ => "unknown".to_owned(),
    }
}

pub(crate) fn sha256(b: &[u8]) -> String {
    let d = Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}
