//! C library semantics the original relies on (`atoi`, `strtol`, `strtod`,
//! `inet_aton`, `strerror`), re-implemented so that parsing behaves exactly like
//! the C build on the same platform.

use std::ffi::CStr;
use std::net::Ipv4Addr;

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

/// Result of [`strtol`]: the value (saturated like glibc), the number of bytes
/// consumed (0 if no digits were found) and whether the value overflowed (`ERANGE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrtolResult {
    pub value: libc::c_long,
    pub consumed: usize,
    pub overflow: bool,
}

/// C `strtol(s, &end, 10)`.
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
    let digits_start = i;
    let mut acc: i128 = 0;
    let mut overflow = false;
    while i < s.len() && s[i].is_ascii_digit() {
        if !overflow {
            acc = acc * 10 + i128::from(s[i] - b'0');
            if acc > i128::from(libc::c_long::MAX) + 1 {
                overflow = true;
            }
        }
        i += 1;
    }
    if i == digits_start {
        return StrtolResult {
            value: 0,
            consumed: 0,
            overflow: false,
        };
    }
    let signed = if neg { -acc } else { acc };
    let (value, overflow) = if overflow || signed > i128::from(libc::c_long::MAX) {
        (
            if neg {
                libc::c_long::MIN
            } else {
                libc::c_long::MAX
            },
            true,
        )
    } else if signed < i128::from(libc::c_long::MIN) {
        (libc::c_long::MIN, true)
    } else {
        // INFALLIBLE: range checked above.
        (libc::c_long::try_from(signed).unwrap_or(0), false)
    };
    StrtolResult {
        value,
        consumed: i,
        overflow,
    }
}

/// glibc `atoi`: `(int) strtol(s, NULL, 10)` (truncating cast).
pub fn atoi(s: &[u8]) -> i32 {
    strtol(s).value as i32
}

/// The pattern used by the original's environment readers:
/// `v = strtol(s, &end, 10); if (errno) default; if (*end == 0) v; else default`.
/// Note: an empty string yields `Some(0)` (no digits, `*end == 0`).
pub fn strtol_whole(s: &str) -> Option<libc::c_long> {
    let b = s.as_bytes();
    let r = strtol(b);
    if r.overflow {
        return None;
    }
    if r.consumed == 0 {
        // No conversion: end == s; accepted only if the string is empty.
        return if b.is_empty() { Some(0) } else { None };
    }
    if r.consumed == b.len() {
        Some(r.value)
    } else {
        None
    }
}

/// `ERANGE` from [`strtod_decimal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeError;

/// Widen a C integer (whose width depends on the target) to `i64`.
pub fn widen<T: Into<i64>>(v: T) -> i64 {
    v.into()
}

/// C `strtod` for the inputs `a2double` can pass (no letters): leading blanks,
/// optional sign, decimal digits with an optional fraction. Returns `Err(())`
/// when C would set `ERANGE` (overflow or underflow).
pub fn strtod_decimal(s: &[u8]) -> Result<f64, RangeError> {
    let s = c_str(s);
    let mut i = 0;
    while i < s.len() && is_c_space(s[i]) {
        i += 1;
    }
    let start = i;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        i += 1;
    }
    let int_start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    let mut ndigits = i - int_start;
    if i < s.len() && s[i] == b'.' {
        let frac_start = i + 1;
        let mut j = frac_start;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
        ndigits += j - frac_start;
        if ndigits > 0 {
            i = j;
        }
    }
    if ndigits == 0 {
        return Ok(0.0);
    }
    let text = std::str::from_utf8(&s[start..i]).map_err(|_| RangeError)?;
    let text = text.strip_suffix('.').unwrap_or(text);
    let v: f64 = text.parse().map_err(|_| RangeError)?;
    if v.is_infinite() {
        return Err(RangeError);
    }
    let has_nonzero = s[start..i].iter().any(|&c| (b'1'..=b'9').contains(&c));
    if (v == 0.0 && has_nonzero) || (v != 0.0 && v.abs() < f64::MIN_POSITIVE) {
        return Err(RangeError);
    }
    Ok(v)
}

