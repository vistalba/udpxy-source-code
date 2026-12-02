// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! The pure-Rust C semantics (`udpxy_core::cstr`) against results recorded
//! from musl libc (Alpine, the original image's C library):
//! `tests/data/musl-libc.jsonl` (12 000+ inputs, fixed edge cases and random strings).

use udpxy_core::cstr;

/// Minimal reader for the generator's flat JSON objects.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":");
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    if let Some(r) = rest.strip_prefix('"') {
        let mut end = 0;
        let b = r.as_bytes();
        while end < b.len() {
            if b[end] == b'\\' {
                end += 2;
                continue;
            }
            if b[end] == b'"' {
                break;
            }
            end += 1;
        }
        Some(&r[..end])
    } else {
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('u') => {
                let hex: String = it.by_ref().take(4).collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[test]
fn matches_musl() {
    let data = include_str!("data/musl-libc.jsonl");
    let mut checked = 0;
    let mut failures = Vec::new();
    for line in data.lines() {
        let (Some(f), Some(input)) = (field(line, "f"), field(line, "in")) else {
            continue;
        };
        let input = unescape(input);
        let num = |k: &str| field(line, k).unwrap_or("0").to_owned();
        let ok = match f {
            "atoi" => cstr::atoi(input.as_bytes()).to_string() == num("v"),
            "strtol" => {
                let r = cstr::strtol(input.as_bytes());
                // golden data comes from a 64-bit musl build
                !cfg!(target_pointer_width = "64")
                    || (r.value.to_string() == num("v")
                        && r.consumed.to_string() == num("n")
                        && u8::from(r.errno_set).to_string() == num("e"))
            }
            "strtod" => {
                let r = cstr::strtod(input.as_bytes());
                let e = u8::from(r.is_err()).to_string() == num("e");
                let v = match r {
                    Ok(v) if !v.is_nan() => v.to_bits().to_string() == num("bits"),
                    _ => true,
                };
                e && v
            }
            "inet_aton" => {
                let r = cstr::inet_aton(&input);
                !cfg!(target_pointer_width = "64")
                    || (u8::from(r.is_some()).to_string() == num("ok")
                        && r.map_or(0, u32::from).to_string() == num("v"))
            }
            "inet_pton" => {
                let r = cstr::inet_pton(&input);
                u8::from(r.is_some()).to_string() == num("ok")
                    && r.map_or(0, u32::from).to_string() == num("v")
            }
            _ => true,
        };
        checked += 1;
        if !ok {
            failures.push(line.to_owned());
        }
    }
    assert!(checked > 10_000, "only {checked} golden lines");
    assert!(
        failures.is_empty(),
        "{} mismatches, e.g.:\n{}",
        failures.len(),
        failures
            .iter()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
