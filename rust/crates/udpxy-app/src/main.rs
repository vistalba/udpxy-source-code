// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Entry point: dispatches on the program name like `chipmunk/main.c`.
//! `udpxy` runs the relay daemon, `udpxrec` the recorder,
//! `udpxy-healthcheck` the container health probe and `udpxy-relay` (started
//! by the daemon only) serves one client.

mod getopt;
mod healthcheck;
mod stream;
mod sys;
mod udpxrec;
mod udpxy;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;

/// Write to stderr, ignoring errors (stderr may be closed after daemonize).
pub(crate) fn eprint_raw(s: &str) {
    let _ = std::io::stderr().write_all(s.as_bytes());
}

/// `udpxy` without arguments takes them from `UDPXY_OPTS`, split at
/// whitespace like the original image's `sh -c "udpxy ${UDPXY_OPTS}"` (the
/// image has no shell).
fn with_env_opts(mut args: Vec<OsString>) -> Vec<OsString> {
    if args.len() == 1 {
        if let Some(opts) = std::env::var_os("UDPXY_OPTS") {
            args.extend(
                opts.to_string_lossy()
                    .split_ascii_whitespace()
                    .map(OsString::from),
            );
        }
    }
    args
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let argv0 = args.first().cloned().unwrap_or_default();
    let app = Path::new(&argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rc = match app.as_str() {
        "udpxy" => udpxy::main(&with_env_opts(args)),
        "udpxrec" => udpxrec::main(&args),
        "udpxy-healthcheck" => healthcheck::main(&args),
        udpxy::relay::ARGV0 => udpxy::relay::main(&args),
        _ => {
            eprint_raw(&format!("Unsupported udpxy module [{app}]\n"));
            1
        }
    };
    std::process::exit(rc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_opts_only_without_args() {
        let a = vec![OsString::from("udpxy"), OsString::from("-p")];
        assert_eq!(with_env_opts(a.clone()), a);
    }
}