/// glibc `inet_aton`: accepts `a`, `a.b`, `a.b.c`, `a.b.c.d` with decimal,
/// octal (`0…`) or hex (`0x…`) parts; trailing whitespace ends the address.
pub fn inet_aton(s: &str) -> Option<Ipv4Addr> {
    let b = s.as_bytes();
    let mut parts: Vec<u32> = Vec::with_capacity(4);
    let mut i = 0;
    loop {
        if i >= b.len() || !b[i].is_ascii_digit() {
            return None;
        }
        let (base, mut j) = if b[i] == b'0' {
            if i + 1 < b.len() && (b[i + 1] == b'x' || b[i + 1] == b'X') {
                (16u64, i + 2)
            } else {
                (8u64, i + 1)
            }
        } else {
            (10u64, i)
        };
        let mut val: u64 = 0;
        while let Some(&c) = b.get(j) {
            let d = match c {
                b'0'..=b'9' if base != 8 || c < b'8' => u64::from(c - b'0'),
                b'a'..=b'f' if base == 16 => u64::from(c - b'a' + 10),
                b'A'..=b'F' if base == 16 => u64::from(c - b'A' + 10),
                _ => break,
            };
            val = val.saturating_mul(base).saturating_add(d);
            if val > u64::from(u32::MAX) {
                return None;
            }
            j += 1;
        }
        // INFALLIBLE: val <= u32::MAX checked in the loop.
        parts.push(u32::try_from(val).unwrap_or(u32::MAX));
        i = j;
        match b.get(i) {
            Some(b'.') => {
                if parts.len() >= 4 {
                    return None;
                }
                i += 1;
            }
            None => break,
            Some(&c) if is_c_space(c) => break,
            Some(_) => return None,
        }
    }
    let v = match parts.as_slice() {
        [a] => *a,
        [a, b2] if *a <= 0xff && *b2 <= 0x00ff_ffff => (a << 24) | b2,
        [a, b2, c] if *a <= 0xff && *b2 <= 0xff && *c <= 0xffff => (a << 24) | (b2 << 16) | c,
        [a, b2, c, d] if *a <= 0xff && *b2 <= 0xff && *c <= 0xff && *d <= 0xff => {
            (a << 24) | (b2 << 16) | (c << 8) | d
        }
        _ => return None,
    };
    Some(Ipv4Addr::from(v))
}

/// `inet_pton(AF_INET, …)`: strict dotted quad without leading zeros.
pub fn inet_pton(s: &str) -> Option<Ipv4Addr> {
    s.parse().ok()
}

/// C `strerror(errno)`.
pub fn strerror(errno: i32) -> String {
    // SAFETY: strerror returns a pointer to a NUL-terminated string that stays
    // valid until the next strerror call; the process is single-threaded
    // (ADR-002) and the string is copied immediately.
    unsafe {
        let p = libc::strerror(errno);
        if p.is_null() {
            return format!("Unknown error {errno}");
        }
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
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
    fn atoi_like_glibc() {
        assert_eq!(atoi(b"4022"), 4022);
        assert_eq!(atoi(b"  -12xyz"), -12);
        assert_eq!(atoi(b"abc"), 0);
        assert_eq!(atoi(b"5000/"), 5000);
        assert_eq!(atoi(b"+7"), 7);
        assert_eq!(atoi(b""), 0);
    }

    #[test]
    fn strtol_whole_env_pattern() {
        assert_eq!(strtol_whole("5"), Some(5));
        assert_eq!(strtol_whole(""), Some(0));
        assert_eq!(strtol_whole("5 "), None);
        assert_eq!(strtol_whole(" 5"), Some(5));
        assert_eq!(strtol_whole("abc"), None);
        assert_eq!(strtol_whole("99999999999999999999999"), None);
    }

    #[test]
    fn strtod_decimal_cases() {
        assert_eq!(strtod_decimal(b"1.5"), Ok(1.5));
        assert_eq!(strtod_decimal(b" 10 "), Ok(10.0));
        assert_eq!(strtod_decimal(b"5."), Ok(5.0));
        assert_eq!(strtod_decimal(b".5"), Ok(0.5));
        assert_eq!(strtod_decimal(b"-"), Ok(0.0));
        assert_eq!(strtod_decimal(b""), Ok(0.0));
        assert_eq!(strtod_decimal("9".repeat(400).as_bytes()), Err(RangeError));
    }

    #[test]
    fn inet_aton_forms() {
        assert_eq!(inet_aton("127.0.0.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("127.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("0x7f.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("010.0.0.1"), Some(Ipv4Addr::new(8, 0, 0, 1)));
        assert_eq!(inet_aton("1.2.3.4 junk"), Some(Ipv4Addr::new(1, 2, 3, 4)));
        assert_eq!(inet_aton("256.1.1.1"), None);
        assert_eq!(inet_aton("eth0"), None);
        assert_eq!(inet_aton(""), None);
        assert_eq!(inet_aton("1.2.3.4.5"), None);
        assert_eq!(inet_aton("08"), None);
    }

    #[test]
    fn inet_pton_strict() {
        assert!(inet_pton("239.1.1.1").is_some());
        assert!(inet_pton("239.1.1").is_none());
        assert!(inet_pton("foo").is_none());
    }
}
