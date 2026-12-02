# AGENTS.md — working on udpxy-rust

Rust port by vistalba of udpxy by Pavel V. Cherenkov (GPL-3.0-or-later).
User-facing documentation is in [`README.md`](README.md). This file is for developers and
coding agents: constraints, architecture, rules, decisions, tests.

## Goals and constraints (user decisions)

* Drop-in for the C udpxy and the `vistalba/udpxy` image: HTTP clients (Plex, Jellyfin,
  VLC, iOS apps) must not notice a difference; requests that work must keep working.
* Pure Rust: no C/C++/shell code in the repository, no C library calls, no `libc`/`socket2`/
  `cc`/`nix` in the shipped binary (CI checks this). The only non-Rust code left is musl,
  linked statically by Rust's `std` itself (unavoidable on stable).
* Secure, stable, fast. Authentication stays outside (reverse proxy).
* Modern behaviour is the default; `UDPXY_COMPAT=legacy` must stay byte-exact to the C
  original (all recorded cases).
* Targets: x86_64, aarch64, armv7 (static musl). Linux only.

## Layout

| Path | Content |
|---|---|
| `rust/crates/udpxy-core` | Pure logic: request parsing (`rparse`), HTTP (`http`), RTP, stream detection/batching (`dstream`), options (`opt`), status page, logging (`log`), musl-compatible `strtol`/`strtod`/`inet_aton`/`strerror` (`cstr`), time (`ctime`, tz-rs), mode switch (`compat`) |
| `rust/crates/udpxy-net` | Sockets (rustix): listener, multicast/SSM, interface lookup; `raw.rs` = syscalls rustix lacks (`recvmmsg`, `SO_RCVLOWAT`, `SIOCGIFADDR`) |
| `rust/crates/udpxy-app` | The binary, dispatched on `argv[0]`: `udpxy`, `udpxrec`, `udpxy-healthcheck`, `udpxy-relay` (internal) |
| `rust/crates/udpxy-parity` | Test harness (not shipped): `parity record/replay/bench` |
| `rust/crates/xtask` | Automation (not shipped): `cargo xtask setcap / licenses / docker-check / clients` |
| `rust/cases/legacy/` | 115 cases, run with `UDPXY_COMPAT=legacy` (`suite.toml`): recorded from the C original (Alpine/musl build) plus the hardening and stability changes that apply to all modes |
| `rust/cases/modern/` | 155 cases of the default behaviour (HTTP/1.1, fixes, fan-out, client header profiles) |
| `rust/Dockerfile` | Context = repository root. Builder cross-compiles with `rust-lld`; runtime `FROM scratch` with the license bundle |
| `.github/workflows/` | `rust.yml` (fmt, clippy, tests, MSRV, ARM via QEMU, parity, clients, audit), `docker-rust.yml` (drop-in check, multi-arch build, push on dispatch) |

## Architecture

* **Server** (`udpxy/server.rs`): non-blocking listener, `poll` over listener, statistics
  pipe, fan-out control sockets, accepted connections and a `signalfd` (`sys::wait_ready`).
  No signal handlers anywhere: signals are blocked and read from the signalfd.
* **Relays** are new processes, not forks (ADR-015): the server starts `/proc/self/exe`
  as `udpxy-relay key=value…`; fd 0 = client (or control socket), fd 1 = statistics pipe
  (`-S`), fd 2 = log. Relays have no capabilities (`NO_NEW_PRIVS`), inherit nothing else,
  and end on SIGTERM by the default action.
* **Fan-out** (`udpxy/fanout.rs`, ADR-016): one relay per channel key (mode, group, port,
  source, interface). Clients are handed over a `SOCK_SEQPACKET` socket with
  `SCM_RIGHTS`; the relay reports departures; the server closes the control socket when
  the last client left. Per-client output buffers (limit 8 MiB, stall 5 s).
* **Hot path**: one `read`, one `recvmmsg(MSG_DONTWAIT)` for already queued datagrams
  (`relay::Drainer`), one `writev` per client. Byte stream identical to one datagram per
  batch (property test).
* **Statistics**: 24-byte `tput_stat` record per client (pid, client id in the padding).
* **Daemon mode** (root without `-T`): re-exec with a marker, then `setsid`/`chdir`/`umask`.
* **udpxrec** (`udpxrec.rs`): same binary; end time is a deadline of the reads (no `alarm`).

## Rules

1. Faithful first: legacy mode reproduces the original; behaviour changes go into modern
   mode only (exceptions: security and stability fixes that clients cannot notice).
2. Never edit an `.expected` file by hand; only `parity record` writes them. A failing
   legacy case means the code is wrong. Re-record modern cases only for intended changes
   and review the diff.
3. No `unwrap`/`expect`/`panic!`/`todo!` (workspace lints; allowed in tests).
   Lints with `#[expect(..., reason)]`, never `#[allow]`.
4. `unsafe` only for raw system calls and descriptor ownership (`udpxy-net/src/raw.rs`,
   `udpxy-app/src/sys.rs`, `relay.rs`), each block with `// SAFETY:`.
5. Single-threaded processes (no threads in udpxy itself).
6. C integer semantics where they are observable (`wrapping_*`, musl parsing rules).
7. Gate before every commit: `cargo fmt --all --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`,
   the parity suites below.
8. No model names or session details in commits, code or docs.

## Decisions (ADR summary)

