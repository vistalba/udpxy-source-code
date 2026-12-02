// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Platform-independent logic of udpxy, ported from `chipmunk/`.
//!
//! | Module | C origin |
//! |---|---|
//! | [`cstr`] | libc semantics used by the original (`atoi`, `inet_aton`, …) |
//! | [`ctime`] | `a2time`, `Zasctime`, log timestamps |
//! | [`util`] | `a2size`/`a2int64`, environment readers |
//! | [`rparse`] | `rparse.c` |
//! | [`rtp`] | `rtp.c` |
//! | [`dstream`] | `dpkt.c` |
//! | [`opt`] | `uopt.c` |
//! | [`statuspage`] | `mkpg.c`, `statpg.h` |
//! | [`appinfo`] | `extrn.c`, `mk_app_info` |
//! | [`log`] | `tmfprintf`, `mperror` |
//! | [`compat`] | modern vs `UDPXY_COMPAT=legacy` |
//! | [`http`] | HTTP/1.1 request line and responses (modern mode) |

pub mod appinfo;
pub mod compat;
pub mod cstr;
pub mod ctime;
pub mod dstream;
pub mod http;
pub mod log;
pub mod opt;
pub mod rparse;
pub mod rtp;
pub mod statuspage;
pub mod util;
