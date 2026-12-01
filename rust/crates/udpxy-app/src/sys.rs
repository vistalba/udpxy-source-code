//! Thin, audited wrappers around the POSIX calls the original uses for process
//! control: signals, fork/wait, pselect, pipes, daemonize, pidfile, nice.
//!
//! All `unsafe` of the application lives here. The process never starts a
//! thread (ADR-002), which is what makes `fork` sound.

use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use udpxy_core::mperror;

/// Set by SIGTERM/SIGQUIT/SIGINT (and SIGALRM/SIGPIPE in udpxrec): `g_quit`.
pub static QUIT: AtomicBool = AtomicBool::new(false);
/// Set by SIGCHLD: `g_childexit`.
pub static CHILD_EXIT: AtomicBool = AtomicBool::new(false);
/// Set by SIGALRM in udpxrec: `g_alarm`.
pub static ALARM: AtomicBool = AtomicBool::new(false);

pub fn errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub fn must_quit() -> bool {
    QUIT.load(Ordering::SeqCst)
}

extern "C" fn on_quit(sig: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
    if sig == libc::SIGALRM {
        ALARM.store(true, Ordering::SeqCst);
    }
}

extern "C" fn on_child(_sig: libc::c_int) {
    CHILD_EXIT.store(true, Ordering::SeqCst);
}

/// Signal dispositions used by the original.
#[derive(Debug, Clone, Copy)]
pub enum Handler {
    Quit,
    Child,
    Ignore,
}

/// `sigaction(sig, {handler, empty mask, flags 0})`. No `SA_RESTART`, so
/// blocking calls return `EINTR` exactly like in the C build.
pub fn set_handler(sig: libc::c_int, h: Handler) -> io::Result<()> {
    let handler: libc::sighandler_t = match h {
        Handler::Quit => on_quit as extern "C" fn(libc::c_int) as libc::sighandler_t,
        Handler::Child => on_child as extern "C" fn(libc::c_int) as libc::sighandler_t,
        Handler::Ignore => libc::SIG_IGN,
    };
    // SAFETY: the handlers only store to atomics (async-signal-safe); the
    // sigaction struct is zero-initialized and then filled completely.
    unsafe {
        let mut act: libc::sigaction = std::mem::zeroed();
        act.sa_sigaction = handler;
        libc::sigemptyset(&mut act.sa_mask);
        act.sa_flags = 0;
        if libc::sigaction(sig, &act, std::ptr::null_mut()) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A signal set.
#[derive(Clone, Copy)]
pub struct SigSet(libc::sigset_t);

impl SigSet {
    pub fn of(signals: &[libc::c_int]) -> Self {
        // SAFETY: sigemptyset initializes the set; sigaddset only writes into it.
        unsafe {
            let mut s: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut s);
            for &sig in signals {
                libc::sigaddset(&mut s, sig);
            }
            SigSet(s)
        }
    }
}

/// `sigprocmask(how, set, &old)`; returns the previous mask.
pub fn sigprocmask(how: libc::c_int, set: &SigSet) -> io::Result<SigSet> {
    // SAFETY: both pointers reference valid sigset_t values owned by this frame.
    unsafe {
        let mut old: libc::sigset_t = std::mem::zeroed();
        if libc::sigprocmask(how, &set.0, &mut old) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(SigSet(old))
    }
}

/// Restore a mask returned by [`sigprocmask`].
pub fn sigsetmask(set: &SigSet) {
    // SAFETY: valid sigset_t pointer, old mask not requested.
    unsafe {
        libc::sigprocmask(libc::SIG_SETMASK, &set.0, std::ptr::null_mut());
    }
}

/// Result of [`pselect_read`].
pub enum Select {
    /// Ready descriptors (subset of the input).
    Ready(Vec<RawFd>),
    Timeout,
    Interrupted,
    Error(i32),
}

/// `pselect` for readability on `fds` with optional timeout and the signal
/// mask `mask` applied atomically during the wait.
pub fn pselect_read(fds: &[RawFd], timeout_sec: Option<i64>, mask: &SigSet) -> Select {
    let Some(&maxfd) = fds.iter().max() else {
        return Select::Error(libc::EINVAL);
    };
    if fds
        .iter()
        .any(|&fd| fd < 0 || fd >= libc::FD_SETSIZE as RawFd)
    {
        return Select::Error(libc::EBADF);
    }
    // SAFETY: fd_set is plain data initialized by FD_ZERO; all descriptors were
    // checked to be within [0, FD_SETSIZE); the timespec and mask outlive the call.
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_ZERO(&mut set);
        for &fd in fds {
            libc::FD_SET(fd, &mut set);
        }
        let ts = timeout_sec.map(|s| libc::timespec {
            tv_sec: s as libc::time_t,
            tv_nsec: 0,
        });
        let tsp = ts
            .as_ref()
            .map_or(std::ptr::null(), |t| t as *const libc::timespec);
        let n = libc::pselect(
            maxfd + 1,
            &mut set,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            tsp,
            &mask.0,
        );
        if n < 0 {
            let e = errno();
            return if e == libc::EINTR {
                Select::Interrupted
            } else {
                Select::Error(e)
            };
        }
        if n == 0 {
            return Select::Timeout;
        }
        Select::Ready(
            fds.iter()
                .copied()
                .filter(|&fd| libc::FD_ISSET(fd, &set))
                .collect(),
        )
    }
}

