// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! POSIX `getopt(3)` in pure Rust, with the exact behaviour and messages of
//! musl libc (the C library of the original Alpine image, ADR-007/ADR-015):
//! no argument permutation (option parsing stops at the first operand),
//! bundled flags (`-vT`), attached or separate arguments (`-p4022`, `-p 4022`),
//! `--` ends the options, and the diagnostics
//! `prog: unrecognized option: x` / `prog: option requires an argument: p`.

use crate::eprint_raw;
use std::ffi::OsString;

/// One `getopt` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opt {
    /// An option character with its argument (if the optstring requires one).
    Flag(char, Option<String>),
    /// `'?'`: unknown option or missing argument; holds `optopt`.
    Unknown(char),
    /// `':'`: missing argument (only with a leading `:` in the optstring).
    MissingArg(char),
}

/// Iterator over the options of `args` (`args[0]` is the program name).
pub struct Getopt {
    args: Vec<String>,
    optstring: Vec<char>,
    colon_mode: bool,
    optind: usize,
    optpos: usize,
}

impl Getopt {
    pub fn new(args: &[OsString], optstring: &str) -> Self {
        let mut chars: Vec<char> = optstring.chars().collect();
        if matches!(chars.first(), Some('+' | '-')) {
            chars.remove(0);
        }
        Getopt {
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
            colon_mode: chars.first() == Some(&':'),
            optstring: chars,
            optind: 1,
            optpos: 0,
        }
    }

    /// Index of the first operand after option processing (`optind`).
    pub fn optind(&self) -> usize {
        self.optind
    }

    /// Argument at `i`.
    pub fn arg(&self, i: usize) -> Option<String> {
        self.args.get(i).cloned()
    }

    pub fn args_len(&self) -> usize {
        self.args.len()
    }

    fn msg(&self, text: &str, c: char) {
        let prog = self.args.first().map_or("", String::as_str);
        eprint_raw(&format!("{prog}{text}{c}\n"));
    }
}

impl Iterator for Getopt {
    type Item = Opt;

    fn next(&mut self) -> Option<Opt> {
        let cur: Vec<char> = self.args.get(self.optind)?.chars().collect();
        if self.optpos == 0 {
            if cur.first() != Some(&'-') || cur.len() == 1 {
                return None; // operand or "-"
            }
            if cur.len() == 2 && cur[1] == '-' {
                self.optind += 1; // "--"
                return None;
            }
            self.optpos = 1;
        }
        let c = cur[self.optpos];
        self.optpos += 1;
        if self.optpos >= cur.len() {
            self.optind += 1;
            self.optpos = 0;
        }
        let found = self.optstring.iter().position(|&d| d == c);
        let Some(i) = found.filter(|_| c != ':') else {
            if !self.colon_mode {
                self.msg(": unrecognized option: ", c);
            }
            return Some(Opt::Unknown(c));
        };
        if self.optstring.get(i + 1) != Some(&':') {
            return Some(Opt::Flag(c, None));
        }
        // option with argument: rest of this word, or the next word
        let optional = self.optstring.get(i + 2) == Some(&':');
        if self.optpos > 0 {
            let rest: String = cur[self.optpos..].iter().collect();
            self.optind += 1;
            self.optpos = 0;
            return Some(Opt::Flag(c, Some(rest)));
        }
        if optional {
            return Some(Opt::Flag(c, None));
        }
        match self.args.get(self.optind) {
            Some(a) => {
                let a = a.clone();
                self.optind += 1;
                Some(Opt::Flag(c, Some(a)))
            }
            None => {
                self.optind += 1;
                if self.colon_mode {
                    return Some(Opt::MissingArg(c));
                }
                self.msg(": option requires an argument: ", c);
                Some(Opt::Unknown(c))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str], opts: &str) -> (Vec<Opt>, usize) {
        let a: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut g = Getopt::new(&a, opts);
        let v: Vec<Opt> = g.by_ref().collect();
        (v, g.optind())
    }

    #[test]
    fn musl_semantics() {
        let (v, i) = run(&["udpxy", "-vT", "-p4022", "-c", "5", "rest"], "vTp:c:");
        assert_eq!(
            v,
            vec![
                Opt::Flag('v', None),
                Opt::Flag('T', None),
                Opt::Flag('p', Some("4022".into())),
                Opt::Flag('c', Some("5".into()))
            ]
        );
        assert_eq!(i, 5);
        // no permutation: stops at the first operand
        let (v, i) = run(&["udpxrec", "out.ts", "-c", "x"], "c:");
        assert!(v.is_empty());
        assert_eq!(i, 1);
        let (v, _) = run(&["udpxy", "-x"], "p:");
        assert_eq!(v, vec![Opt::Unknown('x')]);
        let (v, _) = run(&["udpxy", "-p"], "p:");
        assert_eq!(v, vec![Opt::Unknown('p')]);
        let (v, i) = run(&["udpxy", "--", "-p"], "p:");
        assert!(v.is_empty());
        assert_eq!(i, 2);
        let (v, _) = run(&["udpxy", "-p"], ":p:");
        assert_eq!(v, vec![Opt::MissingArg('p')]);
    }
}
