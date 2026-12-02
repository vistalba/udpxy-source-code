// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Opportunistic batching: datagrams already queued are taken together.

use super::*;

/// Extra buffer space for opportunistic batching: 16 slots of the maximum
/// datagram size (virtual memory; only the bytes actually received become
/// resident).
pub(crate) const BATCH_EXTRA: usize = 16 * dstream::MAX_DATAGRAM;

/// Max datagrams taken per drain.
pub(crate) const BATCH_MAX: usize = 64;

/// Opportunistic batching for the default `-R 1`: after the blocking read of
/// one datagram, the datagrams that are *already queued* are taken with
/// non-blocking `recv` calls and written together with one `writev`. No datagram waits longer
/// than before; each one is truncated to exactly the length the C code reads
/// for a new batch, so the byte stream sent to the client is identical.
#[derive(Default)]
pub(crate) struct Drainer {
    segs: Vec<(usize, usize)>,
    slots: Vec<(usize, usize)>,
    lens: Vec<usize>,
}

impl Drainer {
    pub(crate) fn drain(
        &mut self,
        ds: &mut DStream,
        fd: BorrowedFd<'_>,
        data: &mut [u8],
        first: usize,
        rbuf_len: usize,
    ) -> u32 {
        self.segs.clear();
        if !ds.is_scattered() {
            self.segs.push((0, first));
        }
        let limit = ds.next_limit(rbuf_len);
        let mut extra = 0;
        if limit == 0 {
            return extra;
        }
        let k = (data.len().saturating_sub(first) / limit).min(BATCH_MAX);
        if k == 0 {
            return extra;
        }
        self.slots.clear();
        self.slots
            .extend((0..k).map(|i| (first + i * limit, limit)));
        let got = sock::recv_queued(fd, data, &self.slots, &mut self.lens);
        for i in 0..got {
            let (off, _) = self.slots[i];
            let len = self.lens[i];
            if len == 0 {
                continue; // empty datagram: skipped
            }
            ds.on_packet(data, off, len);
            if ds.take_drop() {
                continue; // invalid RTP: skipped
            }
            if !ds.is_scattered() {
                self.segs.push((off, len));
            }
            extra += 1;
        }
        extra
    }

    /// Output ranges of the batch.
    pub(crate) fn segments<'a>(&'a self, ds: &'a DStream) -> &'a [(usize, usize)] {
        if ds.is_scattered() {
            ds.segments()
        } else {
            &self.segs
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rustix::net::{AddressFamily, SocketFlags, SocketType, sockopt};
    use udpxy_core::dstream::{Mode, ReadOpt, read_data};

    /// Unix datagram socket pair; the receiving end is non-blocking so the
    /// reference reader stops when the queue is empty.
    fn pair(dgrams: &[Vec<u8>]) -> (OwnedFd, OwnedFd) {
        let (r, w) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .expect("socketpair");
        let big = 4 * 1024 * 1024;
        for fd in [&r, &w] {
            let _ = sockopt::set_socket_send_buffer_size(fd, big);
            let _ = sockopt::set_socket_recv_buffer_size(fd, big);
        }
        for d in dgrams {
            let _ = rustix::io::write(&w, d);
        }
        // the reference reader stops at the empty queue (EAGAIN = timeout)
        let _ = sock::set_nblock(&r, true);
        (r, w)
    }

    fn collect(out: &mut Vec<u8>, data: &[u8], segs: &[(usize, usize)]) {
        for &(o, l) in segs {
            out.extend_from_slice(&data[o..o + l]);
        }
    }

    /// Short timeout: the queue is complete before reading starts.
    const T: Option<Duration> = Some(Duration::from_millis(1));

    /// The original: one datagram per batch (-R 1).
    fn reference(mode: Mode, rbuf: usize, dgrams: &[Vec<u8>]) -> Vec<u8> {
        let (r, _w) = pair(dgrams);
        let mut src = FdSource::new(r.as_fd(), T);
        let mut ds = DStream::new(mode, 1);
        let mut data = vec![0u8; rbuf];
        let opt = ReadOpt {
            max_frgs: 1,
            buf_tmout: 1,
        };
        let mut out = Vec::new();
        while let Some(n) = read_data(&mut ds, &mut src, &mut data, &opt) {
            if ds.is_scattered() {
                collect(&mut out, &data, ds.segments());
            } else {
                out.extend_from_slice(&data[..n]);
            }
            ds.reset_registry();
        }
        out
    }

    fn batched(mode: Mode, rbuf: usize, dgrams: &[Vec<u8>]) -> Vec<u8> {
        let (r, _w) = pair(dgrams);
        let mut src = FdSource::new(r.as_fd(), T);
        let mut ds = DStream::new(mode, 1);
        let mut data = vec![0u8; rbuf + BATCH_EXTRA];
        let opt = ReadOpt {
            max_frgs: 1,
            buf_tmout: 1,
        };
        let mut drainer = Drainer::default();
        let mut out = Vec::new();
        while let Some(n) = read_data(&mut ds, &mut src, &mut data[..rbuf], &opt) {
            drainer.drain(&mut ds, r.as_fd(), &mut data, n, rbuf);
            collect(&mut out, &data, drainer.segments(&ds));
            ds.reset_registry();
        }
        out
    }

    fn datagram() -> impl Strategy<Value = Vec<u8>> {
        (0u8..4, 13usize..3000, any::<u8>()).prop_map(|(kind, len, seed)| {
            let mut v: Vec<u8> = (0..len).map(|i| seed.wrapping_add(i as u8)).collect();
            match kind {
                0 => v[0] = 0x47,
                1 | 2 => {
                    v[0] = 0x80;
                    v[1] = 33;
                    v[12] = 0x47;
                }
                _ => {}
            }
            v
        })
    }

    #[test]
    fn params_roundtrip() {
        let p = Params {
            rtp: true,
            group: Ipv4Addr::new(239, 1, 2, 3),
            port: 1234,
            src: Ipv4Addr::UNSPECIFIED,
            ifaddr: Ipv4Addr::new(10, 0, 0, 1),
            log: true,
            verbose: false,
            tpstat: true,
            rbuf_len: 2048,
            rbuf_msgs: -1,
            dhold_tmout: 1,
            mcast_refresh: 60,
            client: 9,
            fanout: true,
            footer: "X-A: 1\r\nX-B: a=b".to_owned(),
        };
        let args: Vec<OsString> = p.to_args().into_iter().map(OsString::from).collect();
        assert_eq!(Params::parse(&args), Some(p));
        let mut bad = args.clone();
        bad.push(OsString::from("evil=1"));
        assert_eq!(Params::parse(&bad), None);
        assert_eq!(Params::parse(&args[1..]), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        #[test]
        fn batching_keeps_the_byte_stream(
            dgrams in prop::collection::vec(datagram(), 1..80),
            rtp_mode in any::<bool>(),
            rbuf in prop::sample::select(vec![2048usize, 4096, 65536]),
        ) {
            let mode = if rtp_mode { Mode::Rtp } else { Mode::Udp };
            prop_assert_eq!(batched(mode, rbuf, &dgrams), reference(mode, rbuf, &dgrams));
        }
    }
}
