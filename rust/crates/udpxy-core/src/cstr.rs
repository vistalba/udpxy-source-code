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

/// C `long` on this target (64-bit on x86_64/aarch64, 32-bit on armv7).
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

/// Result of [`strtol`]: the value, the number of bytes consumed (0 if no
/// conversion was performed) and whether `errno` would be set (`ERANGE`, or
/// `EINVAL` when nothing was converted — musl behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrtolResult {
    pub value: CLong,
    pub consumed: usize,
    pub errno_set: bool,
}

/// musl `strtol(s, &end, 10)`.
pub fn strtol(s: &[u8]) -> StrtolResult {
    let s = c_str(s);
    let mut i = 0;
    while i < s.len() && is_c_space(s[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let start = i;
    let mut acc: i128 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        if acc <= i128::from(CLong::MAX) + 1 {
            acc = acc * 10 + i128::from(s[i] - b'0');
        }
        i += 1;
    }
    if i == start {
        return StrtolResult {
            value: 0,
            consumed: 0,
            errno_set: true,
        };
    }
    let signed = if neg { -acc } else { acc };
    match CLong::try_from(signed) {
        Ok(value) => StrtolResult {
            value,
            consumed: i,
            errno_set: false,
        },
        Err(_) => StrtolResult {
            value: if neg { CLong::MIN } else { CLong::MAX },
            consumed: i,
            errno_set: true,
        },
    }
}

/// musl `atoi`: accumulates in `int` with wrap-around (no range check).
pub fn atoi(s: &[u8]) -> i32 {
    let s = c_str(s);
    let mut i = 0;
    while i < s.len() && is_c_space(s[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut n: i32 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        n = n.wrapping_mul(10).wrapping_sub(i32::from(s[i] - b'0'));
        i += 1;
    }
    if neg { n } else { n.wrapping_neg() }
}

/// The pattern used by the original's environment readers:
/// `v = strtol(s, &end, 10); if (errno) default; if (*end == 0) v; else default`.
pub fn strtol_whole(s: &str) -> Option<CLong> {
    let b = c_str(s.as_bytes());
    let r = strtol(b);
    if r.errno_set || r.consumed != b.len() {
        None
    } else {
        Some(r.value)
    }
}

/// `errno` from [`strtod`] (`ERANGE` or, for no conversion, `EINVAL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeError;

/// musl `strtod(s, NULL)`: decimal and hexadecimal floats, `inf`, `nan`.
/// `Err` when musl sets `errno`.
pub fn strtod(s: &[u8]) -> Result<f64, RangeError> {
    let s = c_str(s);
    let mut i = 0;
    while i < s.len() && is_c_space(s[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let sign = if neg { -1.0 } else { 1.0 };
    let rest = &s[i..];
    let lower: Vec<u8> = rest.iter().take(8).map(u8::to_ascii_lowercase).collect();
    if lower.starts_with(b"inf") {
        return Ok(sign * f64::INFINITY);
    }
    if lower.starts_with(b"nan") {
        return Ok(f64::NAN);
    }
    if lower.starts_with(b"0x") {
        return hexfloat(&rest[2..]).map(|v| sign * v);
    }
    // decimal: digits [. digits] [e [sign] digits]
    let mut j = 0;
    let mut text = String::new();
    let mut ndigits = 0;
    let mut nonzero = false;
    while j < rest.len() && rest[j].is_ascii_digit() {
        nonzero |= rest[j] != b'0';
        text.push(char::from(rest[j]));
        ndigits += 1;
        j += 1;
    }
    if j < rest.len() && rest[j] == b'.' {
        text.push('.');
        j += 1;
        while j < rest.len() && rest[j].is_ascii_digit() {
            nonzero |= rest[j] != b'0';
            text.push(char::from(rest[j]));
            ndigits += 1;
            j += 1;
        }
    }
    if ndigits == 0 {
        return Err(RangeError);
    }
    if j < rest.len() && (rest[j] == b'e' || rest[j] == b'E') {
        let mut k = j + 1;
        let mut exp = String::from("e");
        if k < rest.len() && (rest[k] == b'+' || rest[k] == b'-') {
            exp.push(char::from(rest[k]));
            k += 1;
        }
        let digits_start = k;
        while k < rest.len() && rest[k].is_ascii_digit() {
            exp.push(char::from(rest[k]));
            k += 1;
        }
        if k > digits_start {
            text.push_str(&exp);
        }
    }
    if text.starts_with('.') {
        text.insert(0, '0');
    }
    if text.ends_with('.') {
        text.push('0');
    }
    let v: f64 = text.parse().map_err(|_| RangeError)?;
    range_check(v, nonzero).map(|v| sign * v)
}

fn range_check(v: f64, nonzero: bool) -> Result<f64, RangeError> {
    if v.is_infinite() || (v == 0.0 && nonzero) || (v != 0.0 && v.abs() < f64::MIN_POSITIVE) {
        Err(RangeError)
    } else {
        Ok(v)
    }
}

/// Hexadecimal float after `0x`: `h[.h][p[sign]d]`; `0x` alone is `0`.
fn hexfloat(rest: &[u8]) -> Result<f64, RangeError> {
    let mut mant: u64 = 0;
    let mut exp: i64 = 0;
    let mut any = false;
    let mut nonzero = false;
    let mut j = 0;
    let mut frac = false;
    while j < rest.len() {
        let c = rest[j];
        if c == b'.' && !frac {
            frac = true;
            j += 1;
            continue;
        }
        let Some(d) = char::from(c).to_digit(16) else {
            break;
        };
        any = true;
        nonzero |= d != 0;
        if mant >> 60 == 0 {
            mant = mant * 16 + u64::from(d);
            if frac {
                exp -= 4;
            }
        } else if !frac {
            exp += 4;
        }
        j += 1;
    }
    if !any {
        return Ok(0.0);
    }
    if j < rest.len() && (rest[j] == b'p' || rest[j] == b'P') {
        let mut k = j + 1;
        let mut eneg = false;
        if k < rest.len() && (rest[k] == b'+' || rest[k] == b'-') {
            eneg = rest[k] == b'-';
            k += 1;
        }
        let start = k;
        let mut e: i64 = 0;
        while k < rest.len() && rest[k].is_ascii_digit() {
            e = (e * 10 + i64::from(rest[k] - b'0')).min(100_000);
            k += 1;
        }
        if k > start {
            exp += if eneg { -e } else { e };
        }
    }
    let exp = i32::try_from(exp.clamp(-100_000, 100_000)).unwrap_or(0);
    range_check((mant as f64) * 2f64.powi(exp), nonzero)
}

/// musl `strtoul(s, &end, 0)` for a string starting with a digit:
/// (value saturated to `unsigned long`, bytes consumed).
fn strtoul0(s: &[u8]) -> (CULong, usize) {
    let (base, mut i) = if s.first() == Some(&b'0') {
        if s.len() > 2 && (s[1] == b'x' || s[1] == b'X') && char::from(s[2]).is_ascii_hexdigit() {
            (16u32, 2)
        } else {
            (8u32, 0)
        }
    } else {
        (10u32, 0)
    };
    let mut v: CULong = 0;
    let mut overflow = false;
    let start = i;
    while let Some(d) = s.get(i).and_then(|&c| char::from(c).to_digit(base)) {
        match v
            .checked_mul(CULong::from(base))
            .and_then(|x| x.checked_add(CULong::from(d)))
        {
            Some(x) => v = x,
            None => overflow = true,
        }
        i += 1;
    }
    if i == start {
        // "0x" without hex digit: only the "0" is converted
        return (0, 1);
    }
    (if overflow { CULong::MAX } else { v }, i)
}

/// musl `inet_aton`: up to four parts (`a`, `a.b`, `a.b.c`, `a.b.c.d`), each
/// decimal, octal (`0…`) or hex (`0x…`); nothing may follow the address.
pub fn inet_aton(s: &str) -> Option<Ipv4Addr> {
    let mut b = c_str(s.as_bytes());
    let mut a: [CULong; 4] = [0; 4];
    let mut i = 0;
    loop {
        if i == 4 || !b.first().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        let (v, n) = strtoul0(b);
        a[i] = v;
        match b.get(n) {
            None => break,
            Some(b'.') => {
                b = &b[n + 1..];
                i += 1;
            }
            Some(_) => return None,
        }
    }
    let mut p: [u64; 4] = [wide_ul(a[0]), wide_ul(a[1]), wide_ul(a[2]), wide_ul(a[3])];
    if i == 0 {
        p[1] = p[0] & 0x00ff_ffff;
        p[0] >>= 24;
    }
    if i <= 1 {
        p[2] = p[1] & 0xffff;
        p[1] >>= 16;
    }
    if i <= 2 {
        p[3] = p[2] & 0xff;
        p[2] >>= 8;
    }
    let mut out = [0u8; 4];
    for (o, v) in out.iter_mut().zip(p) {
        *o = u8::try_from(v).ok()?;
    }
    Some(Ipv4Addr::from(out))
}

/// musl `inet_pton(AF_INET, …)`: exactly four decimal parts of 1–3 digits,
/// no leading zeros, each ≤ 255.
pub fn inet_pton(s: &str) -> Option<Ipv4Addr> {
    let b = c_str(s.as_bytes());
    let mut out = [0u8; 4];
    let mut pos = 0;
    for (i, o) in out.iter_mut().enumerate() {
        let mut v: u32 = 0;
        let mut j = 0;
        while j < 3 && b.get(pos + j).is_some_and(u8::is_ascii_digit) {
            v = v * 10 + u32::from(b[pos + j] - b'0');
            j += 1;
        }
        if j == 0 || (j > 1 && b[pos] == b'0') || v > 255 {
            return None;
        }
        *o = u8::try_from(v).ok()?;
        match b.get(pos + j) {
            None if i == 3 => return Some(Ipv4Addr::from(out)),
            Some(b'.') if i < 3 => pos += j + 1,
            _ => return None,
        }
    }
    None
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
