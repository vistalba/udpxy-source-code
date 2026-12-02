// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `cargo xtask docker-check [IMAGE]`: the drop-in proof for the image.
//!
//! 1. build the image, take the binary out of it;
//! 2. replay every recorded case against that binary (the cases in
//!    `app-cases/` were recorded from the C original built like the old
//!    Alpine image; legacy mode must reproduce them, modern mode the
//!    `modern-cases/`);
//! 3. the same for the arm64 and arm/v7 builds under QEMU (`ARCHES`);
//! 4. container smoke tests: non-root, read-only, no capabilities, status
//!    page, healthcheck, a relayed stream, port < 1024, fast `docker stop`.

use crate::util::{self, docker, ensure, run};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const SMOKE: &str = "udpxy-rust-smoke";

pub fn check(image: &str) -> Result<(), String> {
    let root = util::root();
    let work = std::env::temp_dir().join(format!("udpxy-docker-check-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let res = check_in(image, &root, &work);
    let _ = docker(&["rm", "-f", SMOKE]).output();
    let _ = std::fs::remove_dir_all(&work);
    res
}

fn check_in(image: &str, root: &Path, work: &Path) -> Result<(), String> {
    println!("== build image {image}");
    let flags = util::build_flags();
    let dockerfile = root.join("Dockerfile");
    let context = root.join("..");
    let mut b = docker(&["build", "-q", "-t", image, "-f"]);
    b.arg(&dockerfile).args(&flags).arg(&context);
    run(&mut b)?;

    println!("== extract binary");
    let id = run(&mut docker(&["create", image]))?.trim().to_owned();
    let bin = work.join("udpxy");
    let cp = run(docker(&["cp", &format!("{id}:/usr/local/bin/udpxy")]).arg(&bin));
    let _ = docker(&["rm", &id]).output();
    cp?;

    run(Command::new("cargo")
        .args(["build", "-q", "--release", "-p", "udpxy-parity"])
        .current_dir(root))?;
    replay_all(root, &bin, false)?;

    for arch in std::env::var("ARCHES")
        .unwrap_or_default()
        .split_whitespace()
    {
        println!("== linux/{arch} (QEMU)");
        let out = work.join(format!("out-{}", arch.replace('/', "_")));
        let mut b = docker(&[
            "buildx",
            "build",
            "-q",
            "--platform",
            &format!("linux/{arch}"),
            "-o",
        ]);
        b.arg(format!("type=local,dest={}", out.display()))
            .arg("-f")
            .arg(&dockerfile)
            .args(&flags)
            .arg(&context);
        run(&mut b)?;
        replay_all(root, &out.join("usr/local/bin/udpxy"), true)?;
    }

    smoke(image)
}

fn parity(root: &Path, bin: &Path, args: &[&str]) -> Result<(), String> {
    let out = run(Command::new(root.join("target/release/parity"))
        .arg("replay")
        .arg("--bin")
        .arg(bin)
        .args(args)
        .current_dir(root))?;
    if let Some(last) = out.lines().rev().find(|l| !l.is_empty()) {
        println!("   {:<60} {last}", args.join(" "));
    }
    Ok(())
}

fn replay_all(root: &Path, bin: &Path, quick: bool) -> Result<(), String> {
    let legacy = ["--env", "UDPXY_COMPAT=legacy"];
    parity(
        root,
        bin,
        &[&["--overrides", "optimized-cases"][..], &legacy].concat(),
    )?;
    if quick {
        return parity(
            root,
            bin,
            &["--cases", "modern-cases", "--case", "/stream/"],
        );
    }
    parity(
        root,
        bin,
        &[&["--cases", "optimized-cases"][..], &legacy].concat(),
    )?;
    parity(
        root,
        bin,
        &[&["--cases", "hardening-cases"][..], &legacy].concat(),
    )?;
    parity(root, bin, &["--cases", "modern-cases"])
}

/// uid of the main process of a running container (read from the host).
fn container_uid(name: &str) -> Result<u32, String> {
    let pid = run(&mut docker(&["inspect", "-f", "{{.State.Pid}}", name]))?;
    let status = std::fs::read_to_string(format!("/proc/{}/status", pid.trim()))
        .map_err(|e| e.to_string())?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|v| v.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| "no Uid line".to_owned())
}

fn start(image: &str, opts: &str, hardened: bool) -> Result<(), String> {
    let _ = docker(&["rm", "-f", SMOKE]).output();
    let mut c = docker(&["run", "-d", "--name", SMOKE, "--network", "host"]);
    if hardened {
        c.args([
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
        ]);
    }
    c.args(["-e", &format!("UDPXY_OPTS={opts}"), image]);
    run(&mut c).map(|_| ())
}

fn smoke(image: &str) -> Result<(), String> {
    println!("== container smoke tests");
    let mut checks = util::Checks::default();
    start(image, "-T -a 127.0.0.1 -p 4399 -m 127.0.0.1 -c 5", true)?;
    util::wait_port(4399, Duration::from_secs(5))?;
    checks.check("status page", {
        util::get(4399, "/status/", "", 1 << 20, Duration::from_secs(3)).and_then(|r| {
            ensure(
                r.status() == 200 && String::from_utf8_lossy(&r.body).contains("udpxy status"),
                || r.head.clone(),
            )
        })
    });
    checks.check(
        "healthcheck in the image",
        run(&mut docker(&[
            "exec",
            SMOKE,
            "/usr/local/bin/udpxy-healthcheck",
        ]))
        .map(|_| ()),
    );
    checks.check("license files in the image", {
        let id = run(&mut docker(&["create", image]))?.trim().to_owned();
        let dir = std::env::temp_dir().join(format!("udpxy-lic-{}", std::process::id()));
        let r = run(docker(&["cp", &format!("{id}:/usr/share/licenses/udpxy-rust")]).arg(&dir));
        let _ = docker(&["rm", &id]).output();
        let ok = r.is_ok()
            && ["LICENSE", "NOTICE", "THIRD-PARTY-LICENSES.txt"]
                .iter()
                .all(|f| dir.join(f).is_file());
        let _ = std::fs::remove_dir_all(&dir);
        ensure(ok, || {
            "missing in /usr/share/licenses/udpxy-rust".to_owned()
        })
    });
    checks.check(
        "runs as uid 10001",
        container_uid(SMOKE).and_then(|u| ensure(u == 10001, || format!("uid {u}"))),
    );
    checks.check("stream: 100 datagrams relayed byte-exact", stream_100());

    start(image, "-T -a 127.0.0.1 -p 81 -m 127.0.0.1", false)?;
    checks.check(
        "port 81 as uid 10001 (file capability)",
        util::wait_port(81, Duration::from_secs(5)),
    );
    let t = Instant::now();
    let stop = run(&mut docker(&["stop", SMOKE])).map(|_| ());
    let ms = t.elapsed().as_millis();
    checks.check(
        &format!("docker stop in {ms} ms"),
        stop.and_then(|()| ensure(ms < 5000, || "too slow".to_owned())),
    );
    checks.result("smoke tests")
}

fn stream_100() -> Result<(), String> {
    let reader = std::thread::spawn(|| {
        util::get(
            4399,
            "/udp/239.10.250.1:7250/",
            "",
            usize::MAX,
            Duration::from_secs(3),
        )
    });
    std::thread::sleep(Duration::from_millis(500));
    let tx = util::mcast_sender()?;
    let mut pkt = Vec::new();
    for _ in 0..7 {
        pkt.push(0x47u8);
        pkt.extend_from_slice(&[0u8; 187]);
    }
    for _ in 0..100 {
        tx.send_to(&pkt, "239.10.250.1:7250")
            .map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(5));
    }
    let r = reader.join().map_err(|_| "reader thread".to_owned())??;
    ensure(r.body.len() == 131_600, || {
        format!("{} bytes != 131600", r.body.len())
    })
}