| ADR | Decision |
|---|---|
| 001 | Big-bang rewrite; the C original was the oracle (recorded cases) |
| 002 | Process per client like the original (later: re-exec, ADR-015; fan-out, ADR-016) |
| 003 | Targets x86_64, aarch64, armv7; Linux only |
| 004 | Bug compatibility by default; deviations need user approval |
| 005 | udpxrec is ported |
| 009 | Docker image `udpxy-rust`, same path and `UDPXY_OPTS` |
| 011 | Security hardening without breaking changes (XSS, log injection, pidfile, opt-in restart lock) |
| 012 | Non-root image (uid 10001) with permitted file capability `cap_net_bind_service` |
| 013 | Client-invisible stability/performance changes (batching, immediate stop, complete writes) |
| 014 | Modern HTTP/1.1 behaviour as default, `UDPXY_COMPAT=legacy` as fallback |
| 015 | Pure Rust: rustix/syscalls, musl semantics reimplemented, signalfd, re-exec, `FROM scratch` |
| 016 | Fan-out: one relay per channel, `UDPXY_FANOUT=0` / legacy keep one per client |

(ADR 006–008 and 010 — dependency choices and libc use — are superseded by 015.)

## Tests

```sh
cd rust
cargo build --release
./target/release/parity replay --bin target/release/udpxy   # all suites, parallel (~40 s)
./target/release/parity replay --bin target/release/udpxy --case modern/fanout
cargo xtask clients                     # needs ffmpeg/ffprobe; VLC, Chrome optional
cargo xtask docker-check [IMAGE]        # image: all suites + smoke tests; ARCHES="arm64 arm/v7" with QEMU
./target/release/parity bench --bin target/release/udpxy --clients 10 --seconds 6 --rate 20000
```

* Multicast on `lo` is required: `sudo ip link set lo multicast on` where missing; relays
  in tests join via `-m 127.0.0.1`.
* Docker builds behind a proxy: `DOCKER_BUILD_FLAGS="--network host --build-arg HTTPS_PROXY=…"`.
* Benchmarks on shared VMs are noisy: compare several runs, musl binaries from the image,
  and `strace -c` syscall counts.

**Case format** (`*.toml` + `*.expected`): `kind` (`cli`, `server`, `rec`), `app`
(argv[0]), `args`, `env` (on top of the suite's `suite.toml`), `steps`. Steps: `request` (send, read until close), `open`
(send, keep connection as `id`), `send` (multicast datagrams of a payload kind from
`udpxy-parity/src/payload.rs`), `drain` (read until idle: length + sha256), `close`,
`sleep`, `split`. Placeholders: `{PORT}`, `{OUT}`, `{CASES}` (suite directory). Normalized noise: uname,
dates, PIDs, ports, output path, throughput, timestamps, HTTP dates, status page length.
New case: write the toml, `parity record --bin … --case modern/http/name`, review the
`.expected`, replay a few times. Cases run in parallel (`--jobs`); the harness never
runs two cases with the same multicast group at once, so reuse of groups only costs time.

## Issue IDs of the original

Code comments refer to these IDs. Status in modern mode unless noted.

| ID | Issue in the C original | Status |
|---|---|---|
| A1–A7 | Memory-safety bugs (uninitialised buffers, over-reads, signed overflow) | impossible in safe Rust |
| A3 | `/udp/@group` used an uninitialised source | `400` |
| A8 | RTP extension read at a fixed offset (wrong with CSRCs) | RFC 3550 |
| A9 | Stored XSS via URL tail on `/status/` | escaped (all modes) |
| A10 | Request data logged verbatim | control chars escaped (all modes) |
| A11 | `/restart/` unauthenticated GET | kept; `UDPXY_ALLOW_RESTART=0` |
| A12 | Pidfile follows symlinks | `O_NOFOLLOW` |
| B1, B2 | `-M`/`-i`/`-p` wrap or report the wrong value | rejected with the input |
| B3, B4 | udpxrec: silent `-c` error; wrong "defaults to now" | fixed |
| B5, B6 | Usage shows wrong defaults | fixed |
| B7–B9 | No answer to bad requests; `GET /` searched anywhere; inconsistent headers | HTTP/1.1, proper codes |
| B10 | Port 65535 rejected, long groups truncated | fixed |
| B11 | Query tail > 255 silently truncated | `414` |
| B12 | `/restart/` ended relays only after 5 s | immediate (all modes) |
| B13 | `/rtp/` with plain TS closed without data | passed through |
| B14 | Buffered data dropped at receive timeout | delivered |
| B15 | Datagrams truncated to 1500 B / `-B` | complete up to 64 KiB |
| B16 | Partial `writev` not continued | continued (all modes) |
| B17 | Relay kept other clients' sockets open | impossible (re-exec, close-on-exec) |
| B18–B20, B22, B24, B26 | udpxrec: lost datagrams, exit 3 at `-e`, stops before `-M`, empty log name, 15-char groups, never overwrites | fixed |
| B21 | udpxrec without `-m` joins on the default interface | log hint |
| B23 | Status page buffer limit | not reachable |
| B25, B27 | Pause detection never reset; `-H` in wall-clock seconds | fixed (all modes) |
| C1 | Wrong variable names in the old README | documented correctly |
| C2, C3 | Root without `-T` daemonizes; pidfile lock per port | unchanged (use `-T`) |
| C4 | `-r`/`-w` file I/O | not ported (not in the production build) |
| C5, C6 | glibc vs musl `getopt` / `strtol` differences | musl semantics everywhere; flag words in modern |

## Releases and attribution

* Only `ghcr.io/vistalba/udpxy-rust:latest` is documented; other tags are private test
  builds and must not appear in the docs. Behaviour differences are configured by the
  documented environment variables, not by tags.
* Every source file starts with an SPDX header (`GPL-3.0-or-later`), the copyright of the
  original author (files derived from the C code) and `Copyright (C) 2026 vistalba (Rust port)`.
  Keep `LICENSE`, `NOTICE` and the license bundle in the image (`cargo xtask licenses`).
* All repository content (code, comments, docs, case notes, commit messages) is English.
