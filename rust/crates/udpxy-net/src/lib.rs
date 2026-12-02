// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Socket layer of udpxy, ported from `chipmunk/netop.c` and `chipmunk/ifaddr.c`.

#![deny(missing_docs)]

pub mod ifaddr;
pub mod netlink;
pub mod sock;