/// `fork()`: `Ok(Some(pid))` in the parent, `Ok(None)` in the child.
pub fn fork() -> io::Result<Option<libc::pid_t>> {
    // SAFETY: the process is single-threaded (ADR-002), so the child gets a
    // consistent copy of all state, including locks.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(None),
        pid => Ok(Some(pid)),
    }
}

/// `waitpid(-1, &status, options)`: reaped pid, `None` when nothing (more) to
/// reap, `Err(errno)` on error.
pub fn waitpid_any(nohang: bool) -> Result<Option<libc::pid_t>, i32> {
    let mut status = 0;
    // SAFETY: status is a valid out-pointer.
    let pid = unsafe { libc::waitpid(-1, &mut status, if nohang { libc::WNOHANG } else { 0 }) };
    match pid {
        -1 => Err(errno()),
        0 => Ok(None),
        p => Ok(Some(p)),
    }
}

/// `kill(pid, sig)`.
pub fn kill(pid: libc::pid_t, sig: libc::c_int) -> Result<(), i32> {
    // SAFETY: kill has no memory effects.
    if unsafe { libc::kill(pid, sig) } == 0 {
        Ok(())
    } else {
        Err(errno())
    }
}

/// `pipe()` → (read end, write end).
pub fn pipe() -> io::Result<(RawFd, RawFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: fds has room for the two descriptors pipe writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((fds[0], fds[1]))
}

