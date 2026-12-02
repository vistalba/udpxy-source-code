// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Data-stream handling from `dpkt.c`: stream-type detection, RTP stripping into
//! a packet registry, and the batching logic of `read_data`.
//!
//! I/O is abstracted behind [`PacketSource`], so the batching rules can be
//! tested without sockets. File input/output (`UDPXY_FILEIO`, UDS format) is not
//! part of the production build and therefore not ported (issue C4).

use crate::{rtp, tmlog};

/// `ETHERNET_MTU`: max bytes read per datagram while the format is (or may be) RTP.
pub const ETHERNET_MTU: usize = 1500;

/// Largest possible UDP payload (+1): the per-datagram read size.
pub const MAX_DATAGRAM: usize = 65536;

/// `upxfmt_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamType {
    /// Not yet detected.
    Unknown,
    /// Plain MPEG-TS.
    Ts,
    /// MPEG-TS carried in RTP (headers removed for the client).
    RtpTs,
    /// Neither TS nor RTP: relayed unchanged.
    Raw,
}

impl StreamType {
    /// `fmt2str`.
    pub fn name(self) -> &'static str {
        match self {
            StreamType::Unknown => "UNKNOWN",
            StreamType::Ts => "MPEG-TS",
            StreamType::RtpTs => "RTP-TS",
            StreamType::Raw => "RAW",
        }
    }
}

/// `get_mstream_type`: classify the first datagram.
pub fn detect(data: &[u8]) -> StreamType {
    let len = data.len();
    if len < rtp::RTP_HDR_SIZE + 1 {
        tmlog!("get_mstream_type: read [-1] bytes, not enough for RTP header\n");
        return StreamType::Unknown;
    }
    if data[0] == rtp::MPEG_TS_SIG {
        return StreamType::Ts;
    }
    if !rtp::verify(&data[..rtp::RTP_HDR_SIZE]) {
        return StreamType::Unknown;
    }
    let Ok(hdrlen) = rtp::hdrlen(data) else {
        return StreamType::Unknown;
    };
    // C also accepts hdrlen == len and then reads one byte past the datagram.
    match data.get(hdrlen) {
        Some(&rtp::MPEG_TS_SIG) => StreamType::RtpTs,
        _ => StreamType::Unknown,
    }
}

/// Relay command that created the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `/udp/`: probe the first datagram.
    Udp,
    /// `/rtp/`: assume RTP over TS, no checks.
    Rtp,
}

/// `struct dstream_ctx`.
#[derive(Debug)]
pub struct DStream {
    stype: StreamType,
    check_fmt: bool,
    scattered: bool,
    drop_packet: bool,
    mtu: usize,
    /// `/rtp/` probes the first datagram and falls back to plain TS (B13).
    prefer_rtp: bool,
    /// A batch was cut short by a read error; it is delivered and the
    /// relay ends afterwards (issue B14).
    ended: bool,
    /// Payload ranges `(offset, len)` inside the data buffer (scattered output).
    pkts: Vec<(usize, usize)>,
}

impl DStream {
    /// `init_dstream_ctx`.
    pub fn new(mode: Mode, nmsgs: usize) -> Self {
        DStream {
            stype: StreamType::Unknown,
            check_fmt: true,
            scattered: false,
            drop_packet: false,
            // datagrams are read completely (B15)
            mtu: MAX_DATAGRAM,
            prefer_rtp: mode == Mode::Rtp,
            ended: false,
            pkts: Vec::with_capacity(nmsgs.max(1)),
        }
    }

    /// The detected stream type.
    pub fn stream_type(&self) -> StreamType {
        self.stype
    }

    /// `F_SCATTERED`: output is the list of payload segments, not the buffer.
    pub fn is_scattered(&self) -> bool {
        self.scattered
    }

    /// Registered payload segments of the current batch.
    pub fn segments(&self) -> &[(usize, usize)] {
        &self.pkts
    }

    /// `reset_pkt_registry`.
    pub fn reset_registry(&mut self) {
        self.drop_packet = false;
        self.pkts.clear();
    }

    /// Bytes to request for the next datagram given `avail` free bytes.
    fn chunk_len(&self, avail: usize) -> usize {
        if self.stype == StreamType::RtpTs || self.check_fmt {
            avail.min(self.mtu)
        } else {
            avail
        }
    }

    /// Max bytes the C code reads for a datagram that starts a new batch in a
    /// buffer of `rbuf_len` bytes (used by opportunistic batching so that every
    /// datagram is truncated exactly like in the original).
    pub fn next_limit(&self, rbuf_len: usize) -> usize {
        if self.stype == StreamType::Raw {
            rbuf_len
        } else {
            self.chunk_len(rbuf_len)
        }
    }

    /// True (once) when the last batch ended because of a read error after
    /// data had been buffered: deliver it, then end the relay.
    pub fn take_ended(&mut self) -> bool {
        std::mem::take(&mut self.ended)
    }

    /// True (once) when the last processed datagram had to be dropped
    /// (invalid RTP in scattered mode).
    pub fn take_drop(&mut self) -> bool {
        std::mem::take(&mut self.drop_packet)
    }

