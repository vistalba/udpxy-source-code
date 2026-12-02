// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! `strtol`, `atoi`, `strtod` with musl semantics.

use super::*;

/// Result of [`strtol`]: the value, the number of bytes consumed (0 if no
/// conversion was performed) and whether `errno` would be set (`ERANGE`, or
/// `EINVAL` when nothing was converted — musl behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrtolResult {
    /// Converted value (clamped like C on overflow).
    pub value: CLong,
    /// Bytes consumed (0 when nothing was converted).
    pub consumed: usize,
    /// `errno` would be set (`ERANGE`, or `EINVAL` on musl when nothing was converted).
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

pub(crate) fn range_check(v: f64, nonzero: bool) -> Result<f64, RangeError> {
    if v.is_infinite() || (v == 0.0 && nonzero) || (v != 0.0 && v.abs() < f64::MIN_POSITIVE) {
        Err(RangeError)
    } else {
        Ok(v)
    }
}

/// Hexadecimal float after `0x`: `h[.h][p[sign]d]`; `0x` alone is `0`.
pub(crate) fn hexfloat(rest: &[u8]) -> Result<f64, RangeError> {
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
pub(crate) fn strtoul0(s: &[u8]) -> (CULong, usize) {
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
