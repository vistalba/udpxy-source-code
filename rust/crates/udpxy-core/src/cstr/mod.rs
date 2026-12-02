// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! C library semantics the original relies on — implemented in pure Rust.
//!
//! The functions reproduce **musl libc** (the C library of the Alpine image the
//! original runs in): `atoi`, `strtol`, `strtod`, `inet_aton`, `inet_pton` and
//! `strerror`. `tests/libc_golden.rs` checks them against 12 000+ results
//! recorded from musl. No C function is called.

use std::net::Ipv4Addr;

mod inet;
/// C `long` on this target (64-bit on x86_64/aarch64, 32-bit on armv7).
mod number;
pub use inet::*;
pub use number::*;

/// C `long` on this target (64 bits on 64-bit targets).
#[cfg(target_pointer_width = "64")]
pub type CLong = i64;

/// C `long` on this target (64-bit on x86_64/aarch64, 32-bit on armv7).
#[cfg(not(target_pointer_width = "64"))]
pub type CLong = i32;

/// C `unsigned long` on this target.
#[cfg(target_pointer_width = "64")]
pub type CULong = u64;

/// C `unsigned long` on this target.
#[cfg(not(target_pointer_width = "64"))]
pub type CULong = u32;

/// C `isspace` in the "C" locale.
pub fn is_c_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Bytes up to (not including) the first NUL — what a C function sees of a buffer.
pub fn c_str(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&b| b == 0) {
        Some(p) => &bytes[..p],
        None => bytes,
    }
}

/// `unsigned long` widened to 64 bits (it is 32 bits wide on 32-bit targets).
#[cfg(target_pointer_width = "64")]
fn wide_ul(x: CULong) -> u64 {
    x
}

/// `unsigned long` widened to 64 bits (it is 32 bits wide on 32-bit targets).
#[cfg(not(target_pointer_width = "64"))]
fn wide_ul(x: CULong) -> u64 {
    u64::from(x)
}

/// Widen a C integer (whose width depends on the target) to `i64`.
pub fn widen<T: Into<i64>>(v: T) -> i64 {
    v.into()
}

/// musl `strerror(errno)` texts.
pub fn strerror(errno: i32) -> String {
    let s = match errno {
        0 => "No error information",
        1 => "Operation not permitted",
        2 => "No such file or directory",
        3 => "No such process",
        4 => "Interrupted system call",
        5 => "I/O error",
        6 => "No such device or address",
        7 => "Argument list too long",
        8 => "Exec format error",
        9 => "Bad file descriptor",
        10 => "No child process",
        11 => "Resource temporarily unavailable",
        12 => "Out of memory",
        13 => "Permission denied",
        14 => "Bad address",
        16 => "Resource busy",
        17 => "File exists",
        18 => "Cross-device link",
        19 => "No such device",
        20 => "Not a directory",
        21 => "Is a directory",
        22 => "Invalid argument",
        23 => "Too many open files in system",
        24 => "No file descriptors available",
        25 => "Not a tty",
        26 => "Text file busy",
        27 => "File too large",
        28 => "No space left on device",
        29 => "Invalid seek",
        30 => "Read-only file system",
        31 => "Too many links",
        32 => "Broken pipe",
        33 => "Domain error",
        34 => "Result not representable",
        36 => "Filename too long",
        38 => "Function not implemented",
        40 => "Symbolic link loop",
        71 => "Protocol error",
        88 => "Not a socket",
        90 => "Message too large",
        92 => "Protocol not available",
        93 => "Protocol not supported",
        95 => "Not supported",
        97 => "Address family not supported by protocol",
        98 => "Address in use",
        99 => "Address not available",
        100 => "Network is down",
        101 => "Network unreachable",
        103 => "Connection aborted",
        104 => "Connection reset by peer",
        105 => "No buffer space available",
        107 => "Socket not connected",
        110 => "Operation timed out",
        111 => "Connection refused",
        113 => "Host is unreachable",
        122 => "Quota exceeded",
        _ => "No error information",
    };
    s.to_owned()
}

/// Copy at most `max` bytes of `s` (C `strncpy` into a buffer of `max + 1` with
/// forced termination), never splitting a UTF-8 sequence into invalid data.
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    String::from_utf8_lossy(&s.as_bytes()[..max]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        assert_eq!(atoi(b"4022"), 4022);
        assert_eq!(atoi(b"  -12xyz"), -12);
        assert_eq!(atoi(b"12\x0034"), 12);
        assert_eq!(strtol_whole("5"), Some(5));
        assert_eq!(strtol_whole(""), None);
        assert_eq!(strtol_whole(" 5"), Some(5));
        assert_eq!(strtol_whole("5 "), None);
        assert_eq!(strtod(b"1.5"), Ok(1.5));
        assert_eq!(strtod(b""), Err(RangeError));
        assert_eq!(inet_aton("127.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("1.2.3.4 "), None);
        assert_eq!(inet_pton("239.1.1.1"), Some(Ipv4Addr::new(239, 1, 1, 1)));
        assert_eq!(inet_pton("01.1.1.1"), None);
        assert_eq!(strerror(2), "No such file or directory");
    }
}
