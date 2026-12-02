// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! `inet_aton` and `inet_pton` with musl semantics.

use super::*;

/// musl `inet_aton`: up to four parts (`a`, `a.b`, `a.b.c`, `a.b.c.d`), each
/// decimal, octal (`0…`) or hex (`0x…`); nothing may follow the address.
///
/// ```
/// use std::net::Ipv4Addr;
/// use udpxy_core::cstr::inet_aton;
/// assert_eq!(inet_aton("239.1.1.1"), Some(Ipv4Addr::new(239, 1, 1, 1)));
/// assert_eq!(inet_aton("0x7f.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
/// assert_eq!(inet_aton("1.2.3.4 "), None);
/// ```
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
