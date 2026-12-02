// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2008-2018 Pavel V. Cherenkov (udpxy, original C version)
// Copyright (C) 2026 vistalba (Rust port)
//! Executing a request: status, restart and starting relays (`udp_relay`).

use super::*;

pub(crate) fn process_command(cfg: &Config, s: &Socket, ctx: &mut ServerCtx) -> i32 {
    let fd = s.as_fd();
    let head = ctx.head_only;
    match ctx.rq.cmd.as_str() {
        "udp" | "rtp" => {
            if ctx.clfree > 0 {
                udp_relay(cfg, s, ctx)
            } else {
                send_error(fd, 503, "client limit reached", head);
                tmlog!("Client limit [{}] has been reached.\n", ctx.cl.len());
                0
            }
        }
        "status" => report_status(s, ctx, Page::Status, head),
        // UDPXY_ALLOW_RESTART=0 (opt-in hardening) answers /restart/ like an
        // unknown command, so no client can terminate all streams.
        "restart" if cfg.opt.allow_restart => {
            let _ = report_status(s, ctx, Page::Restart, head);
            if !head {
                stop_all_clients(ctx);
            }
            0
        }
        _ => {
            tmlog!(
                "Unrecognized command [{}] - ignoring.\n",
                log::sanitize(&ctx.rq.cmd)
            );
            send_error(fd, 404, "unknown request", head);
            0
        }
    }
}

/// `udp_relay`: validate the address and start the relay process.
pub(crate) fn udp_relay(cfg: &Config, s: &Socket, ctx: &mut ServerCtx) -> i32 {
    let fd = s.as_fd();
    let head = ctx.head_only;
    let parsed = match rparse::parse_udprelay(&ctx.rq.param) {
        Ok(r) => r,
        Err(rc) => {
            tmlog!(
                "Error [{rc}] parsing parameters [{}]\n",
                log::sanitize(&ctx.rq.param)
            );
            send_error(fd, 400, "invalid address", head);
            return rc;
        }
    };
    let src = if parsed.src_addr.is_empty() {
        Ipv4Addr::UNSPECIFIED
    } else {
        match cstr::inet_pton(&parsed.src_addr) {
            Some(a) => a,
            None => {
                tmlog!("Invalid  address: [{}]\n", log::sanitize(&parsed.src_addr));
                send_error(fd, 400, "invalid source address", head);
                return 3;
            }
        }
    };
    let Some(group) = cstr::inet_pton(&parsed.mcast_addr) else {
        tmlog!("Invalid address: [{}]\n", log::sanitize(&parsed.mcast_addr));
        send_error(fd, 400, "invalid multicast address", head);
        return 3;
    };
    if head {
        // HEAD: the stream exists and is answerable; no subscription, no fork.
        if !group.is_multicast() {
            send_error(fd, 400, "not a multicast address", true);
            return 3;
        }
        send_raw(fd, &stream_head(cfg));
        return 0;
    }

    let peer = sock::peer_v4(s);
    let key = ChannelKey {
        rtp: ctx.rq.cmd == "rtp",
        group,
        port: parsed.port,
        src,
        ifaddr: ctx.mcast_inaddr,
    };
    let use_fanout = fanout::enabled();
    let id = ctx.next_client_id();
    if use_fanout {
        if peer.is_err() {
            return ctx.add_client(0, id, &parsed.mcast_addr, parsed.port, peer);
        }
        if let Some(ch) = ctx.channels.iter_mut().find(|c| c.open && c.key == key) {
            match fanout::send_client(&ch.ctl, id, fd) {
                Ok(()) => {
                    ch.clients += 1;
                    let pid = ch.pid;
                    return ctx.add_client(pid, id, &parsed.mcast_addr, parsed.port, peer);
                }
                Err(e) => {
                    // the relay keeps its clients; this one gets a new relay
                    mperror!(
                        sys::errno_of(&e),
                        "udp_relay: hand-over to relay [{}]",
                        ch.pid
                    );
                    ch.open = false;
                }
            }
        }
    }
    let o = &cfg.opt;
    let params = relay::Params {
        rtp: ctx.rq.cmd == "rtp",
        group,
        port: parsed.port,
        src,
        ifaddr: ctx.mcast_inaddr,
        log: !log::is_null(),
        verbose: o.is_verbose,
        tpstat: o.cl_tpstat,
        rbuf_len: o.rbuf_len,
        rbuf_msgs: o.rbuf_msgs,
        dhold_tmout: o.dhold_tmout,
        mcast_refresh: o.mcast_refresh,
        footer: o.h200_ftr.clone(),
        client: id,
        fanout: use_fanout,
    };
    let started = if use_fanout {
        fanout::control_pair().and_then(|(srv, rel)| {
            let pid = relay::spawn(cfg, &rel, ctx.pipe_w.as_ref(), &params)?;
            drop(rel);
            fanout::send_client(&srv, id, fd)?;
            ctx.channels.push(Channel {
                key,
                pid,
                ctl: srv,
                clients: 1,
                open: true,
            });
            Ok(pid)
        })
    } else {
        relay::spawn(cfg, s, ctx.pipe_w.as_ref(), &params)
    };
    let pid = match started {
        Ok(pid) => pid,
        Err(e) => {
            // C registers a client with pid -1 when fork() fails and leaks the
            // slot; answer the request instead (hardening).
            mperror!(sys::errno_of(&e), "udp_relay: fork");
            send_error(fd, 500, "cannot start relay", false);
            return 3;
        }
    };
    ctx.add_client(pid, id, &parsed.mcast_addr, parsed.port, peer)
}
