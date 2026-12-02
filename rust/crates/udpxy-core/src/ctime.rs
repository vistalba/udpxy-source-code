// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Local-time helpers with C semantics (`localtime_r`, `mktime`, `asctime`,
//! `strftime`) and the original's `a2time` timespec parser.

use std::sync::OnceLock;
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

/// Broken-down local time (the fields of C `struct tm` udpxy needs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tm {
    /// Year (e.g. 2026).
    pub year: i64,
    /// 0..=11
    pub mon: i64,
    /// Day of the month, 1–31.
    pub mday: i64,
    /// Hour, 0–23.
    pub hour: i64,
    /// Minute, 0–59.
    pub min: i64,
    /// Second, 0–60.
    pub sec: i64,
    /// 0 = Sunday
    pub wday: i64,
    /// UTC offset in seconds.
    pub offset: i64,
}

/// The local time zone: `TZ`, else `/etc/localtime`, else UTC (pure Rust, tz-rs).
fn zone() -> Option<&'static tz::TimeZone> {
    static ZONE: OnceLock<Option<tz::TimeZone>> = OnceLock::new();
    ZONE.get_or_init(|| {
        let tz = std::env::var("TZ").ok();
        zone_from(tz.as_deref())
    })
    .as_ref()
}

/// The local time zone like musl: `TZ` unset → `/etc/localtime`; `TZ` set →
/// a zone name (`Europe/Zurich`, `:Europe/Zurich`, `/path`, looked up in the
/// zoneinfo directories) or a POSIX rule (`CET-1CEST,M3.5.0,M10.5.0/3`);
/// empty or unusable → UTC (`None`). (`tz::TimeZone::local()` alone ignores
/// `TZ`.)
fn zone_from(tz: Option<&str>) -> Option<tz::TimeZone> {
    match tz {
        None => tz::TimeZone::local().ok(),
        Some(t) if t.trim().is_empty() => None,
        Some(t) => tz::TimeZone::from_posix_tz(t).ok(),
    }
}

/// UTC offset (seconds) and zone abbreviation in effect at `t`.
fn local_type(t: i64) -> (i64, String) {
    match zone().and_then(|z| z.find_local_time_type(t).ok()) {
        Some(lt) => (
            i64::from(lt.ut_offset()),
            lt.time_zone_designation().to_owned(),
        ),
        None => (0, "UTC".to_owned()),
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (month 1..=12).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month 1..=12, day) for days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Break `t` (seconds since the epoch) down with UTC offset `offset`.
fn breakdown(t: i64, offset: i64) -> Tm {
    let local = t + offset;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, m, d) = civil_from_days(days);
    Tm {
        year,
        mon: m - 1,
        mday: d,
        hour: secs / 3600,
        min: secs / 60 % 60,
        sec: secs % 60,
        wday: (days + 4).rem_euclid(7),
        offset,
    }
}

/// C `localtime_r`.
pub fn localtime(t: i64) -> Option<Tm> {
    Some(breakdown(t, local_type(t).0))
}

/// C `mktime`: local fields (they may be out of range and are normalized)
/// back to seconds since the epoch.
pub fn mktime(tm: &Tm) -> i64 {
    // Normalize month overflow into the year, then days/hours/... arithmetically.
    let year = tm.year + tm.mon.div_euclid(12);
    let mon = tm.mon.rem_euclid(12) + 1;
    let local = (days_from_civil(year, mon, 1) + tm.mday - 1) * 86_400
        + tm.hour * 3600
        + tm.min * 60
        + tm.sec;
    let guess = local - local_type(local).0;
    local - local_type(guess).0
}

const WDAY: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MON: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn wday_name(tm: &Tm) -> &'static str {
    usize::try_from(tm.wday)
        .ok()
        .and_then(|i| WDAY.get(i))
        .copied()
        .unwrap_or("???")
}

fn mon_name(tm: &Tm) -> &'static str {
    usize::try_from(tm.mon)
        .ok()
        .and_then(|i| MON.get(i))
        .copied()
        .unwrap_or("???")
}

