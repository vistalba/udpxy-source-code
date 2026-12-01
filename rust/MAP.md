# Port map

Status: `todo` → `wip` → `ported` (unit tests) → `parity` (differential/replay green) → `done` (gate green).

| Wave | C source | Rust target | Status |
|---|---|---|---|
| 1 | `util.c` (a2size, a2time, a2int64, a2double, env readers) | `udpxy-core::util` | todo |
| 1 | `rparse.c` | `udpxy-core::rparse` | todo |
| 1 | `rtp.c` | `udpxy-core::rtp` | todo |
| 2 | `dpkt.c` | `udpxy-core::dstream` | todo |
| 2 | `uopt.c` | `udpxy-core::opt` | todo |
| 2 | `mkpg.c`, `statpg.h`, `prbuf.c` | `udpxy-core::statuspage` | todo |
| 3 | `ifaddr.c` | `udpxy-net::ifaddr` | todo |
| 3 | `netop.c` | `udpxy-net::sock` | todo |
| 4 | `util.c` (daemonize, pidfile, logging, nice) | `udpxy-app::daemon` | todo |
| 4 | `ctx.c` | `udpxy-app::ctx` | todo |
| 4 | `sloop_p.c` | `udpxy-app::sloop` | todo |
| 4 | `udpxy.c` | `udpxy-app::udpxy` | todo |
| 5 | `udpxrec.c` | `udpxy-app::udpxrec` | todo |
| 5 | `main.c`, `extrn.c` | `udpxy-app::main`, `build.rs` | scaffold |
| – | `sloop_s.c`, `osdef.h` non-Linux paths | dropped (ADR-002, ADR-003) | n/a |
