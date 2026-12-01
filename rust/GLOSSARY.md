# Glossary (C → Rust)

| C name | Rust name | Meaning |
|---|---|---|
| `struct server_ctx` | `app::ctx::ServerCtx` | Parent state: listener, client table, stats pipe |
| `struct client_ctx` | `app::ctx::ClientCtx` | One relay child: pid, group, source, throughput, URL tail |
| `struct srv_request` | `core::rparse::Request` | Parsed `cmd/param?tail` |
| `struct tput_stat` / `tps_data` | `app::ctx::TputStat` | Throughput record sent child → parent |
| `struct dstream_ctx` | `core::dstream::DStream` | Stream type, flags, packet registry |
| `struct rdata_opt` | `core::dstream::ReadOpt` | `max_frgs`, `buf_tmout` |
| `struct udpxy_opt` | `core::opt::UdpxyOpt` | udpxy options + env |
| `struct udpxrec_opt` | `core::opt::UdpxrecOpt` | udpxrec options |
| `tmfd_t` | `app::sloop::AcceptedSock` | Accepted fd + accept time |
| `upxfmt` (`UPXDT_*`) | `core::dstream::StreamType` | UNKNOWN, TS, RTP_TS, UDS, RAW |
| `g_quit` | `app::signals::QUIT` (`AtomicBool`) | Termination flag |
| `prbuf` | `core::statuspage` (`String` with cap) | Bounded print buffer |
| SSM | `join_ssm_v4` | Source-specific multicast (`src@group:port`) |