/// `Zasctime(localtime(&t))`: asctime without the trailing newline,
/// e.g. `Tue Dec  1 07:51:59 2026`.
pub fn zasctime(t: i64) -> String {
    let tm = breakdown(t, local_type(t).0);
    format!(
        "{} {}{:3} {:02}:{:02}:{:02} {}",
        wday_name(&tm),
        mon_name(&tm),
        tm.mday,
        tm.hour,
        tm.min,
        tm.sec,
        tm.year
    )
}

/// IMF-fixdate for the HTTP `Date` header, e.g. `Tue, 01 Dec 2026 07:51:59 GMT`.
pub fn http_date(t: i64) -> String {
    let tm = breakdown(t, 0);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        wday_name(&tm),
        tm.mday,
        mon_name(&tm),
        tm.year,
        tm.hour,
        tm.min,
        tm.sec
    )
}

/// Log timestamp `YYYY-mm-dd HH:MM:SS.uuuuuu TZ` (`mk_tvstamp`).
pub fn tvstamp(sec: i64, usec: u32) -> String {
    let (offset, abbr) = local_type(sec);
    let tm = breakdown(sec, offset);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}.{usec:06} {abbr}",
        tm.year,
        tm.mon + 1,
        tm.mday,
        tm.hour,
        tm.min,
        tm.sec
    )
}

/// syslog timestamp `Mmm dd HH:MM:SS` (RFC 3164).
pub fn syslog_stamp(t: i64) -> String {
    let tm = breakdown(t, local_type(t).0);
    format!(
        "{} {:2} {:02}:{:02}:{:02}",
        mon_name(&tm),
        tm.mday,
        tm.hour,
        tm.min,
        tm.sec
    )
}

/// Errors of [`a2time`] with the original's codes.
pub const ERR_HSEC: i32 = -2;
/// A field of the time has the wrong length.
pub const ERR_FIELDLEN: i32 = -3;
/// A field of the time contains a non-digit.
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
                // C writes past the array here (issue A6) and then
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
            stm.hour = i64::from(get(i_hour));
        }
        if i_day >= 0 {
            stm.mday = i64::from(get(i_day));
        }
        stm.sec = i64::from(get(i_sec));
        stm.min = i64::from(get(i_min));
        mktime(&stm)
    } else {
        let off = i64::from(get(i_sec))
            + 60 * i64::from(get(i_min))
            + 3600 * i64::from(get(i_hour))
            + 86400 * i64::from(get(i_day));
        // C computes this in `time_t` from int products (may wrap in C).
        from.wrapping_add(is_offset.wrapping_mul(off))
    };
    if target == -1 { Err(-1) } else { Ok(target) }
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
    fn tz_variable_is_honoured() {
        let cet = zone_from(Some("CET-1CEST,M3.5.0,M10.5.0/3")).expect("posix rule");
        // 2026-01-15 12:00 UTC: CET (+1 h); 2026-07-15 12:00 UTC: CEST (+2 h)
        let winter = cet.find_local_time_type(1_768_478_400).expect("winter");
        let summer = cet.find_local_time_type(1_784_116_800).expect("summer");
        assert_eq!(winter.ut_offset(), 3600);
        assert_eq!(summer.ut_offset(), 7200);
        assert!(zone_from(Some("")).is_none());
        assert!(zone_from(Some("No/Such_Zone")).is_none());
    }

    #[test]
    fn civil_roundtrip() {
        for d in [-800_000i64, -1, 0, 1, 59, 10_957, 20_788, 2_932_896] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        let tm = breakdown(1_764_575_519, 0); // 2025-12-01 07:51:59 UTC, Monday
        assert_eq!(
            (tm.year, tm.mon, tm.mday, tm.hour, tm.min, tm.sec, tm.wday),
            (2025, 11, 1, 7, 51, 59, 1)
        );
        assert_eq!(mktime(&Tm { hour: 31, ..tm }), 1_764_575_519 + 24 * 3600);
    }

    #[test]
    fn asctime_format() {
        let s = zasctime(0);
        assert_eq!(s.len(), 24, "{s}");
    }
}
