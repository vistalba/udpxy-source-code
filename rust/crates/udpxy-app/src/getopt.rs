//! The platform C library's `getopt(3)` (ADR-007).
//!
//! The original relies on libc `getopt` for argument order, bundling and the
//! error messages (`udpxy: invalid option -- 'x'` on glibc, a different text on
//! musl). Calling the same function keeps the Rust build identical to a C
//! build on the same libc, which matters for the Alpine/musl Docker image.

use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStrExt;

// libc's getopt state (POSIX globals, present in glibc and musl).
extern "C" {
    static mut optarg: *mut libc::c_char;
    static mut optind: libc::c_int;
    static mut optopt: libc::c_int;
}

/// One `getopt` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opt {
    /// An option character with its argument (if the optstring requires one).
    Flag(char, Option<String>),
    /// `'?'`: unknown option; `optopt` holds the character.
    Unknown(char),
    /// `':'`: missing argument (only with a leading `:` in the optstring).
    MissingArg(char),
}

/// Iterator over `getopt` results. Create only one at a time (libc keeps
/// global state; the process is single-threaded).
pub struct Getopt {
    _args: Vec<CString>,
    argv: Vec<*mut libc::c_char>,
    optstring: CString,
}

impl Getopt {
    pub fn new(args: &[OsString], optstring: &str) -> Self {
        let cargs: Vec<CString> = args
            .iter()
            .map(|a| {
                let bytes: Vec<u8> = a.as_bytes().iter().copied().filter(|&b| b != 0).collect();
                CString::new(bytes).unwrap_or_default()
            })
            .collect();
        let mut argv: Vec<*mut libc::c_char> =
            cargs.iter().map(|c| c.as_ptr().cast_mut()).collect();
        argv.push(std::ptr::null_mut());
        // SAFETY: resetting libc's getopt state before a new scan; the process is
        // single-threaded.
        unsafe {
            optind = 1;
        }
        Getopt {
            _args: cargs,
            argv,
            optstring: CString::new(optstring).unwrap_or_default(),
        }
    }

    fn argc(&self) -> libc::c_int {
        libc::c_int::try_from(self.argv.len() - 1).unwrap_or(libc::c_int::MAX)
    }

    /// Index of the first operand after option processing (`optind`).
    pub fn optind(&self) -> usize {
        // SAFETY: reading libc's global; single-threaded.
        usize::try_from(unsafe { optind }).unwrap_or(0)
    }

    /// Argument at `i` of the (possibly permuted) argv.
    pub fn arg(&self, i: usize) -> Option<String> {
        let p = *self.argv.get(i)?;
        if p.is_null() {
            return None;
        }
        // SAFETY: p points into one of the owned CStrings (getopt only permutes
        // the pointer array, never the strings).
        Some(
            unsafe { std::ffi::CStr::from_ptr(p) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    pub fn args_len(&self) -> usize {
        self.argv.len() - 1
    }
}

impl Iterator for Getopt {
    type Item = Opt;

    fn next(&mut self) -> Option<Opt> {
        // SAFETY: argv is a NULL-terminated array of pointers to owned C strings
        // that outlive self; optarg (if set) points into one of them.
        unsafe {
            let ch = libc::getopt(self.argc(), self.argv.as_ptr(), self.optstring.as_ptr());
            if ch == -1 {
                return None;
            }
            let c = char::from(u8::try_from(ch).unwrap_or(b'?'));
            let opt_c = char::from(u8::try_from(optopt).unwrap_or(b'?'));
            match c {
                '?' => Some(Opt::Unknown(opt_c)),
                ':' => Some(Opt::MissingArg(opt_c)),
                _ => {
                    let arg = if optarg.is_null() {
                        None
                    } else {
                        Some(
                            std::ffi::CStr::from_ptr(optarg)
                                .to_string_lossy()
                                .into_owned(),
                        )
                    };
                    Some(Opt::Flag(c, arg))
                }
            }
        }
    }
}
