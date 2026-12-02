// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `cargo xtask`: project automation in Rust (no shell scripts).
//!
//! - `setcap FILE`            give FILE the permitted file capability
//!   `cap_net_bind_service` (used by the Dockerfile; replaces `setcap(8)`)
//! - `licenses DIR [TARGET]` license files for the image (GPL, NOTICE,
//!   third-party license texts)
//! - `docker-check [IMAGE]`   build the image and prove the drop-in: every
//!   recorded case against the binary from the image (also arm64/arm/v7 under
//!   QEMU with `ARCHES="arm64 arm/v7"`), plus container smoke tests
//! - `clients [IMAGE]`        real players/engines (ffmpeg/ffprobe as used by
//!   Jellyfin and Plex, VLC, iOS AppleCoreMedia requests, a browser) against
//!   the image or the local release build
//!
//! Extra `docker build` flags (e.g. proxies) come from `DOCKER_BUILD_FLAGS`.

mod clients;
mod docker;
mod licenses;
mod setcap;
mod util;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("setcap") => match args.get(1) {
            Some(f) => setcap::net_bind_service(f),
            None => Err("usage: cargo xtask setcap FILE".to_owned()),
        },
        Some("licenses") => match args.get(1) {
            Some(d) => licenses::write(d, args.get(2).map(String::as_str)),
            None => Err("usage: cargo xtask licenses DIR [TARGET]".to_owned()),
        },
        Some("docker-check") => {
            docker::check(args.get(1).map_or("udpxy-rust:test", String::as_str))
        }
        Some("clients") => clients::matrix(args.get(1).map(String::as_str)),
        _ => Err(
            "usage: cargo xtask (setcap FILE | docker-check [IMAGE] | clients [IMAGE])".to_owned(),
        ),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}
