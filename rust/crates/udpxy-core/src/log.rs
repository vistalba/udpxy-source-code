// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The original's logging: `tmfprintf` (timestamp + pid tag + message) to the
//! application log (`g_flog`: /dev/null, stderr or a `-l` file) and `mperror`
//! (message + `strerror`, also sent to syslog).

use crate::{cstr, ctime};
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::sync::Mutex;

/// Where the application log goes.
pub enum Sink {
    /// Default without `-v`/`-l`: everything is discarded.
    Null,
    /// Standard error (`-v` without `-l`).
    Stderr,
    /// The log file given with `-l`.
    File(File),
}

struct State {
    sink: Sink,
    pidstr: String,
    syslog: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    sink: Sink::Null,
    pidstr: String::new(),
    syslog: false,
});

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// Replace the log sink.
pub fn set_sink(sink: Sink) {
    with_state(|s| s.sink = sink);
}

/// True when log output goes to stderr (`stderr == g_flog`).
pub fn is_stderr() -> bool {
    with_state(|s| matches!(s.sink, Sink::Stderr))
}

/// Log destination for a child process (its standard error).
pub enum ChildSink {
    /// Discard the child's log.
    Null,
    /// The child writes to the inherited standard error.
    Inherit,
    /// The child writes to a duplicate of the log file.
    File(File),
}

/// Where a child process should send its log: nowhere, the inherited
/// stderr, or a duplicate of the `-l` file (same open file, `O_APPEND`).
pub fn child_sink() -> ChildSink {
    with_state(|s| match &s.sink {
        Sink::Null => ChildSink::Null,
        Sink::Stderr => ChildSink::Inherit,
        Sink::File(f) => f.try_clone().map_or(ChildSink::Null, ChildSink::File),
    })
}

/// True when log output is discarded.
pub fn is_null() -> bool {
    with_state(|s| matches!(s.sink, Sink::Null))
}

/// `get_pidstr(PID_RESET, pfx)`: tag log lines with `pfx(pid)` or `pid`.
pub fn reset_pidstr(prefix: Option<&str>) {
    let pid = std::process::id();
    let s = match prefix {
        Some(p) => format!("{p}({pid})"),
        None => pid.to_string(),
    };
    with_state(|st| st.pidstr = s);
}

/// Enable `syslog` for [`perror`] (after `openlog`).
pub fn enable_syslog(on: bool) {
    with_state(|s| s.syslog = on);
}

fn write_sink(sink: &mut Sink, data: &[u8]) {
    let _ = match sink {
        Sink::Null => Ok(()),
        Sink::Stderr => std::io::stderr().write_all(data),
        Sink::File(f) => f.write_all(data),
    };
}

/// `tmfprintf(g_flog, …)`. The message carries its own trailing newline (or not),
/// exactly like the C format strings.
pub fn tmlog(args: fmt::Arguments<'_>) {
    with_state(|s| {
        if matches!(s.sink, Sink::Null) {
            return;
        }
        let (sec, usec) = ctime::now_tv();
        let line = format!("{}\t{}\t{}", ctime::tvstamp(sec, usec), s.pidstr, args);
        write_sink(&mut s.sink, line.as_bytes());
    });
}

/// Raw `fprintf(g_flog, …)` without timestamp.
pub fn raw(args: fmt::Arguments<'_>) {
    with_state(|s| {
        let text = args.to_string();
        write_sink(&mut s.sink, text.as_bytes());
    });
}

/// `mperror(g_flog, err, …)`: `<message>: <strerror>` to syslog (LOG_ERR) and the log.
/// Like C, messages of 255 bytes or more are dropped.
pub fn perror(err: i32, args: fmt::Arguments<'_>) {
    let msg = args.to_string();
    if msg.is_empty() || msg.len() >= 255 {
        return;
    }
    let full = format!("{msg}: {}", cstr::strerror(err));
    let use_syslog = with_state(|s| s.syslog);
    if use_syslog {
        syslog(LOG_ERR | LOG_LOCAL0, &full);
    }
    tmlog(format_args!("{full}\n"));
}

/// syslog priorities used by the original.
pub const LOG_ERR: i32 = 3;
/// syslog priority `LOG_NOTICE`.
pub const LOG_NOTICE: i32 = 5;
/// syslog facility `LOG_LOCAL0`.
pub const LOG_LOCAL0: i32 = 16 << 3;

static SYSLOG_IDENT: Mutex<Option<&'static str>> = Mutex::new(None);

/// `syslog(prio, "%s", msg)` (pure Rust): RFC 3164 datagram to `/dev/log`.
/// Silently skipped when no syslog daemon listens (e.g. in a container).
pub fn syslog(prio: i32, msg: &str) {
    let ident = match SYSLOG_IDENT.lock() {
        Ok(g) => g.unwrap_or("udpxy"),
        Err(p) => p.into_inner().unwrap_or("udpxy"),
    };
    let fac = if prio & !7 == 0 {
        prio | LOG_LOCAL0
    } else {
        prio
    };
    let line = format!(
        "<{fac}>{} {ident}[{}]: {}",
        ctime::syslog_stamp(ctime::now()),
        std::process::id(),
        msg.trim_end_matches('\n')
    );
    if let Ok(sock) = std::os::unix::net::UnixDatagram::unbound() {
        let _ = sock.send_to(line.as_bytes(), "/dev/log");
    }
}

/// `openlog(ident, LOG_CONS | LOG_PID, LOG_LOCAL0)`.
pub fn openlog(ident: &'static str) {
    if let Ok(mut g) = SYSLOG_IDENT.lock() {
        *g = Some(ident);
    }
    enable_syslog(true);
}

/// `closelog()`.
pub fn closelog() {
    enable_syslog(false);
}

/// Make untrusted text (request data) safe for a line-oriented log: control
/// characters (CR, LF, ESC, …) are written as `\xNN`, so a client cannot forge
/// log lines or inject terminal escape sequences (issue A10).
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() || c == '\\' {
            out.push_str(&format!("\\x{:02x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// `tmfprintf` to the application log.
#[macro_export]
macro_rules! tmlog {
    ($($arg:tt)*) => { $crate::log::tmlog(format_args!($($arg)*)) };
}

/// `mperror(g_flog, errno, …)`.
#[macro_export]
macro_rules! mperror {
    ($err:expr, $($arg:tt)*) => { $crate::log::perror($err, format_args!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_control_chars() {
        assert_eq!(sanitize("udp/1.2.3.4:5"), "udp/1.2.3.4:5");
        assert_eq!(sanitize("a\r\nb\x1b[31m"), "a\\x0d\\x0ab\\x1b[31m");
    }
}
