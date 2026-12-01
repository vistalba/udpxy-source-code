//! Entry point: dispatches on the program name like `chipmunk/main.c`.
//! `udpxy` runs the relay daemon, `udpxrec` the recorder.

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

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let argv0 = args.first().cloned().unwrap_or_default();
    let app = Path::new(&argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rc = match app.as_str() {
        "udpxy" => udpxy::main(&args),
        "udpxrec" => udpxrec::main(&args),
        "udpxy-healthcheck" => healthcheck::main(&args),
        _ => {
            eprint_raw(&format!("Unsupported udpxy module [{app}]\n"));
            1
        }
    };
    std::process::exit(rc);
}
