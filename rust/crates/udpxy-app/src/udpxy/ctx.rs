// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Server and client context (`ctx.c`): client table and throughput statistics
//! sent from relay children to the server over a pipe.

use crate::sys::{EAGAIN, EINTR};
use rustix::fd::{AsFd, OwnedFd};
use rustix::pipe::PipeFlags;
use udpxy_core::rparse::Request;
use udpxy_core::statuspage::ClientInfo;
use udpxy_core::{ctime, mperror, tmlog};

/// `struct tput_stat` as sent through the pipe (`#[repr(C)]` layout:
/// i32 sender id, padding, f64 bytes, f64 seconds = 24 bytes). The 4 padding
/// bytes carry the client id, so a fan-out relay reports per client.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TputStat {
    pub sender_id: i32,
    pub client_id: u32,
    pub nbytes: f64,
    pub nsec: f64,
}

/// Wire size of [`TputStat`].
pub const TPUT_STAT_LEN: usize = 24;

impl TputStat {
    pub fn to_bytes(self) -> [u8; TPUT_STAT_LEN] {
        let mut b = [0u8; TPUT_STAT_LEN];
        b[0..4].copy_from_slice(&self.sender_id.to_ne_bytes());
        b[4..8].copy_from_slice(&self.client_id.to_ne_bytes());
        b[8..16].copy_from_slice(&self.nbytes.to_ne_bytes());
        b[16..24].copy_from_slice(&self.nsec.to_ne_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; TPUT_STAT_LEN]) -> Self {
        let mut i = [0u8; 4];
        let mut c = [0u8; 4];
        let mut f1 = [0u8; 8];
        let mut f2 = [0u8; 8];
        i.copy_from_slice(&b[0..4]);
        c.copy_from_slice(&b[4..8]);
        f1.copy_from_slice(&b[8..16]);
        f2.copy_from_slice(&b[16..24]);
        TputStat {
            sender_id: i32::from_ne_bytes(i),
            client_id: u32::from_ne_bytes(c),
            nbytes: f64::from_ne_bytes(f1),
            nsec: f64::from_ne_bytes(f2),
        }
    }
}

/// `struct client_ctx`.
#[derive(Debug, Clone, Default)]
pub struct Client {
    pub pid: i32,
    /// Client id (unique per server run); a fan-out relay serves several.
    pub id: u32,
    pub mcast_addr: String,
    pub mcast_port: u16,
    pub src_addr: String,
    pub src_port: u16,
    pub tstat: TputStat,
    pub tail: String,
}

impl Client {
    pub fn info(&self) -> ClientInfo {
        ClientInfo {
            pid: self.pid,
            src_addr: self.src_addr.clone(),
            src_port: self.src_port,
            mcast_addr: self.mcast_addr.clone(),
            mcast_port: self.mcast_port,
            tail: self.tail.clone(),
            sender_id: self.tstat.sender_id,
            nbytes: self.tstat.nbytes,
            nsec: self.tstat.nsec,
        }
    }
}

/// `struct server_ctx` (without the listening socket, owned by the loop).
pub struct ServerCtx {
    pub listen_addr: String,
    pub listen_port: u16,
    pub mcast_ifc_addr: String,
    pub mcast_inaddr: std::net::Ipv4Addr,
    pub rq: Request,
    /// modern: the current request is `HEAD` (answer with headers only).
    pub head_only: bool,
    /// Client slots; `pid == 0` means free (C keeps a fixed array).
    pub cl: Vec<Client>,
    pub clfree: usize,
    pub rcv_tmout: u16,
    pub snd_tmout: u16,
    /// Statistics pipe: read end (server, non-blocking) and write end
    /// (handed to each relay process as its standard output).
    pub pipe_r: Option<OwnedFd>,
    pub pipe_w: Option<OwnedFd>,
    /// Fan-out relays (one per channel), see `fanout.rs`.
    pub channels: Vec<Channel>,
    next_id: u32,
}

