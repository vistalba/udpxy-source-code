// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! One client of a fan-out relay: its socket and its output buffer.

use super::*;

/// One client of the relay.
pub(crate) struct Out {
    pub(crate) id: u32,
    pub(crate) fd: OwnedFd,
    /// Bytes not yet accepted by the socket: `pending[off..]`.
    pub(crate) pending: Vec<u8>,
    pub(crate) off: usize,
    /// Since when the client has not taken all data.
    pub(crate) stalled: Option<Instant>,
    pub(crate) tps: Option<TpsData>,
    pub(crate) dead: bool,
}

impl Out {
    pub(crate) fn backlog(&self) -> usize {
        self.pending.len() - self.off
    }

    /// Write as much of the backlog as the socket takes.
    pub(crate) fn flush(&mut self) {
        while self.backlog() > 0 {
            match rustix::io::write(&self.fd, &self.pending[self.off..]) {
                Ok(0) => break,
                Ok(n) => {
                    self.off += n;
                    self.stalled = Some(Instant::now());
                }
                Err(Errno::INTR) => continue,
                Err(Errno::AGAIN) => break,
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
        if self.backlog() == 0 {
            self.pending.clear();
            self.off = 0;
            self.stalled = None;
        } else if self.off > self.pending.len() / 2 {
            self.pending.drain(..self.off);
            self.off = 0;
        }
    }
}

/// Append `segs` of `data` to `out`, skipping the first `skip` bytes.
pub(crate) fn append_tail(
    out: &mut Vec<u8>,
    data: &[u8],
    segs: &[(usize, usize)],
    mut skip: usize,
) {
    for &(o, l) in segs {
        let Some(seg) = data.get(o..o + l) else {
            continue;
        };
        if skip >= seg.len() {
            skip -= seg.len();
            continue;
        }
        out.extend_from_slice(&seg[skip..]);
        skip = 0;
    }
}
