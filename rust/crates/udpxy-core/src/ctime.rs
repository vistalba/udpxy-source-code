//! Local-time helpers with C semantics (`localtime_r`, `mktime`, `asctime`,
//! `strftime`) and the original's `a2time` timespec parser.

use std::time::{SystemTime, UNIX_EPOCH};

/// C `time(NULL)`.
pub fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Seconds and microseconds since the epoch (`gettimeofday`).
pub fn now_tv() -> (i64, u32) {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (
            i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            d.subsec_micros(),
        ),
        Err(_) => (0, 0),
    }
}

/// C `localtime_r`.
pub fn localtime(t: i64) -> Option<libc::tm> {
    let tt = libc::time_t::try_from(t).ok()?;
    // SAFETY: an all-zero `tm` is a valid value (plain integers and a nullable
    // pointer); localtime_r only writes into the provided struct.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            None
        } else {
            Some(tm)
        }
    }
}

/// C `mktime`; `-1` on error like C.
pub fn mktime(tm: &mut libc::tm) -> i64 {
    // SAFETY: `tm` is a valid, exclusively borrowed struct; mktime normalizes it in place.
    crate::cstr::widen(unsafe { libc::mktime(tm) })
}

/// C `strftime` into a String (empty on failure).
pub fn strftime(fmt: &str, tm: &libc::tm) -> String {
    let Ok(cfmt) = std::ffi::CString::new(fmt) else {
        return String::new();
    };
    let mut buf = [0u8; 128];
    // SAFETY: buf is writable for buf.len() bytes, cfmt is NUL-terminated and tm
    // is a valid struct; strftime writes at most buf.len() bytes incl. NUL.
    let n = unsafe { libc::strftime(buf.as_mut_ptr().cast(), buf.len(), cfmt.as_ptr(), tm) };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

const WDAY: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MON: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Zasctime(localtime(&t))`: asctime without the trailing newline,
/// e.g. `Tue Dec  1 07:51:59 2026`.
pub fn zasctime(t: i64) -> String {
    let Some(tm) = localtime(t) else {
        return String::new();
    };
    let wd = usize::try_from(tm.tm_wday).ok().and_then(|i| WDAY.get(i));
    let mo = usize::try_from(tm.tm_mon).ok().and_then(|i| MON.get(i));
    format!(
        "{} {}{:3} {:02}:{:02}:{:02} {}",
        wd.unwrap_or(&"???"),
        mo.unwrap_or(&"???"),
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        i64::from(tm.tm_year) + 1900
    )
}

/// IMF-fixdate for the HTTP `Date` header, e.g. `Tue, 01 Dec 2026 07:51:59 GMT`.
pub fn http_date(t: i64) -> String {
    let Some(tt) = libc::time_t::try_from(t).ok() else {
        return String::new();
    };
    // SAFETY: an all-zero `tm` is valid; gmtime_r only writes into it.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::gmtime_r(&tt, &mut tm).is_null() {
            return String::new();
        }
        tm
    };
    let wd = usize::try_from(tm.tm_wday).ok().and_then(|i| WDAY.get(i));
    let mo = usize::try_from(tm.tm_mon).ok().and_then(|i| MON.get(i));
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        wd.unwrap_or(&"Sun"),
        tm.tm_mday,
        mo.unwrap_or(&"Jan"),
        i64::from(tm.tm_year) + 1900,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Log timestamp `YYYY-mm-dd HH:MM:SS.uuuuuu TZ` (`mk_tvstamp`).
pub fn tvstamp(sec: i64, usec: u32) -> String {
    match localtime(sec) {
        Some(tm) => format!(
            "{}.{:06} {}",
            strftime("%Y-%m-%d %H:%M:%S", &tm),
            usec,
            strftime("%Z", &tm)
        ),
        None => String::new(),
    }
}

/// Errors of [`a2time`] with the original's codes.
pub const ERR_HSEC: i32 = -2;
pub const ERR_FIELDLEN: i32 = -3;
pub const ERR_NONDIGIT: i32 = -4;

/// `a2time`: parse `[+|-][[dd:]hh:]mi[.ss]` relative to `from` (offset form)
/// or as a time of the day of `from` (absolute form).
pub fn a2time(s: &str, from: i64) -> Result<i64, i32> {
    const NFIELDS: usize = 4;
    let b = s.as_bytes();
    let mut field = [0i32; NFIELDS];
    let mut n = 0;
    let mut is_offset: i64 = 0;
    if let Some(&c) = b.first() {
        if c == b'-' || c == b'+' {
            is_offset = if c == b'-' { -1 } else { 1 };
            n = 1;
        }
    }
    let mut fi: usize = 0;
    let mut new_field = false;
    let mut has_seconds = false;
    while fi < NFIELDS {
        let Some(&c) = b.get(n) else { break };
        n += 1;
        if c == b':' && has_seconds {
            return Err(ERR_HSEC);
        }
        if c == b':' || c == b'.' {
            new_field = true;
            if c == b'.' {
                has_seconds = true;
            }
            continue;
        }
        if !c.is_ascii_digit() {
            return Err(ERR_NONDIGIT);
        }
        if new_field {
            new_field = false;
            fi += 1;
            if fi >= NFIELDS {
                // C writes past the array here (LIKELY_ISSUES A6) and then
                // fails with ERR_FIELDLEN.
                break;
            }
        }
        field[fi] = field[fi].wrapping_mul(10).wrapping_add(i32::from(c - b'0'));
    }
    if fi == 0 || fi >= NFIELDS {
        return Err(ERR_FIELDLEN);
    }
    let mut i = fi as isize;
    let i_sec = if has_seconds {
        let v = i;
        i -= 1;
        v
    } else {
        -1
    };
    let i_min = i;
    let i_hour = i - 1;
    let i_day = i - 2;
    let get = |idx: isize| -> i32 {
        usize::try_from(idx)
            .ok()
            .and_then(|k| field.get(k).copied())
            .unwrap_or(0)
    };
    let mut stm = localtime(from).ok_or(-1)?;
    let target = if is_offset == 0 {
        if i_hour >= 0 {
            stm.tm_hour = get(i_hour);
        }
        if i_day >= 0 {
            stm.tm_mday = get(i_day);
        }
        stm.tm_sec = get(i_sec);
        stm.tm_min = get(i_min);
        mktime(&mut stm)
    } else {
        let off = i64::from(get(i_sec))
            + 60 * i64::from(get(i_min))
            + 3600 * i64::from(get(i_hour))
            + 86400 * i64::from(get(i_day));
        // C computes this in `time_t` from int products (may wrap in C).
        from.wrapping_add(is_offset.wrapping_mul(off))
    };
    if target == -1 {
        Err(-1)
    } else {
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a2time_offsets() {
        let base = 1_000_000;
        assert_eq!(a2time("+0.03", base), Ok(base + 3));
        assert_eq!(a2time("+2:00.00", base), Ok(base + 7200));
        assert_eq!(a2time("+1:00:00.00", base), Ok(base + 86400));
        assert_eq!(a2time("-1:00", base), Ok(base - 3600));
        assert_eq!(a2time("+10", base), Err(ERR_FIELDLEN));
        assert_eq!(a2time("abc", base), Err(ERR_NONDIGIT));
        assert_eq!(a2time("1.2:3", base), Err(ERR_HSEC));
        assert_eq!(a2time("1:2:3:4:5", base), Err(ERR_FIELDLEN));
    }

    #[test]
    fn http_date_format() {
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn asctime_format() {
        let s = zasctime(0);
        assert_eq!(s.len(), 24, "{s}");
    }
}
