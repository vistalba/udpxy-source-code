// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Version and identity strings (`extrn.c`, `mk_app_info`).
//!
//! The values mirror `chipmunk/VERSION`, `BUILD`, `PATCH` and `BLDTYPE`; a unit
//! test keeps them in sync when the C tree is present.

/// Version of the original udpxy this port is based on.
pub const VERSION: &str = "1.0";
/// Build number of the original.
pub const BUILDNUM: i32 = 25;
/// Patch level of the original.
pub const PATCH: i32 = 2;
/// Build type shown in the version banner.
pub const BUILD_TYPE: &str = "prod";
/// The default `make` target builds with `TRACE_MODULE` → "standard".
pub const COMPILE_MODE: &str = "standard";
/// Copyright notice of the original, shown in the usage text.
pub const COPYRIGHT_NOTICE: &str =
    "udpxy and udpxrec are Copyright (C) 2008-2018 Pavel V. Cherenkov and licensed under GNU GPLv3";
/// Maintainer line of the usage text (the original's contact line named the
/// original author's support channels).
pub const PORT_NOTICE: &str =
    "Rust port Copyright (C) 2026 vistalba: https://github.com/vistalba/udpxy-source-code";
/// The IPv4 wildcard address (`INADDR_ANY`) as text.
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
