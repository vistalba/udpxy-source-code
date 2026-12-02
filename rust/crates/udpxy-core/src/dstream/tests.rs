// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Unit tests.

use super::*;
use std::collections::VecDeque;

struct Fake(VecDeque<Vec<u8>>);
impl PacketSource for Fake {
    fn read(&mut self, buf: &mut [u8]) -> ReadOutcome {
        match self.0.pop_front() {
            Some(p) => {
                let n = p.len().min(buf.len());
                buf[..n].copy_from_slice(&p[..n]);
                ReadOutcome::Data(n)
            }
            None => ReadOutcome::TimedOut,
        }
    }
    fn fd(&self) -> i32 {
        3
    }
}

fn ts() -> Vec<u8> {
    let mut v = vec![0x47u8; 1316];
    v[1] = 1;
    v
}

fn rtp(pt: u8) -> Vec<u8> {
    let mut v = vec![0x80, pt, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1];
    v.extend(ts());
    v
}

#[test]
fn detects_types() {
    assert_eq!(detect(&ts()), StreamType::Ts);
    assert_eq!(detect(&rtp(33)), StreamType::RtpTs);
    assert_eq!(detect(&rtp(96)), StreamType::Unknown);
    assert_eq!(detect(&[1u8; 100]), StreamType::Unknown);
    assert_eq!(detect(&[0x47u8; 5]), StreamType::Unknown);
}

#[test]
fn udp_ts_batches() {
    let mut ds = DStream::new(Mode::Udp, 1);
    let mut src = Fake(VecDeque::from(vec![ts(), ts()]));
    let mut buf = vec![0u8; 2048];
    let opt = ReadOpt {
        max_frgs: 1,
        buf_tmout: 1,
    };
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1316));
    assert!(!ds.is_scattered());
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1316));
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), None);
}

#[test]
fn udp_rtp_is_stripped() {
    let mut ds = DStream::new(Mode::Udp, 1);
    let mut src = Fake(VecDeque::from(vec![rtp(33)]));
    let mut buf = vec![0u8; 2048];
    let opt = ReadOpt {
        max_frgs: 1,
        buf_tmout: 1,
    };
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1328));
    assert!(ds.is_scattered());
    assert_eq!(ds.segments(), &[(12, 1316)]);
}

#[test]
fn rtp_mode_falls_back_to_ts() {
    let mut ds = DStream::new(Mode::Rtp, 1);
    let mut src = Fake(VecDeque::from(vec![ts()]));
    let mut buf = vec![0u8; 2048];
    let opt = ReadOpt {
        max_frgs: 1,
        buf_tmout: 1,
    };
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1316));
    assert_eq!(ds.stream_type(), StreamType::Ts);
    let mut ds = DStream::new(Mode::Rtp, 1);
    let mut src = Fake(VecDeque::from(vec![rtp(33), ts(), rtp(33)]));
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1328));
    ds.reset_registry();
    // the invalid datagram is skipped, the relay continues
    assert_eq!(read_data(&mut ds, &mut src, &mut buf, &opt), Some(1328));
}

#[test]
fn fill_until_full() {
    let mut ds = DStream::new(Mode::Udp, 24);
    let mut src = Fake((0..40).map(|_| ts()).collect());
    let mut buf = vec![0u8; 32 * 1024];
    let opt = ReadOpt {
        max_frgs: -1,
        buf_tmout: -1,
    };
    // 32768 / 1316 → stops when n >= len - nrcv
    assert_eq!(
        read_data(&mut ds, &mut src, &mut buf, &opt),
        Some(24 * 1316)
    );
}
