//! Interface lookup (`ifaddr.c`): `get_ipv4_address`, `get_addrport`.

use std::ffi::CStr;
use std::net::Ipv4Addr;
use udpxy_core::cstr;

/// Size of the C address buffers (`IPADDR_STR_SIZE`).
const IPADDR_STR_SIZE: usize = 16;

/// First IPv4 address of the interface `name` (`if2addr`).
pub fn if2addr(name: &str) -> Option<Ipv4Addr> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a list and stores its head in `head`; it is
    // released with freeifaddrs below and not used afterwards.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return None;
    }
    let mut found = None;
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: `cur` is a node of the list returned by getifaddrs (non-null,
        // valid until freeifaddrs); ifa_name is a NUL-terminated string and
        // ifa_addr, when non-null, points to a sockaddr of family sa_family.
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null()
                && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET
                && CStr::from_ptr(ifa.ifa_name).to_bytes() == name.as_bytes()
            {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                found = Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
                break;
            }
            cur = ifa.ifa_next;
        }
    }
    // SAFETY: head came from a successful getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    found
}

/// `get_ipv4_address`: an address as given (if `inet_aton` accepts it) or the
/// address of the named interface. Returns the string the C code stores.
pub fn get_ipv4_address(s: &str) -> Option<String> {
    if cstr::inet_aton(s).is_some() {
        return Some(cstr::truncate(s, IPADDR_STR_SIZE - 1));
    }
    if2addr(s).map(|a| a.to_string())
}

pub const ERR_NOPORT: i32 = -1;
pub const ERR_BADADDR: i32 = -2;
pub const ERR_BADPORT: i32 = -3;
pub const ERR_OVERFLOW: i32 = -4;

/// `get_addrport`: split `addr:port`.
pub fn get_addrport(s: &str) -> Result<(String, i32), i32> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < IPADDR_STR_SIZE && i < b.len() && b[i] != b':' {
        i += 1;
    }
    if i >= IPADDR_STR_SIZE {
        return Err(ERR_OVERFLOW);
    }
    let addr = String::from_utf8_lossy(&b[..i]).into_owned();
    if b.get(i) != Some(&b':') {
        return Err(ERR_NOPORT);
    }
    if cstr::inet_aton(&addr).is_none() {
        return Err(ERR_BADADDR);
    }
    i += 1;
    // C checks `i >= len` (16) here: a 15-character address can never carry a
    // port (LIKELY_ISSUES B24).
    let legacy_limit = udpxy_core::compat::legacy() && i >= IPADDR_STR_SIZE;
    if legacy_limit || i >= b.len() {
        // modern: 15-character addresses work (B24)
        return Err(ERR_NOPORT);
    }
    let port = cstr::atoi(&b[i..]);
    if port <= 0 || port > i32::from(u16::MAX) {
        return Err(ERR_BADPORT);
    }
    Ok((addr, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(get_ipv4_address("127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(get_ipv4_address("lo").as_deref(), Some("127.0.0.1"));
        assert_eq!(get_ipv4_address("nosuchif0"), None);
    }

    #[test]
    fn addrport() {
        assert_eq!(
            get_addrport("239.1.1.1:5000"),
            Ok(("239.1.1.1".into(), 5000))
        );
        assert_eq!(get_addrport("239.1.1.1"), Err(ERR_NOPORT));
        assert_eq!(get_addrport("239.1.1.1:"), Err(ERR_NOPORT));
        assert_eq!(get_addrport("foo:1"), Err(ERR_BADADDR));
        assert_eq!(get_addrport("239.1.1.1:0"), Err(ERR_BADPORT));
        assert_eq!(get_addrport("239.1.1.1:65536"), Err(ERR_BADPORT));
        assert_eq!(get_addrport("1234567890123456:1"), Err(ERR_OVERFLOW));
        udpxy_core::compat::with_legacy(true, || {
            assert_eq!(get_addrport("239.100.100.100:5000"), Err(ERR_NOPORT));
        });
        udpxy_core::compat::with_legacy(false, || {
            assert_eq!(
                get_addrport("239.100.100.100:5000"),
                Ok(("239.100.100.100".into(), 5000))
            );
        });
    }
}
