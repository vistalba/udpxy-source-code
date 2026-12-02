// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 vistalba (Rust port)
//! `setcap cap_net_bind_service=p FILE` in Rust: writes the
//! `security.capability` extended attribute (`struct vfs_cap_data`, revision 2,
//! little endian): permitted = CAP_NET_BIND_SERVICE, inheritable = none, the
//! effective flag clear (udpxy raises the capability itself only to bind).

use rustix::fs::XattrFlags;

const VFS_CAP_REVISION_2: u32 = 0x0200_0000;
const CAP_NET_BIND_SERVICE: u32 = 10;

/// The attribute value.
pub fn value() -> [u8; 20] {
    let mut v = [0u8; 20];
    v[0..4].copy_from_slice(&VFS_CAP_REVISION_2.to_le_bytes());
    v[4..8].copy_from_slice(&(1u32 << CAP_NET_BIND_SERVICE).to_le_bytes()); // permitted[0]
    // inheritable[0], permitted[1], inheritable[1] stay 0
    v
}

pub fn net_bind_service(file: &str) -> Result<(), String> {
    rustix::fs::setxattr(file, "security.capability", &value(), XattrFlags::empty())
        .map_err(|e| format!("setxattr {file}: {e}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_bytes_as_setcap() {
        // `getfattr -e hex -n security.capability` after `setcap cap_net_bind_service=p`
        assert_eq!(
            super::value(),
            [0, 0, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }
}
