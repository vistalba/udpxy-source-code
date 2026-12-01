//! Size parsers (`a2double`, `a2int64`, `a2size`) and environment readers
//! (`get_timeval`, `get_flagval`, `get_sizeval`) from `util.c`.

use crate::cstr;

pub const ERR_OVFLW: i32 = -2;
pub const ERR_OVERRUN: i32 = -3;
pub const ERR_NUMFMT: i32 = -4;
pub const ERR_BADMULT: i32 = -5;

const MAX_SZLEN: usize = 64;
const LLONGMAX64: f64 = 9_223_372_036_854_775_807.0;
const LLONGMIN64: f64 = -LLONGMAX64 - 1.0;

/// `a2double`: number with optional `K[b]`, `M[b]`, `G[b]` suffix (case-insensitive).
pub fn a2double(s: &str) -> Result<f64, i32> {
    let b = s.as_bytes();
    match b.iter().position(|c| c.is_ascii_alphabetic()) {
        Some(p) => {
            let mult: f64 = match s[p..].to_ascii_lowercase().as_str() {
                "kb" | "k" => 1024.0,
                "mb" | "m" => 1024.0 * 1024.0,
                "gb" | "g" => 1024.0 * 1024.0 * 1024.0,
                _ => return Err(ERR_BADMULT),
            };
            if p >= MAX_SZLEN {
                return Err(ERR_OVERRUN);
            }
            let v = cstr::strtod(&b[..p]).map_err(|_| ERR_NUMFMT)?;
            Ok(v * mult)
        }
        None => cstr::strtod(b).map_err(|_| ERR_NUMFMT),
    }
}

/// `a2int64`: [`a2double`] truncated to `int64_t` with range check.
pub fn a2int64(s: &str) -> Result<i64, i32> {
    let d = a2double(s)?;
    if !(LLONGMIN64..=LLONGMAX64).contains(&d) {
        return Err(ERR_OVFLW);
    }
    Ok(d as i64)
}

/// `a2size`: [`a2int64`] cast to `ssize_t` (truncating on 32-bit targets, like C).
pub fn a2size(s: &str) -> Result<isize, i32> {
    a2int64(s).map(|v| v as isize)
}

/// `get_timeval(envar, default)` on an already fetched value.
pub fn timeval_from(val: Option<&str>, deflt: i64) -> i64 {
    match val {
        None => deflt,
        Some(v) => cstr::strtol_whole(v).map_or(deflt, cstr::widen),
    }
}

/// `get_sizeval(envar, default)` on an already fetched value.
pub fn sizeval_from(val: Option<&str>, deflt: i64) -> i64 {
    timeval_from(val, deflt)
}

/// `get_flagval(envar, default)` on an already fetched value: a number, or
/// `true/yes/on` → 1, `false/no/off` → 0 (case-insensitive).
pub fn flagval_from(val: Option<&str>, deflt: i64) -> i64 {
    let Some(v) = val else { return deflt };
    if crate::compat::modern() {
        // modern: the same result on glibc and musl (LIKELY_ISSUES C6)
        let t = v.trim();
        if let Ok(n) = t.parse::<i64>() {
            return n;
        }
        return match t.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" => 1,
            "false" | "no" | "off" => 0,
            _ => deflt,
        };
    }
    let r = cstr::strtol(v.as_bytes());
    if r.errno_set {
        return deflt;
    }
    if r.consumed == v.len() {
        // includes the empty string → 0
        return cstr::widen(r.value);
    }
    let l = v.to_ascii_lowercase();
    match l.as_str() {
        "true" | "yes" | "on" => 1,
        "false" | "no" | "off" => 0,
        _ => deflt,
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
}

/// `get_timeval(envar, default)`.
pub fn get_timeval(name: &str, deflt: i64) -> i64 {
    timeval_from(env(name).as_deref(), deflt)
}

/// `get_sizeval(envar, default)`.
pub fn get_sizeval(name: &str, deflt: i64) -> i64 {
    sizeval_from(env(name).as_deref(), deflt)
}

/// `get_flagval(envar, default)`.
pub fn get_flagval(name: &str, deflt: i64) -> i64 {
    flagval_from(env(name).as_deref(), deflt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(a2size("65536"), Ok(65536));
        assert_eq!(a2size("32Kb"), Ok(32 * 1024));
        assert_eq!(a2size("32k"), Ok(32 * 1024));
        assert_eq!(a2size("1Mb"), Ok(1024 * 1024));
        assert_eq!(a2size("1.5Gb"), Ok(1_610_612_736));
        assert_eq!(a2size("10KB"), Ok(10240));
        assert_eq!(a2size("xyz"), Err(ERR_BADMULT));
        assert_eq!(a2size("1e5"), Err(ERR_BADMULT));
        assert_eq!(a2size("1"), Ok(1));
        let empty = if cfg!(target_env = "musl") {
            Err(ERR_NUMFMT)
        } else {
            Ok(0)
        };
        assert_eq!(a2size(""), empty);
        assert_eq!(a2size("-5"), Ok(-5));
        assert_eq!(a2int64("99999999999G"), Err(ERR_OVFLW));
    }

    #[test]
    fn flags_legacy() {
        crate::compat::with_legacy(true, || {
            assert_eq!(flagval_from(None, 7), 7);
            assert_eq!(flagval_from(Some("1"), 0), 1);
            // On musl strtol sets EINVAL for words, so C returns the default
            // (LIKELY_ISSUES C6); on glibc the words are recognized.
            let musl = cfg!(target_env = "musl");
            assert_eq!(flagval_from(Some("YES"), 0), if musl { 0 } else { 1 });
            assert_eq!(flagval_from(Some("off"), 1), if musl { 1 } else { 0 });
            assert_eq!(flagval_from(Some("maybe"), 5), 5);
            assert_eq!(flagval_from(Some(""), 5), if musl { 5 } else { 0 });
            assert_eq!(timeval_from(Some("3"), 5), 3);
            assert_eq!(timeval_from(Some("3s"), 5), 5);
        });
    }

    #[test]
    fn flags_modern() {
        crate::compat::with_legacy(false, || {
            assert_eq!(flagval_from(Some("YES"), 0), 1);
            assert_eq!(flagval_from(Some(" off "), 1), 0);
            assert_eq!(flagval_from(Some("2"), 0), 2);
            assert_eq!(flagval_from(Some(""), 5), 5);
            assert_eq!(flagval_from(Some("maybe"), 5), 5);
        });
    }
}
