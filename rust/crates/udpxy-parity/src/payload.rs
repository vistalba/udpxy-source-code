// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! Deterministic multicast payloads.

const TS_PKT: usize = 188;
const TS_PER_DGRAM: usize = 7;

/// One datagram of `kind`, number `idx` in the sequence.
pub fn datagram(kind: &str, idx: u32) -> Result<Vec<u8>, String> {
    let d = match kind {
        // 7 MPEG-TS packets, no RTP.
        "ts" => ts_block(idx),
        // RTP (V=2, PT=33 MP2T) + 7 TS packets.
        "rtp" => {
            let mut v = rtp_header(idx, 0, false);
            v.extend(ts_block(idx));
            v
        }
        // RTP with 2 CSRCs and a header extension (1 word) + 7 TS packets.
        "rtp-ext" => {
            let mut v = rtp_header(idx, 2, true);
            v.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]); // CSRCs
            v.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01, 0xAA, 0xBB, 0xCC, 0xDD]); // ext
            v.extend(ts_block(idx));
            v
        }
        // RTP with 2 CSRCs whose bytes look like an extension length (5
        // words) and a real 1-word extension: only RFC 3550 parsing finds the
        // TS payload (issue A8).
        "rtp-ext-csrc" => {
            let mut v = rtp_header(idx, 2, true);
            v.extend_from_slice(&[0, 0, 0, 5, 0, 0, 0, 7]); // CSRCs
            v.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01, 0xAA, 0xBB, 0xCC, 0xDD]);
            v.extend(ts_block(idx));
            v
        }
        // RTP carrying MPEG audio (PT=14) instead of TS.
        "rtp-mpga" => {
            let mut v = rtp_header(idx, 0, false);
            v[1] = 14;
            v.extend(pattern(idx, 1000));
            v
        }
        // Neither TS nor RTP.
        "raw" => {
            let mut v = pattern(idx, 1000);
            v[0] = 0x11;
            v
        }
        // Jumbo TS datagram: 14 packets (2632 bytes), larger than the MTU limit.
        "ts14" => {
            let mut v = ts_block(idx.wrapping_mul(2));
            v.extend(ts_block(idx.wrapping_mul(2).wrapping_add(1)));
            v
        }
        // RTP + 14 TS packets (2644 bytes).
        "rtp14" => {
            let mut v = rtp_header(idx, 0, false);
            v.extend(ts_block(idx.wrapping_mul(2)));
            v.extend(ts_block(idx.wrapping_mul(2).wrapping_add(1)));
            v
        }
        // Empty datagram.
        "empty" => Vec::new(),
        // Small TS datagram: a single packet.
        "ts1" => ts_block(idx)[..TS_PKT].to_vec(),
        other => return Err(format!("unknown payload kind [{other}]")),
    };
    Ok(d)
}

fn ts_block(idx: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(TS_PKT * TS_PER_DGRAM);
    for j in 0..TS_PER_DGRAM {
        let n = idx.wrapping_mul(TS_PER_DGRAM as u32).wrapping_add(j as u32);
        v.push(0x47);
        v.push(0x01);
        v.push(0x00);
        v.push(0x10 | (n & 0x0F) as u8);
        v.extend(pattern(n, TS_PKT - 4));
    }
    v
}

fn rtp_header(idx: u32, cc: u8, ext: bool) -> Vec<u8> {
    let mut v = vec![0x80 | if ext { 0x10 } else { 0 } | (cc & 0x0F), 33];
    v.extend_from_slice(&(idx as u16).to_be_bytes());
    v.extend_from_slice(&idx.wrapping_mul(3000).to_be_bytes());
    v.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    v
}

fn pattern(seed: u32, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (seed.wrapping_mul(31).wrapping_add(i as u32) % 251) as u8)
        .collect()
}