    /// Post-process a datagram received at `buf[off..off + n]`.
    pub fn on_packet(&mut self, buf: &[u8], off: usize, n: usize) {
        let pkt = &buf[off..off + n];
        if self.check_fmt {
            self.stype = if self.prefer_rtp && rtp::verify(pkt) {
                // /rtp/ as requested; anything else is detected (B13)
                StreamType::RtpTs
            } else {
                detect(pkt)
            };
            match self.stype {
                StreamType::RtpTs => self.scattered = true,
                StreamType::Ts => self.scattered = false,
                _ => {
                    self.stype = StreamType::Raw;
                    tmlog!("Unrecognized stream type\n");
                }
            }
            tmlog!("Established stream as [{}]\n", self.stype.name());
            self.check_fmt = false;
        }
        if self.scattered {
            match rtp::payload(pkt) {
                Some((o, l)) => self.pkts.push((off + o, l)),
                None => self.drop_packet = true,
            }
        }
    }
}

/// Outcome of one read from a [`PacketSource`] (C `read_buf` semantics:
/// `EINTR` is retried by the source).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOutcome {
    /// A datagram of this many bytes.
    Data(usize),
    /// An empty datagram (or end of input).
    Eof,
    /// `EAGAIN`: receive timeout.
    TimedOut,
    /// Other error (errno).
    Error(i32),
}

/// A datagram source (multicast socket).
pub trait PacketSource {
    /// Read one datagram into `buf`.
    fn read(&mut self, buf: &mut [u8]) -> ReadOutcome;
    /// Descriptor number for log messages.
    fn fd(&self) -> i32;
}

/// `struct rdata_opt`.
#[derive(Debug, Clone, Copy)]
pub struct ReadOpt {
    /// Max datagrams per batch, `-1` = as many as fit.
    pub max_frgs: i32,
    /// Max seconds to hold data, `-1` = unlimited.
    pub buf_tmout: i64,
}

/// `read_data`: fill `data` with up to `opt.max_frgs` datagrams. Returns the
/// number of bytes in the buffer, or `None` (C `-1`) on timeout/error/EOF or
/// when every datagram of the batch was dropped.
pub fn read_data<S: PacketSource>(
    ds: &mut DStream,
    src: &mut S,
    data: &mut [u8],
    opt: &ReadOpt,
) -> Option<usize> {
    let data_len = data.len() as isize;
    // Monotonic: the hold timeout is immune to wall-clock jumps (C uses
    // time() in whole seconds, issue B27).
    let start = std::time::Instant::now();
    let mut n: isize = 0;
    let mut nrcv: isize = -1;
    let mut m: i32 = 0;
    while opt.max_frgs < 0 || m < opt.max_frgs {
        let off = n as usize;
        nrcv = read_packet(ds, src, data, off);
        if nrcv == SKIP {
            continue;
        }
        if nrcv <= 0 {
            break;
        }
        if ds.drop_packet {
            // invalid datagram: skipped, the stream continues
            ds.drop_packet = false;
            continue;
        }
        n += nrcv;
        if n >= data_len - nrcv {
            break;
        }
        if opt.buf_tmout != -1 {
            let held = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
            if held >= opt.buf_tmout.saturating_mul(1000) {
                break;
            }
        }
        m += 1;
    }
    if nrcv > 0 && n == 0 {
        return None;
    }
    if nrcv <= 0 && n > 0 {
        ds.ended = true;
        return Some(n as usize);
    }
    if nrcv > 0 { Some(n as usize) } else { None }
}

/// `read_packet` result: an empty datagram (skipped).
const SKIP: isize = -2;

fn read_packet<S: PacketSource>(
    ds: &mut DStream,
    src: &mut S,
    data: &mut [u8],
    off: usize,
) -> isize {
    let avail = data.len().saturating_sub(off);
    let chunk = if ds.stype == StreamType::Raw {
        avail
    } else {
        ds.chunk_len(avail)
    };
    if chunk == 0 {
        // C's read_buf does not call read() for a zero length.
        tmlog!("read_data - EOF\n");
        return 0;
    }
    let n = match src.read(&mut data[off..off + chunk]) {
        ReadOutcome::Data(n) => n,
        // An empty datagram is skipped (the original ended the relay).
        ReadOutcome::Eof => return SKIP,
        ReadOutcome::TimedOut => {
            tmlog!("read_buf: socket time-out on read");
            tmlog!("Receive on socket/file [{}] timed out\n", src.fd());
            tmlog!("read_data - EOF\n");
            return 0;
        }
        ReadOutcome::Error(e) => {
            crate::mperror!(e, "read_buf: read");
            tmlog!("read_data - EOF\n");
            return 0;
        }
    };
    if n == 0 {
        tmlog!("read_data - EOF\n");
        return 0;
    }
    if ds.stype != StreamType::Raw || ds.check_fmt {
        ds.on_packet(data, off, n);
    }
    n as isize
}

#[cfg(test)]
mod tests;
