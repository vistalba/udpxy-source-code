// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Robustness: every parser accepts arbitrary input without panicking.
//! (Network-facing input: HTTP requests and multicast datagrams.)

use proptest::prelude::*;
use std::collections::VecDeque;
use udpxy_core::dstream::{self, DStream, Mode, PacketSource, ReadOpt, ReadOutcome};
use udpxy_core::{ctime, http, rparse, rtp, util};

struct Packets(VecDeque<Vec<u8>>);

impl PacketSource for Packets {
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
        0
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn http_parsers_never_panic(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = rparse::get_request(&data);
        if let Ok(rq) = rparse::parse_param(&data) {
            let _ = rparse::parse_udprelay(&rq.param);
        }
        let _ = rparse::parse_udprelay(&String::from_utf8_lossy(&data));
    }

    #[test]
    fn http_request_line_never_panics(data in prop::collection::vec(any::<u8>(), 0..3000)) {
        let _ = http::headers_end(&data);
        if let Ok(rl) = http::parse_request_line(&data) {
            prop_assert!(rl.path.iter().all(|&c| c > 0x20 && c != 0x7f));
            let _ = rparse::parse_param(&rl.path);
        }
    }

    #[test]
    fn rtp_never_panics(data in prop::collection::vec(any::<u8>(), 0..64), legacy in any::<bool>()) {
        udpxy_core::compat::set_thread_mode(Some(legacy));
        let _ = rtp::verify(&data);
        let _ = rtp::hdrlen(&data);
        if let Some((o, l)) = rtp::payload(&data) {
            prop_assert!(o + l <= data.len());
        }
        let _ = dstream::detect(&data);
    }

    #[test]
    fn relay_batches_stay_in_bounds(
        pkts in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..3000), 1..20),
        rtp_mode in any::<bool>(),
        bufsize in 1500usize..8192,
        frgs in prop::sample::select(vec![-1, 1, 3]),
    ) {
        let mode = if rtp_mode { Mode::Rtp } else { Mode::Udp };
        let mut ds = DStream::new(mode, 4);
        let mut src = Packets(pkts.into());
        let mut buf = vec![0u8; bufsize];
        let opt = ReadOpt { max_frgs: frgs, buf_tmout: -1 };
        while let Some(n) = dstream::read_data(&mut ds, &mut src, &mut buf, &opt) {
            prop_assert!(n <= buf.len());
            for &(o, l) in ds.segments() {
                prop_assert!(o + l <= n);
            }
            ds.reset_registry();
        }
    }

    #[test]
    fn number_parsers_never_panic(s in "\\PC{0,40}") {
        let _ = util::a2size(&s);
        let _ = util::a2int64(&s);
        let _ = ctime::a2time(&s, 1_700_000_000);
        let _ = util::flagval_from(Some(&s), 0);
        let _ = util::timeval_from(Some(&s), 0);
    }
}
