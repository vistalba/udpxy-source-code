// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Behaviour switch: modern (default) or `UDPXY_COMPAT=legacy`.
//!
//! The modern mode fixes the likely issues of the original (issue IDs in `AGENTS.md`)
//! and speaks clean HTTP/1.1. `UDPXY_COMPAT=legacy` restores the behaviour of
//! the C original byte for byte (the 106 recorded parity cases run in this mode).

use std::cell::Cell;
use std::sync::OnceLock;

thread_local! {
    static OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Run `f` with the mode forced to legacy (`true`) or modern (`false`) on the
/// current thread. For tests, which exercise both modes in one process.
pub fn with_legacy<R>(legacy: bool, f: impl FnOnce() -> R) -> R {
    let prev = OVERRIDE.with(|o| o.replace(Some(legacy)));
    let r = f();
    OVERRIDE.with(|o| o.set(prev));
    r
}

/// Force the mode for the current thread (`None` = from the environment).
/// For tests.
pub fn set_thread_mode(legacy: Option<bool>) {
    OVERRIDE.with(|o| o.set(legacy));
}

/// True when `UDPXY_COMPAT=legacy` (case-insensitive) is set.
pub fn legacy() -> bool {
    if let Some(v) = OVERRIDE.with(Cell::get) {
        return v;
    }
    static LEGACY: OnceLock<bool> = OnceLock::new();
    *LEGACY.get_or_init(|| {
        std::env::var("UDPXY_COMPAT")
            .map(|v| v.trim().eq_ignore_ascii_case("legacy"))
            .unwrap_or(false)
    })
}

/// True in the default (modern) mode.
pub fn modern() -> bool {
    !legacy()
}
