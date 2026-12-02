// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)

//! `cargo xtask licenses DIR [TARGET]`: the license files shipped with the
//! binary (`/usr/share/licenses/udpxy-rust/` in the image): `LICENSE` (GPL),
//! `NOTICE` (attribution) and `THIRD-PARTY-LICENSES.txt` with the license
//! texts of every crate linked into `udpxy`, the Rust standard library and
//! musl libc.

use crate::util::{root, run};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn registry_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")))
        .unwrap_or_default();
    std::fs::read_dir(home.join("registry/src"))
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn license_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .filter(|p| {
                    let n = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_ascii_uppercase())
                        .unwrap_or_default();
                    ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"]
                        .iter()
                        .any(|k| n.starts_with(k))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn write(out: &str, target: Option<&str>) -> Result<(), String> {
    let out = Path::new(out);
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let repo = root().join("..");
    for f in ["LICENSE", "NOTICE"] {
        std::fs::copy(repo.join(f), out.join(f)).map_err(|e| format!("{f}: {e}"))?;
    }
    let mut tree = Command::new("cargo");
    tree.args([
        "tree",
        "-q",
        "-e",
        "normal",
        "-p",
        "udpxy-app",
        "--prefix",
        "none",
    ])
    .args(["--format", "{p}|{l}"])
    .current_dir(root());
    if let Some(t) = target {
        tree.args(["--target", t]);
    }
    let list = run(&mut tree)?;
    let mut crates: Vec<(String, String, String)> = list
        .lines()
        .filter(|l| !l.contains("(/") && !l.contains("(*)"))
        .filter_map(|l| {
            let (p, lic) = l.split_once('|')?;
            let (name, ver) = p.split_once(" v")?;
            Some((name.to_owned(), ver.trim().to_owned(), lic.to_owned()))
        })
        .collect();
    crates.sort();
    crates.dedup();
    let regs = registry_dirs();
    let mut txt = String::from(
        "Third-party software linked into udpxy-rust\n============================================\n",
    );
    for (name, ver, lic) in &crates {
        let _ = write!(txt, "\n\n### {name} {ver} — {lic}\n");
        let dir = regs
            .iter()
            .map(|r| r.join(format!("{name}-{ver}")))
            .find(|d| d.is_dir())
            .ok_or_else(|| format!("source of {name} {ver} not found"))?;
        let files = license_files(&dir);
        if files.is_empty() {
            return Err(format!("{name} {ver}: no license file"));
        }
        for f in files {
            let body = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            let fname = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let _ = write!(txt, "\n--- {fname} ---\n{body}\n");
        }
    }
    let sysroot = run(Command::new("rustc").args(["--print", "sysroot"]))?;
    let doc = Path::new(sysroot.trim()).join("share/doc/rust");
    let read = |f: &str| {
        std::fs::read_to_string(doc.join("licenses").join(f)).map_err(|e| format!("{f}: {e}"))
    };
    let (mit, apache) = (read("MIT.txt")?, read("Apache-2.0.txt")?);
    let _ = write!(
        txt,
        "\n\n### Rust standard library — MIT OR Apache-2.0\n\n\
         Copyright (c) The Rust Project Contributors\n\n--- MIT ---\n{mit}\n--- Apache-2.0 ---\n{apache}\n\
         \n\n### IANA time zone database (/usr/share/zoneinfo) — public domain\n\n\
         Data from https://www.iana.org/time-zones; in the public domain.\n\
         \n\n### musl libc (statically linked by the Rust standard library) — MIT\n\n\
         Copyright (C) 2005-2020 Rich Felker, et al.\n\n{mit}\n"
    );
    std::fs::write(out.join("THIRD-PARTY-LICENSES.txt"), txt).map_err(|e| e.to_string())?;
    println!(
        "{} crates + Rust std + musl → {}",
        crates.len(),
        out.display()
    );
    Ok(())
}
