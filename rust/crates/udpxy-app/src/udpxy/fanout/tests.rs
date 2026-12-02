// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Unit tests.

use super::*;

#[test]
fn tail_skips_written_bytes() {
    let data = b"abcdefghij";
    let mut out = Vec::new();
    append_tail(&mut out, data, &[(0, 3), (5, 5)], 4);
    assert_eq!(out, b"ghij");
    out.clear();
    append_tail(&mut out, data, &[(0, 3), (5, 5)], 0);
    assert_eq!(out, b"abcfghij");
}

#[test]
fn hand_over_and_report() {
    let (srv, rel) = control_pair().expect("pair");
    let (a, _b) = rustix::net::socketpair(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .expect("client pair");
    send_client(&srv, 42, a.as_fd()).expect("send");
    let (id, fd) = recv_client(&rel).expect("recv").expect("some");
    assert_eq!(id, 42);
    assert!(rustix::io::write(&fd, b"x").is_ok());
    send_gone(&rel, 42);
    assert_eq!(recv_gone(&srv), Ok(Some(42)));
    assert_eq!(recv_gone(&srv), Err(Errno::AGAIN));
    drop(rel);
    assert_eq!(recv_gone(&srv), Ok(None));
    drop(srv);
}

#[test]
fn slow_client_is_buffered_then_flushed() {
    let (a, b) = rustix::net::socketpair(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
    .expect("pair");
    let mut c = Out {
        id: 1,
        fd: a,
        pending: vec![7u8; 1000],
        off: 0,
        stalled: Some(Instant::now()),
        tps: None,
        dead: false,
    };
    c.flush();
    assert_eq!(c.backlog(), 0);
    assert!(c.stalled.is_none());
    let mut got = [0u8; 2000];
    assert_eq!(rustix::io::read(&b, &mut got), Ok(1000));
}
