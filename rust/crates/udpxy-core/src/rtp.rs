// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! RTP (RFC 3550) helpers from `rtp.c`.
//!
//! The C code reads header bytes through `char`, which is signed on x86 and
//! unsigned on ARM; [`cbyte`] reproduces that so lengths derived from header
//! bytes ≥ 0x80 behave like the C build on the same target.

use crate::tmlog;

pub const MPEG_TS_SIG: u8 = 0x47;
pub const RTP_MIN_SIZE: usize = 4;
pub const RTP_HDR_SIZE: usize = 12;
const RTP_VER2: u8 = 2;
const XTLEN_OFFSET: usize = 14;
const XTSIZE: i64 = 4;
pub const RTP_XTHDRLEN: usize = XTLEN_OFFSET + 4;
const CSRC_SIZE: i64 = 4;
pub const P_MPGA: u8 = 0x0E;
pub const P_MPGV: u8 = 0x20;
pub const P_MPGTS: u8 = 0x21;

/// Value of a byte read through C `char` on this target.
pub fn cbyte(b: u8) -> i64 {
    crate::cstr::widen(core::ffi::c_char::from_ne_bytes([b]))
}

/// `RTP_verify`: true if `buf` starts with an RTP v2 header carrying MPEG audio,
/// video or TS.
pub fn verify(buf: &[u8]) -> bool {
    if buf.len() < RTP_MIN_SIZE || buf.len() < RTP_HDR_SIZE {
        tmlog!(
            "RTP_verify: inappropriate size=[{}] of RTP packet\n",
            buf.len()
        );
        return false;
    }
    let version = (buf[0] & 0xC0) >> 6;
    let pt = buf[1] & 0x7F;
    if version != RTP_VER2 {
        return false;
    }
    match pt {
        P_MPGA | P_MPGV | P_MPGTS => true,
        _ => {
            tmlog!("RTP_verify: unsupported RTP payload type [{pt}]\n");
            false
        }
    }
}

/// Error of [`hdrlen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrErr {
    /// Payload type not supported (`-1`).
    Unsupported,
    /// Extension header present but buffer too short (`ENOMEM`).
    NeedMore,
}

/// `RTP_hdrlen`: bytes to skip before the payload. Requires `buf.len() >= 12`.
/// The value is computed with C `ssize_t`/`size_t` wrap-around semantics.
pub fn hdrlen(buf: &[u8]) -> Result<usize, HdrErr> {
    if buf.len() < RTP_HDR_SIZE {
        return Err(HdrErr::NeedMore);
    }
    if crate::compat::modern() {
        return hdrlen_rfc3550(buf);
    }
    let pt = buf[1] & 0x7F;
    let csrc = i64::from(buf[0] & 0x0F);
    let ext = buf[0] & 0x10 != 0;
    let mut front: i64 = match pt {
        P_MPGA | P_MPGV => 4,
        P_MPGTS => 0,
        _ => {
            tmlog!("RTP_process: Unsupported payload type [{pt}]\n");
            return Err(HdrErr::Unsupported);
        }
    };
    let mut ext_len: i64 = 0;
    if ext {
        if buf.len() < RTP_XTHDRLEN {
            return Err(HdrErr::NeedMore);
        }
        let words = (cbyte(buf[XTLEN_OFFSET]) << 8) + cbyte(buf[XTLEN_OFFSET + 1]);
        ext_len = XTSIZE.wrapping_add(4i64.wrapping_mul(words));
    }
    front = front
        .wrapping_add(RTP_HDR_SIZE as i64)
        .wrapping_add(CSRC_SIZE * csrc)
        .wrapping_add(ext_len);
    Ok(front as usize)
}

/// Header length per RFC 3550 (modern mode): the extension header follows the
/// CSRC list, all fields are unsigned (fixes issue A8).
fn hdrlen_rfc3550(buf: &[u8]) -> Result<usize, HdrErr> {
    let pt = buf[1] & 0x7F;
    let front = match pt {
        P_MPGA | P_MPGV => 4,
        P_MPGTS => 0,
        _ => {
            tmlog!("RTP_process: Unsupported payload type [{pt}]\n");
            return Err(HdrErr::Unsupported);
        }
    };
    let mut off = RTP_HDR_SIZE + 4 * usize::from(buf[0] & 0x0F);
    if buf[0] & 0x10 != 0 {
        let (Some(&hi), Some(&lo)) = (buf.get(off + 2), buf.get(off + 3)) else {
            return Err(HdrErr::NeedMore);
        };
        off += 4 + 4 * usize::from(u16::from_be_bytes([hi, lo]));
    }
    Ok(front + off)
}

