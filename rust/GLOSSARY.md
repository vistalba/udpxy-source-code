# Glossary (C → Rust)

| C name | Rust name | Meaning |
|---|---|---|
| `struct server_ctx` | `udpxy_app::udpxy::ctx::ServerCtx` | Server state: client table, statistics pipe, current request |
| `struct client_ctx` | `udpxy_app::udpxy::ctx::Client` | One relay: pid, group, client address, throughput, URL tail |
| `struct srv_request` | `udpxy_core::rparse::Request` | Parsed `cmd/param?tail` |
| `struct tput_stat` | `udpxy_app::udpxy::ctx::TputStat` | Throughput record sent relay → server (24 bytes) |
| `struct tps_data` | `udpxy_app::udpxy::ctx::TpsData` | Per-relay throughput accumulator |
| `struct dstream_ctx` | `udpxy_core::dstream::DStream` | Stream type, flags, packet registry |
| `struct rdata_opt` | `udpxy_core::dstream::ReadOpt` | `max_frgs`, `buf_tmout` |
| `struct udpxy_opt` | `udpxy_core::opt::UdpxyOpt` | udpxy options + environment |
| `struct udpxrec_opt` | `udpxy_core::opt::UdpxrecOpt` | udpxrec options |
| `tmfd_t` | `udpxy_app::udpxy::server::Accepted` | Accepted connection, accept time, request bytes so far |
| `upxfmt` (`UPXDT_*`) | `udpxy_core::dstream::StreamType` | UNKNOWN, TS, RTP_TS, UDS, RAW |
| `g_quit` / `g_childexit` | `udpxy_app::sys::{must_quit, CHILD_EXIT}` | Set from the signalfd |
| `prbuf` | `udpxy_core::statuspage` (`String`) | Status page builder |
| `g_flog`, `tmfprintf`, `mperror` | `udpxy_core::log::{Sink, tmlog!, mperror!}` | Application log |
| `fork()` relay child | `udpxy-relay` process (`udpxy_app::udpxy::relay`) | Re-executed binary serving one client (ADR-015) |
| `pselect` + handlers | `udpxy_app::sys::wait_ready` (`poll` + signalfd) | Wait for sockets and signals |
| `read_buf` | `udpxy_app::stream::FdSource` | Datagram source with timeout |
| `write_data` | `udpxy_app::stream::{write_data, write_segments}` | Write a batch (`writev` for RTP payloads) |
| — | `udpxy_app::udpxy::relay::Drainer` | `recvmmsg` batching of already queued datagrams |
| — | `udpxy_core::compat` | Modern / `UDPXY_COMPAT=legacy` switch |
| SSM | `udpxy_net::sock::Membership { source }` | Source-specific multicast (`src@group:port`) |
| — | `cargo xtask` | Project automation in Rust (setcap, docker-check, clients) |
| — | golden data | Results recorded from musl (`tests/data/musl-libc.jsonl`) and the C original (`app-cases/`) |
| — | `udpxy_app::udpxy::fanout` | Fan-out relay: one process per channel, clients handed over by `SCM_RIGHTS` (ADR-016) |
| — | `ctx::{Channel, ChannelKey}` | Running fan-out relays in the server, keyed by mode/group/port/source/interface |
