//! Differential tests: the Rust ports against the original C functions,
//! compiled from `chipmunk/` by `build.rs` (feature `c-oracle`).
//!
//! Run with `cargo test -p udpxy-core --features c-oracle`.
#![cfg(feature = "c-oracle")]

use proptest::prelude::*;
use std::ffi::{c_char, c_int, CStr, CString};
use udpxy_core::{cstr, ctime, dstream, rparse, rtp, util};

extern "C" {
    fn get_request(
        src: *const c_char,
        srclen: usize,
        request: *mut c_char,
        rqlen: *mut usize,
    ) -> c_int;
    fn parse_param(
        s: *const c_char,
        slen: usize,
        cmd: *mut c_char,
        clen: usize,
        opt: *mut c_char,
        optlen: usize,
        tail: *mut c_char,
        tlen: usize,
    ) -> c_int;
    fn parse_udprelay(
        opt: *const c_char,
        optlen: usize,
        s_addr: *mut c_char,
        s_addrlen: usize,
        addr: *mut c_char,
        addrlen: usize,
        port: *mut u16,
    ) -> c_int;
    fn a2int64(s: *const c_char, pval: *mut i64) -> c_int;
    fn a2time(s: *const c_char, t: *mut libc::time_t, from: libc::time_t) -> c_int;
    fn RTP_verify(buf: *const c_char, len: usize, log: *mut libc::FILE) -> c_int;
    fn RTP_hdrlen(
        buf: *const c_char,
        len: usize,
        hdrlen: *mut usize,
        log: *mut libc::FILE,
    ) -> c_int;
    fn RTP_process(
        pbuf: *mut *mut libc::c_void,
        len: *mut usize,
        verify: c_int,
        log: *mut libc::FILE,
    ) -> c_int;
    fn get_mstream_type(data: *const c_char, len: usize, log: *mut libc::FILE) -> c_int;
    fn inet_aton(cp: *const c_char, inp: *mut libc::in_addr) -> c_int;
}

fn devnull() -> *mut libc::FILE {
    // SAFETY: valid C strings; the FILE is leaked on purpose (test process).
    unsafe { libc::fopen(c"/dev/null".as_ptr(), c"w".as_ptr()) }
}

fn cbuf_str(b: &[u8]) -> String {
    CStr::from_bytes_until_nul(b)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn c_get_request(src: &[u8]) -> Result<Vec<u8>, i32> {
    let mut buf = src.to_vec();
    buf.push(0); // httpbuf is zero-initialized beyond the received bytes
    let mut out = vec![0u8; rparse::RBUF_SZ];
    let mut len = out.len();
    // SAFETY: buffers are valid and NUL-terminated as the C code expects.
    let rc = unsafe {
        get_request(
            buf.as_ptr().cast(),
            src.len(),
            out.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        Err(rc)
    } else {
        Ok(out[..len].to_vec())
    }
}

fn c_parse_param(s: &[u8]) -> Result<rparse::Request, i32> {
    let mut z = s.to_vec();
    z.push(0);
    let mut cmd = [0u8; 32];
    let mut opt = [0u8; 80];
    let mut tail = [0u8; 256];
    // SAFETY: buffer sizes passed match the allocations.
    let rc = unsafe {
        parse_param(
            z.as_ptr().cast(),
            s.len(),
            cmd.as_mut_ptr().cast(),
            cmd.len(),
            opt.as_mut_ptr().cast(),
            opt.len(),
            tail.as_mut_ptr().cast(),
            tail.len(),
        )
    };
    if rc != 0 {
        return Err(rc);
    }
    Ok(rparse::Request {
        cmd: cbuf_str(&cmd),
        param: cbuf_str(&opt),
        tail: cbuf_str(&tail),
    })
}

fn c_parse_udprelay(param: &str) -> Result<rparse::Relay, i32> {
    let mut p = [0u8; 80];
    let n = param.len().min(79);
    p[..n].copy_from_slice(&param.as_bytes()[..n]);
    let mut s_addr = [0u8; 16];
    let mut addr = [0u8; 16];
    let mut port = 0u16;
    // SAFETY: buffer sizes passed match the allocations.
    let rc = unsafe {
        parse_udprelay(
            p.as_ptr().cast(),
            p.len(),
            s_addr.as_mut_ptr().cast(),
            s_addr.len(),
            addr.as_mut_ptr().cast(),
            addr.len(),
            &mut port,
        )
    };
    if rc != 0 {
        return Err(rc);
    }
    Ok(rparse::Relay {
        src_addr: cbuf_str(&s_addr),
        mcast_addr: cbuf_str(&addr),
        port,
    })
}

fn request_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop::sample::select(b"GET /udp:rtp%~@?.0123456789abc \r\n\0".to_vec()),
        0..120,
    )
}