/// What identifies a multicast channel: clients with the same key share one
/// fan-out relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelKey {
    pub rtp: bool,
    pub group: std::net::Ipv4Addr,
    pub port: u16,
    pub src: std::net::Ipv4Addr,
    pub ifaddr: std::net::Ipv4Addr,
}

/// A running fan-out relay.
pub struct Channel {
    pub key: ChannelKey,
    pub pid: i32,
    /// Server end of the control socket (client hand-over, departures).
    pub ctl: OwnedFd,
    pub clients: u32,
    /// Accepts new clients (false after a failed hand-over: the relay keeps
    /// its clients, new ones get a new relay).
    pub open: bool,
}

impl ServerCtx {
    /// `init_server_ctx`.
    pub fn new(max: usize, laddr: &str, lport: u16, mifc_addr: &str) -> Result<Self, i32> {
        let (r, w) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC).map_err(|e| {
            mperror!(e.raw_os_error(), "init_server_ctx: pipe");
            3
        })?;
        if udpxy_net::sock::set_nblock(&r, true).is_err() {
            return Err(3);
        }
        Ok(ServerCtx {
            listen_addr: udpxy_core::cstr::truncate(laddr, 15),
            listen_port: lport,
            mcast_ifc_addr: udpxy_core::cstr::truncate(mifc_addr, 15),
            mcast_inaddr: std::net::Ipv4Addr::UNSPECIFIED,
            rq: Request::default(),
            head_only: false,
            cl: vec![Client::default(); max],
            clfree: max,
            rcv_tmout: 0,
            snd_tmout: 0,
            pipe_r: Some(r),
            pipe_w: Some(w),
            channels: Vec::new(),
            next_id: 0,
        })
    }

    /// `free_server_ctx`: close the pipe ends still open.
    pub fn close_pipes(&mut self) {
        self.pipe_r = None;
        self.pipe_w = None;
    }

    /// `find_client`.
    pub fn find_client(&self, pid: i32) -> Option<usize> {
        self.cl.iter().position(|c| c.pid == pid)
    }

    /// New client id (never 0).
    pub fn next_client_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    /// `add_client`. `peer` is the HTTP client's address (`get_src_info`).
    pub fn add_client(
        &mut self,
        pid: i32,
        id: u32,
        maddr: &str,
        mport: u16,
        peer: std::io::Result<std::net::SocketAddrV4>,
    ) -> i32 {
        let Some(i) = self.find_client(0) else {
            return 3;
        };
        let tail = self.rq.tail.clone();
        let c = &mut self.cl[i];
        c.pid = pid;
        c.id = id;
        c.mcast_addr = udpxy_core::cstr::truncate(maddr, 15);
        c.mcast_port = mport;
        if !tail.is_empty() {
            c.tail = tail;
        }
        match peer {
            Ok(a) => {
                c.src_addr = a.ip().to_string();
                c.src_port = a.port();
            }
            Err(e) => {
                mperror!(e.raw_os_error().unwrap_or(0), "get_src_info: getpeername");
                c.pid = 0;
                return 3;
            }
        }
        c.tstat = TputStat::default();
        self.clfree -= 1;
        let c = &self.cl[i];
        tmlog!(
            "Added client: pid=[{pid}], maddr=[{maddr}], mport=[{mport}], saddr=[{}], sport=[{}]\n",
            c.src_addr,
            c.src_port
        );
        0
    }

    /// `delete_client`: a relay process exited — remove all its clients
    /// (one, or several for a fan-out relay) and its channel.
    pub fn delete_client(&mut self, pid: i32) {
        for i in 0..self.cl.len() {
            if self.cl[i].pid == pid && pid > 0 {
                self.free_slot(i);
                tmlog!("Deleted client: pid=[{pid}]\n");
            }
        }
        self.channels.retain(|c| c.pid != pid);
    }

    /// One client of a fan-out relay has gone. Returns true when it was known.
    pub fn delete_client_id(&mut self, pid: i32, id: u32) -> bool {
        match self
            .cl
            .iter()
            .position(|c| c.pid == pid && c.id == id && pid > 0)
        {
            Some(i) => {
                self.free_slot(i);
                tmlog!("Deleted client: pid=[{pid}], id=[{id}]\n");
                true
            }
            None => false,
        }
    }

    fn free_slot(&mut self, i: usize) {
        self.cl[i].pid = 0;
        self.cl[i].id = 0;
        self.cl[i].tail.clear();
        self.clfree += 1;
    }

    /// `tpstat_read`: one statistics record from the pipe.
    pub fn tpstat_read(&mut self) {
        let mut buf = [0u8; TPUT_STAT_LEN];
        let Some(r) = self.pipe_r.as_ref() else {
            return;
        };
        match rustix::io::read(r, &mut buf) {
            Ok(0) => {}
            Ok(n) if n != TPUT_STAT_LEN => {
                tmlog!("tpstat_read - read [{n}] bytes from pipe, expected [{TPUT_STAT_LEN}]\n");
            }
            Ok(_) => {
                let ts = TputStat::from_bytes(&buf);
                let pos = self.cl.iter().position(|c| {
                    c.pid == ts.sender_id
                        && c.pid > 0
                        && (ts.client_id == 0 || c.id == ts.client_id)
                });
                match pos {
                    Some(i) => self.cl[i].tstat = ts,
                    None => tmlog!("tpstat_read - cannot find client [{}]\n", ts.sender_id),
                }
            }
            Err(e) => {
                let c = e.raw_os_error();
                if c != EINTR && c != EAGAIN {
                    mperror!(c, "tpstat_read: read");
                }
            }
        }
    }
}

