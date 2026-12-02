// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Version and identity strings (`extrn.c`, `mk_app_info`).
//!
//! The values mirror `chipmunk/VERSION`, `BUILD`, `PATCH` and `BLDTYPE`; a unit
//! test keeps them in sync when the C tree is present.

pub const VERSION: &str = "1.0";
pub const BUILDNUM: i32 = 25;
pub const PATCH: i32 = 2;
pub const BUILD_TYPE: &str = "prod";
/// The default `make` target builds with `TRACE_MODULE` → "standard".
pub const COMPILE_MODE: &str = "standard";
pub const COPYRIGHT_NOTICE: &str =
    "udpxy and udpxrec are Copyright (C) 2008-2018 Pavel V. Cherenkov and licensed under GNU GPLv3";
pub const CONTACT: &str =
    "Email: support@udpxy.com; Telegram: GigaX-discussions; Google+: udpxy community";
/// Shown instead of [`CONTACT`] in modern mode: the Rust port is maintained
/// by vistalba, not by the original author.
pub const PORT_NOTICE: &str =
    "Rust port Copyright (C) 2026 vistalba: https://github.com/vistalba/udpxy-source-code";

/// Contact / maintainer line of the usage text.
pub fn contact() -> &'static str {
    if crate::compat::modern() {
        PORT_NOTICE
    } else {
        CONTACT
    }
}
pub const IPV4_ALL: &str = "0.0.0.0";

/// `get_sysinfo`: `sysname release machine` from `uname(2)`.
pub fn sysinfo() -> String {
    let u = rustix::system::uname();
    format!(
        "{} {} {}",
        u.sysname().to_string_lossy(),
        u.release().to_string_lossy(),
        u.machine().to_string_lossy()
    )
}

/// `mk_app_info` into the 80-byte `g_app_info` (at most 78 characters).
pub fn app_info(app: &str) -> String {
    let s = format!(
        "{app} {VERSION}-{BUILDNUM}.{PATCH} ({BUILD_TYPE}) {COMPILE_MODE} [{}]",
        sysinfo()
    );
    crate::cstr::truncate(&s, 78)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_c_version_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../chipmunk");
        let read = |f: &str| {
            std::fs::read_to_string(dir.join(f))
                .ok()
                .map(|s| s.trim().trim_matches('"').to_owned())
        };
        if let (Some(v), Some(b), Some(p), Some(t)) = (
            read("VERSION"),
            read("BUILD"),
            read("PATCH"),
            read("BLDTYPE"),
        ) {
            assert_eq!(v, VERSION);
            assert_eq!(b, BUILDNUM.to_string());
            assert_eq!(p, PATCH.to_string());
            assert_eq!(t, BUILD_TYPE);
        }
    }

    #[test]
    fn app_info_format() {
        assert!(app_info("udpxy").starts_with("udpxy 1.0-25.2 (prod) standard ["));
    }
}