fn param_text() -> impl Strategy<Value = String> {
    "[0-9.@:%~+\\-^/a-z?]{0,79}"
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    #[test]
    fn get_request_matches_c(mut src in request_bytes(), prefix in prop::bool::ANY) {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        if prefix { let mut v = b"GET /".to_vec(); v.extend(src); src = v; }
        prop_assert_eq!(rparse::get_request(&src), c_get_request(&src));
    }

    #[test]
    fn parse_param_matches_c(s in "[a-z/?=&.:0-9]{0,400}") {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        let b = s.as_bytes();
        prop_assert_eq!(rparse::parse_param(b), c_parse_param(b));
    }

    #[test]
    fn parse_udprelay_matches_c(p in param_text()) {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        // Without '@' C reads an uninitialized buffer (LIKELY_ISSUES A3); the
        // test zero-initializes it, which is what the Rust port models.
        prop_assert_eq!(rparse::parse_udprelay(&p), c_parse_udprelay(&p));
    }

    #[test]
    fn a2int64_matches_c(s in "[ 0-9.+\\-kKmMgGbBx]{0,24}") {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        let cs = CString::new(s.clone()).unwrap_or_default();
        let mut v = 0i64;
        // SAFETY: valid C string and out-pointer.
        let rc = unsafe { a2int64(cs.as_ptr(), &mut v) };
        let c = if rc == 0 { Ok(v) } else { Err(rc) };
        prop_assert_eq!(util::a2int64(&s), c);
    }

    #[test]
    fn a2time_matches_c(s in "[+\\-]?[0-9]{1,3}(:[0-9]{1,2}){0,3}(\\.[0-9]{1,2})?") {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        let cs = CString::new(s.clone()).unwrap_or_default();
        let from = 1_700_000_000;
        let mut t: libc::time_t = 0;
        // SAFETY: valid C string and out-pointer.
        let rc = unsafe { a2time(cs.as_ptr(), &mut t, from as libc::time_t) };
        let c = if rc == 0 { Ok(cstr::widen(t)) } else { Err(rc) };
        prop_assert_eq!(ctime::a2time(&s, from), c);
    }

    #[test]
    fn rtp_matches_c(mut pkt in prop::collection::vec(any::<u8>(), 12..64), v2 in prop::bool::ANY, pt in prop::sample::select(vec![14u8, 32, 33, 96])) {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        if v2 { pkt[0] = (pkt[0] & 0x3f) | 0x80; pkt[1] = pt; }
        let log = devnull();
        // SAFETY: pkt is valid for pkt.len() bytes; C only reads it.
        let c_verify = unsafe { RTP_verify(pkt.as_ptr().cast(), pkt.len(), log) } == 1;
        prop_assert_eq!(rtp::verify(&pkt), c_verify);
        let mut hl = 0usize;
        // SAFETY: as above; len >= 12 as RTP_hdrlen asserts.
        let rc = unsafe { RTP_hdrlen(pkt.as_ptr().cast(), pkt.len(), &mut hl, log) };
        match rtp::hdrlen(&pkt) {
            Ok(h) => { prop_assert_eq!(rc, 0); prop_assert_eq!(h, hl); }
            Err(rtp::HdrErr::Unsupported) => prop_assert_eq!(rc, -1),
            Err(rtp::HdrErr::NeedMore) => prop_assert_eq!(rc, libc::ENOMEM),
        }
        let mut p = pkt.as_ptr() as *mut libc::c_void;
        let mut len = pkt.len();
        // SAFETY: verify=1 bounds the result to the packet in all non-UB cases.
        let rc = unsafe { RTP_process(&mut p, &mut len, 1, log) };
        let c = (rc == 0).then(|| (p as usize - pkt.as_ptr() as usize, len));
        let r = rtp::payload(&pkt);
        // Rust additionally drops packets whose wrapped header length points
        // outside the packet (C undefined behaviour); compare where C is defined.
        if let Some((o, l)) = c {
            if o.checked_add(l).is_some_and(|e| e <= pkt.len()) {
                prop_assert_eq!(r, c);
            }
        } else {
            prop_assert_eq!(r, None);
        }
    }

    #[test]
    fn stream_type_matches_c(mut pkt in prop::collection::vec(any::<u8>(), 13..300), kind in 0u8..3) {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        match kind {
            0 => pkt[0] = 0x47,
            1 => { pkt[0] = 0x80; pkt[1] = 33; pkt[12] = 0x47; }
            _ => {}
        }
        let log = devnull();
        // C reads data[hdrlen] even when hdrlen == len; give it a padded copy
        // and compare only where hdrlen < len.
        let mut padded = pkt.clone();
        padded.push(0);
        // SAFETY: padded has len + 1 readable bytes.
        let c = unsafe { get_mstream_type(padded.as_ptr().cast(), pkt.len(), log) };
        let r = match dstream::detect(&pkt) {
            dstream::StreamType::Unknown => 0,
            dstream::StreamType::Ts => 1,
            dstream::StreamType::RtpTs => 2,
            dstream::StreamType::Raw => 4,
        };
        if rtp::hdrlen(&pkt).map_or(true, |h| h < pkt.len()) {
            prop_assert_eq!(r, c);
        }
    }

    #[test]
    fn inet_aton_matches_libc(s in "[0-9xXa-f. ]{0,20}") {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        let cs = CString::new(s.clone()).unwrap_or_default();
        let mut a = libc::in_addr { s_addr: 0 };
        // SAFETY: valid C string and out-pointer.
        let ok = unsafe { inet_aton(cs.as_ptr(), &mut a) } == 1;
        let c = ok.then(|| std::net::Ipv4Addr::from(u32::from_be(a.s_addr)));
        prop_assert_eq!(cstr::inet_aton(&s), c);
    }

    #[test]
    fn atoi_strtol_match_libc(s in "[ \\t+\\-0-9a]{0,30}") {
        udpxy_core::compat::set_thread_mode(Some(true)); // C = legacy behaviour
        let cs = CString::new(s.clone()).unwrap_or_default();
        // SAFETY: valid C string.
        let c = unsafe { libc::atoi(cs.as_ptr()) };
        prop_assert_eq!(cstr::atoi(s.as_bytes()), c);
    }
}