/// `RTP_process` with `verify = 1`: the payload range `(offset, len)` inside
/// `buf`, or `None` if the packet must be dropped.
pub fn payload(buf: &[u8]) -> Option<(usize, usize)> {
    if !verify(buf) {
        return None;
    }
    let front = hdrlen(buf).ok()?;
    let back: usize = if buf[0] & 0x20 == 0 {
        0
    } else if crate::compat::modern() {
        usize::from(buf[buf.len() - 1])
    } else {
        // pad_len is read through `char` and assigned to size_t
        cbyte(buf[buf.len() - 1]) as usize
    };
    let len = buf.len();
    let skip = front.wrapping_add(back);
    if len < skip {
        tmlog!("RTP_process: invalid header (skip [{skip}] exceeds packet length [{len}])\n");
        return None;
    }
    let plen = len - skip;
    // Wrapped header lengths would make C read outside the packet (undefined
    // behaviour); drop such packets instead.
    let end = front.checked_add(plen)?;
    if end > len {
        return None;
    }
    Some((front, plen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(pt: u8, cc: u8, x: bool) -> Vec<u8> {
        let mut v = vec![
            0x80 | if x { 0x10 } else { 0 } | cc,
            pt,
            0,
            1,
            0,
            0,
            0,
            0,
            1,
            2,
            3,
            4,
        ];
        v.extend(std::iter::repeat_n(0u8, 4 * cc as usize));
        v
    }

    #[test]
    fn plain_ts() {
        let mut p = hdr(P_MPGTS, 0, false);
        p.extend([0x47u8; 188]);
        assert!(verify(&p));
        assert_eq!(hdrlen(&p), Ok(12));
        assert_eq!(payload(&p), Some((12, 188)));
    }

    #[test]
    fn csrc_and_extension_legacy() {
        crate::compat::with_legacy(true, || {
            let mut p = hdr(P_MPGTS, 2, true);
            p.extend([0xBE, 0xDE, 0x00, 0x01, 1, 2, 3, 4]);
            p.extend([0x47u8; 188]);
            // C reads the extension length at the fixed offset 14, i.e. inside the
            // CSRC list when CC > 0 (issue A8): CSRC bytes 0,0 → 0 words.
            assert_eq!(hdrlen(&p), Ok(12 + 8 + 4));
            p[14] = 0;
            p[15] = 1;
            assert_eq!(hdrlen(&p), Ok(12 + 8 + 8));
            assert_eq!(payload(&p), Some((28, 188)));
        });
    }

    #[test]
    fn csrc_and_extension_rfc3550() {
        crate::compat::with_legacy(false, || {
            let mut p = hdr(P_MPGTS, 2, true);
            p.extend([0xBE, 0xDE, 0x00, 0x01, 1, 2, 3, 4]);
            p.extend([0x47u8; 188]);
            assert_eq!(hdrlen(&p), Ok(12 + 8 + 8));
            assert_eq!(payload(&p), Some((28, 188)));
            // 0x80 words: unsigned in modern mode on every platform
            let mut q = hdr(P_MPGTS, 0, true);
            q.extend([0xBE, 0xDE, 0x00, 0x80]);
            q.extend(vec![0u8; 512]);
            q.extend([0x47u8; 188]);
            assert_eq!(hdrlen(&q), Ok(12 + 4 + 512));
        });
    }

    #[test]
    fn mpga_skips_4() {
        let mut p = hdr(P_MPGA, 0, false);
        p.extend([0u8; 100]);
        assert_eq!(hdrlen(&p), Ok(16));
    }

    #[test]
    fn rejects() {
        assert!(!verify(&[0x47; 20]));
        assert!(!verify(&[0x80, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!verify(&[0x80, 33, 0]));
        let mut p = hdr(P_MPGTS, 0, false);
        p[0] |= 0x20; // padding
        p.push(200); // pad length larger than packet
        assert_eq!(payload(&p), None);
    }
}
