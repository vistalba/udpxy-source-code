//! Entry point: dispatches on the program name like `chipmunk/main.c`.
//! `udpxy` runs the relay daemon, `udpxrec` the recorder (P4/P5).

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv0 = std::env::args_os().next().unwrap_or_default();
    let name = Path::new(&argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    match name.as_str() {
        "udpxy" | "udpxrec" => {
            eprintln!("{name}: Rust port not implemented yet (see rust/MIGRATION_PLAN.md)");
            ExitCode::FAILURE
        }
        _ => {
            eprintln!("{name}: unsupported application name");
            ExitCode::FAILURE
        }
    }
}
