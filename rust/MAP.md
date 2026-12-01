# Port map

Status: `todo` → `wip` → `ported` (unit tests) → `parity` (differential/replay green) → `done` (gate green).

All units are `done` (2026-12-01): parity replay 106/106 (glibc) and 106/106 (musl, Docker), differential tests against the C functions green, fmt/clippy/tests green.

| Wave | C source | Rust target | Status |
|---|---|---|---|
| 1 | `util.c` (a2size, a2time, a2int64, a2double, env readers) | `udpxy-core::{util,ctime,cstr}` | done |
| 1 | `rparse.c` | `udpxy-core::rparse` | done |
| 1 | `rtp.c` | `udpxy-core::rtp` | done |
| 2 | `dpkt.c` | `udpxy-core::dstream` | done |
| 2 | `uopt.c` | `udpxy-core::opt` | done |
| 2 | `mkpg.c`, `statpg.h`, `prbuf.c` | `udpxy-core::statuspage` | done |
| 3 | `ifaddr.c` | `udpxy-net::ifaddr` (getifaddrs instead of SIOCGIFCONF) | done |
| 3 | `netop.c` | `udpxy-net::sock` | done |
| 4 | `util.c` (daemonize, pidfile, logging, nice) | `udpxy-app::sys`, `udpxy-core::log` | done |
| 4 | `ctx.c` | `udpxy-app::udpxy::ctx` | done |
| 4 | `sloop_p.c` | `udpxy-app::udpxy::server` | done |
| 4 | `udpxy.c` | `udpxy-app::udpxy::{mod,server,relay}` | done |
| 5 | `udpxrec.c` | `udpxy-app::udpxrec` | done |
| 5 | `main.c`, `extrn.c` | `udpxy-app::main`, `udpxy-core::appinfo` | done |
| – | `sloop_s.c`, `osdef.h` non-Linux paths | dropped (ADR-002, ADR-003) | n/a |
| – | `dpkt.c` file/UDS readers (`UDPXY_FILEIO`) | not ported: not in the production build (LIKELY_ISSUES C4) | n/a |
| – | getopt | libc `getopt` via `udpxy-app::getopt` (ADR-007) | done |