/// `close(fd)`.
pub fn close(fd: RawFd) -> io::Result<()> {
    // SAFETY: closing a descriptor owned by the caller.
    if unsafe { libc::close(fd) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `read(fd, buf)`.
pub fn read(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: buf is valid for writes of buf.len() bytes.
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `recv(fd, buf, MSG_PEEK)`: look at the next datagram without consuming it.
pub fn peek(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: buf is valid for writes of buf.len() bytes.
    let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), libc::MSG_PEEK) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `write(fd, buf)`.
pub fn write(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
    // SAFETY: buf is valid for reads of buf.len() bytes.
    let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `writev(fd, iov, n)`.
///
/// Callers must build every `iovec` from a slice that stays borrowed for the
/// duration of this call (see `stream::write_data`).
pub fn writev_iovec(fd: RawFd, iov: &[libc::iovec]) -> io::Result<usize> {
    let cnt = libc::c_int::try_from(iov.len()).unwrap_or(libc::c_int::MAX);
    // SAFETY: each iovec points to `iov_len` readable bytes of a live slice
    // (caller contract above); writev only reads them.
    let n = unsafe { libc::writev(fd, iov.as_ptr(), cnt) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// Non-blocking batch receive (`recvmmsg` with `MSG_DONTWAIT`): datagram `i`
/// is stored at `data[slots[i].0 ..][.. slots[i].1]` (truncated to the slot
/// size like `read`); `lens` receives the byte counts. Returns the number of
/// datagrams received (0 when none were queued).
pub fn recv_batch(
    fd: RawFd,
    data: &mut [u8],
    slots: &[(usize, usize)],
    hdrs: &mut Vec<libc::mmsghdr>,
    iovs: &mut Vec<libc::iovec>,
    lens: &mut Vec<usize>,
) -> io::Result<usize> {
    iovs.clear();
    hdrs.clear();
    lens.clear();
    for &(off, len) in slots {
        let Some(slot) = data.get_mut(off..off + len) else {
            break;
        };
        iovs.push(libc::iovec {
            iov_base: slot.as_mut_ptr().cast(),
            iov_len: slot.len(),
        });
    }
    if iovs.is_empty() {
        return Ok(0);
    }
    for iov in iovs.iter_mut() {
        // SAFETY: mmsghdr is plain data; all-zero is a valid empty header.
        let mut h: libc::mmsghdr = unsafe { std::mem::zeroed() };
        h.msg_hdr.msg_iov = iov;
        h.msg_hdr.msg_iovlen = 1;
        hdrs.push(h);
    }
    let vlen = u32::try_from(hdrs.len()).unwrap_or(u32::MAX);
    // SAFETY: every header points to one iovec in `iovs`, which points into a
    // distinct, live, writable region of `data`; both vectors are not touched
    // until the call returns; no timeout pointer is passed.
    let n = unsafe {
        libc::recvmmsg(
            fd,
            hdrs.as_mut_ptr(),
            vlen as _,
            libc::MSG_DONTWAIT as _,
            std::ptr::null_mut(),
        )
    };
    if n < 0 {
        let e = io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(c) if c == libc::EAGAIN || c == libc::EWOULDBLOCK || c == libc::EINTR => Ok(0),
            _ => Err(e),
        };
    }
    let n = usize::try_from(n).unwrap_or(0);
    lens.extend(hdrs.iter().take(n).map(|h| h.msg_len as usize));
    Ok(n)
}

/// `alarm(sec)`.
pub fn alarm(sec: u32) {
    // SAFETY: alarm has no memory effects.
    unsafe { libc::alarm(sec) };
}

/// `sleep(sec)`: returns the unslept seconds (non-zero when interrupted).
pub fn sleep(sec: u32) -> u32 {
    // SAFETY: sleep has no memory effects.
    unsafe { libc::sleep(sec) }
}

/// `geteuid() == 0`.
pub fn is_root() -> bool {
    // SAFETY: geteuid cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// `set_nice(val, log)`.
pub fn set_nice(val: i32) -> Result<(), ()> {
    if val == 0 {
        return Ok(());
    }
    // SAFETY: errno location is thread-local and writable; nice has no memory effects.
    unsafe {
        *errno_location() = 0;
        let r = libc::nice(val);
        if r == -1 && errno() != 0 {
            mperror!(errno(), "set_nice: nice");
            return Err(());
        }
    }
    udpxy_core::tmlog!("Nice value incremented by {val}\n");
    Ok(())
}

#[cfg(any(target_env = "gnu", target_env = "musl"))]
unsafe fn errno_location() -> *mut libc::c_int {
    // SAFETY: __errno_location always returns the calling thread's errno.
    unsafe { libc::__errno_location() }
}

/// `daemonize(0, log)`: double fork, new session, chdir `/`, umask 0, close
/// stdio, ignore SIGHUP. Returns 0 in the surviving grandchild.
pub fn daemonize() -> i32 {
    match fork() {
        Err(e) => {
            mperror!(e.raw_os_error().unwrap_or(0), "daemonize: fork");
            return -1;
        }
        Ok(Some(_)) => std::process::exit(0),
        Ok(None) => {}
    }
    // SAFETY: setsid/chdir/umask/close/signal are plain syscalls; "/" is a valid C string.
    unsafe {
        if libc::setsid() == -1 {
            mperror!(errno(), "daemonize: setsid");
            return -1;
        }
        if libc::chdir(c"/".as_ptr()) == -1 {
            mperror!(errno(), "daemonize: chdir");
            return -1;
        }
        libc::umask(0);
        for fd in 0..3 {
            if libc::close(fd) == -1 {
                mperror!(errno(), "daemonize: close");
                return -1;
            }
        }
        if libc::signal(libc::SIGHUP, libc::SIG_IGN) == libc::SIG_ERR {
            mperror!(errno(), "daemonize: signal");
            return 2;
        }
    }
    match fork() {
        Err(e) => {
            mperror!(e.raw_os_error().unwrap_or(0), "daemonize: fork");
            -1
        }
        Ok(Some(_)) => std::process::exit(0),
        Ok(None) => 0,
    }
}

/// `PIDFILE_DIR` on Linux.
pub const PIDFILE_DIR: &str = "/var/run";

/// `set_pidfile`: `/var/run/<app><port>.pid` if the directory is writable.
pub fn pidfile_path(app: &str, port: i32) -> Option<String> {
    let dir = CString::new(PIDFILE_DIR).ok()?;
    // SAFETY: dir is a valid NUL-terminated path.
    if unsafe { libc::access(dir.as_ptr(), libc::W_OK) } == -1 {
        return None;
    }
    Some(format!("{PIDFILE_DIR}/{app}{port}.pid"))
}

/// `make_pidfile`: create, lock (`F_SETLK`), truncate and write the pid. The
/// descriptor stays open for the life of the process to hold the lock.
pub fn make_pidfile(path: &str, pid: u32) -> i32 {
    let Ok(cpath) = CString::new(path) else {
        return libc::EXIT_FAILURE;
    };
    let mode = libc::S_IRUSR | libc::S_IWUSR | libc::S_IRGRP | libc::S_IROTH;
    // SAFETY: cpath is a valid C string; the flock struct is fully initialized
    // before use; the buffer passed to write is a live byte slice.
    unsafe {
        let fd = libc::open(
            cpath.as_ptr(),
            libc::O_CREAT | libc::O_WRONLY | libc::O_NOCTTY,
            mode,
        );
        if fd == -1 {
            mperror!(errno(), "make_pidfile - open");
            return libc::EXIT_FAILURE;
        }
        let mut lck: libc::flock = std::mem::zeroed();
        lck.l_type = libc::F_WRLCK as _;
        lck.l_whence = libc::SEEK_SET as _;
        lck.l_start = 0;
        lck.l_len = 0;
        if libc::fcntl(fd, libc::F_SETLK, &lck) != 0 {
            let e = errno();
            if e == libc::EACCES || e == libc::EAGAIN {
                eprintln!("File [{path}] is locked (another instance of daemon must be running)");
                std::process::exit(libc::EXIT_FAILURE);
            }
            mperror!(e, "wlock_file");
            libc::close(fd);
            return -1;
        }
        if libc::ftruncate(fd, 0) != 0 {
            mperror!(errno(), "make_pidfile - ftruncate");
            libc::close(fd);
            return -1;
        }
        let text = pid.to_string();
        let n = libc::write(fd, text.as_ptr().cast(), text.len());
        if usize::try_from(n).ok() != Some(text.len()) {
            mperror!(errno(), "make_pidfile - write");
            libc::close(fd);
            return libc::EXIT_FAILURE;
        }
    }
    0
}

/// `unlink(path)` with the original's error report.
pub fn unlink_pidfile(path: &str) {
    if let Err(e) = std::fs::remove_file(path) {
        mperror!(e.raw_os_error().unwrap_or(0), "unlink [{path}]");
    }
}

// ---- Linux capabilities (least privilege) --------------------------------

const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;
/// `CAP_NET_BIND_SERVICE`.
pub const CAP_NET_BIND_SERVICE: u32 = 10;
/// `CAP_SYS_NICE`.
pub const CAP_SYS_NICE: u32 = 23;

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: libc::c_int,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CapData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

fn capget() -> Option<[CapData; 2]> {
    let mut h = CapHeader {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut d = [CapData::default(); 2];
    // SAFETY: header and a two-element data array as required by version 3.
    let rc = unsafe { libc::syscall(libc::SYS_capget, &mut h as *mut CapHeader, d.as_mut_ptr()) };
    (rc == 0).then_some(d)
}

fn capset(d: &[CapData; 2]) -> bool {
    let mut h = CapHeader {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    // SAFETY: header and a two-element data array as required by version 3.
    let rc = unsafe { libc::syscall(libc::SYS_capset, &mut h as *mut CapHeader, d.as_ptr()) };
    rc == 0
}

/// Make `cap` effective if it is permitted (e.g. granted as file capability
/// `cap_net_bind_service=p` to the non-root image user). No-op otherwise.
pub fn raise_cap(cap: u32) {
    let (idx, bit) = ((cap / 32) as usize, 1u32 << (cap % 32));
    if let Some(mut d) = capget() {
        if d[idx].permitted & bit != 0 && d[idx].effective & bit == 0 {
            d[idx].effective |= bit;
            let _ = capset(&d);
        }
    }
}

/// Drop every capability except `keep` (effective, permitted and inheritable)
/// and set `PR_SET_NO_NEW_PRIVS`. Called once the listening socket exists:
/// nothing later needs privileges, except `CAP_SYS_NICE` for a negative `-n`.
pub fn drop_caps(keep: &[u32]) {
    if let Some(mut d) = capget() {
        for (i, slot) in d.iter_mut().enumerate() {
            let mask = keep
                .iter()
                .filter(|&&c| (c / 32) as usize == i)
                .fold(0u32, |m, &c| m | (1 << (c % 32)));
            slot.effective &= mask;
            slot.permitted &= mask;
            slot.inheritable = 0;
        }
        if !capset(&d) {
            mperror!(errno(), "drop_caps: capset");
        }
    }
    // SAFETY: prctl with constant integer arguments.
    unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    }
}