/// `struct tps_data`: per-child statistics accumulator.
pub struct TpsData {
    pid: i32,
    client_id: u32,
    tm_from: i64,
    niter: f64,
    nbytes: f64,
}

impl TpsData {
    /// `tpstat_init(…, SET_PID)` for client `client_id` of this relay.
    pub fn new(client_id: u32) -> Self {
        TpsData {
            pid: i32::try_from(std::process::id()).unwrap_or(0),
            client_id,
            tm_from: ctime::now(),
            niter: 0.0,
            nbytes: 0.0,
        }
    }

    /// `tpstat_update`: send an update every 1000 datagrams or 10 seconds.
    /// (C counts loop iterations, which equal datagrams without batching.)
    pub fn update(&mut self, pipe_w: impl AsFd, nbytes: isize, datagrams: u32) {
        const MAX_NOUPDATE_ITER: f64 = 1000.0;
        const MAX_SEC: f64 = 10.0;
        self.nbytes += nbytes as f64;
        let nsec = (ctime::now() - self.tm_from) as f64;
        self.niter += f64::from(datagrams);
        if !(self.niter >= MAX_NOUPDATE_ITER || nsec >= MAX_SEC) {
            return;
        }
        self.niter = 0.0;
        let ts = TputStat {
            sender_id: self.pid,
            client_id: self.client_id,
            nbytes: self.nbytes,
            nsec,
        };
        let ok = match rustix::io::write(pipe_w, &ts.to_bytes()) {
            Ok(n) if n == TPUT_STAT_LEN => true,
            Ok(n) => {
                tmlog!("tpstat_update - wrote [{n}] bytes to pipe, expected [{TPUT_STAT_LEN}]\n");
                false
            }
            Err(e) => {
                let c = e.raw_os_error();
                if c != EINTR && c != EAGAIN {
                    mperror!(c, "tpstat_update: write");
                    false
                } else {
                    true
                }
            }
        };
        if ok {
            self.tm_from = ctime::now();
            self.niter = 0.0;
            self.nbytes = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tput_roundtrip() {
        let t = TputStat {
            sender_id: 1234,
            client_id: 7,
            nbytes: 1.5e6,
            nsec: 10.0,
        };
        assert_eq!(TputStat::from_bytes(&t.to_bytes()), t);
    }
}
