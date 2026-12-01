//! C library functions the original relies on (`atoi`, `strtol`, `strtod`,
//! `inet_aton`, `inet_pton`, `strerror`). They are called through the platform
//! libc (not re-implemented) because glibc and musl differ in edge cases; this
//! way the Rust build behaves exactly like a C build on the same libc.

use std::ffi::{CStr, CString};
use std::net::Ipv4Addr;

/// Bytes up to (not including) the first NUL — what a C function sees of a buffer.
pub fn c_str(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&b| b == 0) {
        Some(p) => &bytes[..p],
        None => bytes,
    }
}

/// NUL-terminated copy of `s` as C sees it (cut at the first NUL).
fn to_c(s: &[u8]) -> CString {
    CString::new(c_str(s)).unwrap_or_default()
}

/// Thread-local `errno`.
fn errno_ptr() -> *mut libc::c_int {
    // SAFETY: __errno_location (glibc and musl) returns the calling thread's
    // errno slot, valid for the life of the thread.
    unsafe { libc::__errno_location() }
}

/// Result of [`strtol`]: the value, the number of bytes consumed (0 if no
/// conversion was performed) and whether `errno` was set (`ERANGE`; musl also
/// sets `EINVAL` when nothing was converted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrtolResult {
    pub value: libc::c_long,
    pub consumed: usize,
    pub errno_set: bool,
}

/// C `strtol(s, &end, 10)` of the platform libc.
pub fn strtol(s: &[u8]) -> StrtolResult {
    let c = to_c(s);
    let mut end: *mut libc::c_char = std::ptr::null_mut();
    // SAFETY: c is a valid NUL-terminated string; end receives a pointer into it.
    let (value, err) = unsafe {
        *errno_ptr() = 0;
        let v = libc::strtol(c.as_ptr(), &mut end, 10);
        (v, *errno_ptr())
    };
    let consumed = if end.is_null() {
        0
    } else {
        (end as usize).saturating_sub(c.as_ptr() as usize)
    };
    StrtolResult {
        value,
        consumed,
        errno_set: err != 0,
    }
}

/// C `atoi` of the platform libc (glibc: `(int)strtol`, musl: wrapping int).
pub fn atoi(s: &[u8]) -> i32 {
    let c = to_c(s);
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::atoi(c.as_ptr()) }
}

/// The pattern used by the original's environment readers:
/// `v = strtol(s, &end, 10); if (errno) default; if (*end == 0) v; else default`.
/// Note: an empty string yields `Some(0)` (no digits, `*end == 0`).
pub fn strtol_whole(s: &str) -> Option<libc::c_long> {
    let b = c_str(s.as_bytes());
    let r = strtol(b);
    if r.errno_set {
        return None;
    }
    if r.consumed == b.len() || (r.consumed == 0 && b.is_empty()) {
        Some(r.value)
    } else {
        None
    }
}

/// `ERANGE` from [`strtod`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeError;

/// Widen a C integer (whose width depends on the target) to `i64`.
pub fn widen<T: Into<i64>>(v: T) -> i64 {
    v.into()
}

/// C `strtod(s, NULL)` of the platform libc; `Err` when `errno` is set.
pub fn strtod(s: &[u8]) -> Result<f64, RangeError> {
    let c = to_c(s);
    // SAFETY: c is a valid NUL-terminated string; a NULL end pointer is allowed.
    let (v, err) = unsafe {
        *errno_ptr() = 0;
        let v = libc::strtod(c.as_ptr(), std::ptr::null_mut());
        (v, *errno_ptr())
    };
    if err != 0 {
        Err(RangeError)
    } else {
        Ok(v)
    }
}

/// `inet_aton` of the platform libc (glibc accepts `a`, `a.b`, hex/octal parts
/// and trailing blanks; musl is stricter).
pub fn inet_aton(s: &str) -> Option<Ipv4Addr> {
    let c = to_c(s.as_bytes());
    let mut a = libc::in_addr { s_addr: 0 };
    // SAFETY: c is a valid C string and `a` a valid out-parameter.
    let ok = unsafe { inet_aton_c(c.as_ptr(), &mut a) } == 1;
    ok.then(|| Ipv4Addr::from(u32::from_be(a.s_addr)))
}

/// `inet_pton(AF_INET, …)` of the platform libc.
pub fn inet_pton(s: &str) -> Option<Ipv4Addr> {
    let c = to_c(s.as_bytes());
    let mut a = libc::in_addr { s_addr: 0 };
    // SAFETY: c is a valid C string; `a` has room for an IPv4 address.
    let ok = unsafe {
        inet_pton_c(
            libc::AF_INET,
            c.as_ptr(),
            (&mut a as *mut libc::in_addr).cast(),
        )
    } == 1;
    ok.then(|| Ipv4Addr::from(u32::from_be(a.s_addr)))
}

extern "C" {
    #[link_name = "inet_aton"]
    fn inet_aton_c(cp: *const libc::c_char, inp: *mut libc::in_addr) -> libc::c_int;
    #[link_name = "inet_pton"]
    fn inet_pton_c(
        af: libc::c_int,
        src: *const libc::c_char,
        dst: *mut libc::c_void,
    ) -> libc::c_int;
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
        assert_eq!(atoi(b"12\x0034"), 12);
        assert_eq!(atoi(b""), 0);
    }

    #[test]
    fn strtol_whole_env_pattern() {
        assert_eq!(strtol_whole("5"), Some(5));
        // musl sets EINVAL when nothing is converted; glibc does not.
        let empty = if cfg!(target_env = "musl") {
            None
        } else {
            Some(0)
        };
        assert_eq!(strtol_whole(""), empty);
        assert_eq!(strtol_whole("5 "), None);
        assert_eq!(strtol_whole(" 5"), Some(5));
        assert_eq!(strtol_whole("abc"), None);
        assert_eq!(strtol_whole("99999999999999999999999"), None);
        assert_eq!(strtol_whole("+"), None);
    }

    #[test]
    fn strtod_cases() {
        assert_eq!(strtod(b"1.5"), Ok(1.5));
        assert_eq!(strtod(b" 10 "), Ok(10.0));
        assert_eq!(strtod(b"5."), Ok(5.0));
        assert_eq!(strtod(b".5"), Ok(0.5));
        let none = if cfg!(target_env = "musl") {
            Err(RangeError)
        } else {
            Ok(0.0)
        };
        assert_eq!(strtod(b"-"), none);
        assert_eq!(strtod(b""), none);
        assert_eq!(strtod("9".repeat(400).as_bytes()), Err(RangeError));
    }

    #[test]
    fn inet_aton_forms() {
        assert_eq!(inet_aton("127.0.0.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("127.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("0x7f.1"), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(inet_aton("010.0.0.1"), Some(Ipv4Addr::new(8, 0, 0, 1)));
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
