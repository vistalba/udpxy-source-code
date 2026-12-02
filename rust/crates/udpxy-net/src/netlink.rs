// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! IPv4 address of a network interface by name, read from the kernel over
//! rtnetlink (`RTM_GETADDR` dump) — safe Rust, no `ioctl`.

use rustix::net::netlink::SocketAddrNetlink;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType};
use std::net::Ipv4Addr;

const NLMSG_HDRLEN: usize = 16;
const NLMSG_DONE: u16 = 3;
const NLMSG_ERROR: u16 = 2;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_DUMP: u16 = 0x300;
const AF_INET: u8 = 2;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_LABEL: u16 = 3;
/// `struct ifaddrmsg`: family, prefixlen, flags, scope, index (u32).
const IFADDRMSG_LEN: usize = 8;

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_ne_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_ne_bytes([
        *b.get(i)?,
        *b.get(i + 1)?,
        *b.get(i + 2)?,
        *b.get(i + 3)?,
    ]))
}

/// The `RTM_GETADDR` dump request for IPv4 addresses.
fn request() -> [u8; NLMSG_HDRLEN + IFADDRMSG_LEN] {
    let mut r = [0u8; NLMSG_HDRLEN + IFADDRMSG_LEN];
    let len = u32::try_from(r.len()).unwrap_or(u32::MAX);
    r[0..4].copy_from_slice(&len.to_ne_bytes());
    r[4..6].copy_from_slice(&RTM_GETADDR.to_ne_bytes());
    r[6..8].copy_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
    r[8..12].copy_from_slice(&1u32.to_ne_bytes()); // sequence number
    r[NLMSG_HDRLEN] = AF_INET;
    r
}

/// Outcome of parsing one datagram of the dump.
#[derive(Debug, PartialEq, Eq)]
enum Part {
    Found(Ipv4Addr),
    More,
    Done,
}

/// Look for an address labelled `name` in one netlink datagram.
fn parse(buf: &[u8], name: &str) -> Part {
    let mut off = 0;
    while off + NLMSG_HDRLEN <= buf.len() {
        let Some(len) = u32_at(buf, off).and_then(|l| usize::try_from(l).ok()) else {
            return Part::Done;
        };
        let Some(kind) = u16_at(buf, off + 4) else {
            return Part::Done;
        };
        if len < NLMSG_HDRLEN || off + len > buf.len() {
            return Part::Done;
        }
        match kind {
            NLMSG_DONE | NLMSG_ERROR => return Part::Done,
            RTM_NEWADDR => {
                let msg = &buf[off + NLMSG_HDRLEN..off + len];
                if let Some(a) = address_of(msg, name) {
                    return Part::Found(a);
                }
            }
            _ => {}
        }
        off += align4(len);
    }
    Part::More
}

/// The IPv4 address of an `RTM_NEWADDR` payload whose label is `name`.
fn address_of(msg: &[u8], name: &str) -> Option<Ipv4Addr> {
    if msg.first() != Some(&AF_INET) || msg.len() < IFADDRMSG_LEN {
        return None;
    }
    let (mut label, mut local, mut address) = (None, None, None);
    let mut off = IFADDRMSG_LEN;
    while off + 4 <= msg.len() {
        let alen = usize::from(u16_at(msg, off)?);
        let atype = u16_at(msg, off + 2)?;
        if alen < 4 || off + alen > msg.len() {
            break;
        }
        let data = &msg[off + 4..off + alen];
        match atype {
            IFA_LABEL => {
                let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
                label = std::str::from_utf8(&data[..end]).ok();
            }
            IFA_LOCAL if data.len() == 4 => {
                local = Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]))
            }
            IFA_ADDRESS if data.len() == 4 => {
                address = Some(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
            }
            _ => {}
        }
        off += align4(alen);
    }
    (label == Some(name)).then_some(local.or(address)).flatten()
}

/// First IPv4 address of the interface `name` (the address whose label is
/// `name`, i.e. not an alias such as `eth0:1`).
pub fn interface_ipv4(name: &str) -> Option<Ipv4Addr> {
    const IFNAMSIZ: usize = 16;
    if name.is_empty() || name.len() >= IFNAMSIZ || name.contains('\0') {
        return None;
    }
    let s = rustix::net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        None, // NETLINK_ROUTE
    )
    .ok()?;
    rustix::net::sendto(
        &s,
        &request(),
        SendFlags::empty(),
        &SocketAddrNetlink::new(0, 0),
    )
    .ok()?;
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let (n, _) = rustix::net::recv(&s, &mut buf, RecvFlags::empty()).ok()?;
        if n == 0 {
            return None;
        }
        match parse(&buf[..n], name) {
            Part::Found(a) => return Some(a),
            Part::Done => return None,
            Part::More => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback() {
        assert_eq!(interface_ipv4("lo"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(interface_ipv4("nosuchif0"), None);
        assert_eq!(interface_ipv4(""), None);
    }

    #[test]
    fn parses_a_dump() {
        // one RTM_NEWADDR for "eth7" with IFA_LOCAL 10.1.2.3, then DONE
        let mut m = vec![0u8; NLMSG_HDRLEN];
        m.extend([AF_INET, 24, 0, 0, 5, 0, 0, 0]);
        m.extend(8u16.to_ne_bytes());
        m.extend(IFA_LOCAL.to_ne_bytes());
        m.extend([10, 1, 2, 3]);
        m.extend(9u16.to_ne_bytes());
        m.extend(IFA_LABEL.to_ne_bytes());
        m.extend(b"eth7\0\0\0\0");
        let len = u32::try_from(m.len()).unwrap_or(0);
        m[0..4].copy_from_slice(&len.to_ne_bytes());
        m[4..6].copy_from_slice(&RTM_NEWADDR.to_ne_bytes());
        assert_eq!(parse(&m, "eth7"), Part::Found(Ipv4Addr::new(10, 1, 2, 3)));
        assert_eq!(parse(&m, "eth8"), Part::More);
        let mut done = vec![0u8; NLMSG_HDRLEN];
        done[0..4].copy_from_slice(&16u32.to_ne_bytes());
        done[4..6].copy_from_slice(&NLMSG_DONE.to_ne_bytes());
        assert_eq!(parse(&done, "eth7"), Part::Done);
        assert_eq!(parse(&[1, 2, 3], "eth7"), Part::More);
    }
}
