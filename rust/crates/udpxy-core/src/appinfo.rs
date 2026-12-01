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
pub const IPV4_ALL: &str = "0.0.0.0";

/// `get_sysinfo`: `sysname release machine` from `uname(2)`.
pub fn sysinfo() -> String {
    // SAFETY: utsname is plain data; uname fills it with NUL-terminated strings.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return String::new();
        }
        let f = |a: &[libc::c_char]| {
            let bytes: Vec<u8> = a
                .iter()
                .take_while(|&&c| c != 0)
                .map(|&c| c as u8)
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        format!("{} {} {}", f(&u.sysname), f(&u.release), f(&u.machine))
    }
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
