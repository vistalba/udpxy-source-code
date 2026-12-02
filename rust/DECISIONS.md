# Architecture Decision Records

ADRs are numbered and never renumbered. A superseded decision gets a new ADR.

## ADR-001: Big-bang rewrite, C original as oracle
Status: accepted (2026-12-01)
The Rust app is written next to `chipmunk/` instead of a strangler/front-door setup.
Parity is proven by black-box replay of cases recorded from the C binary (`rust/app-cases/`)
and differential tests of pure functions against the C sources. `chipmunk/` stays unchanged
(until ADR-015 removed it after the migration).

## ADR-002: Process model = fork() per client, like the original
Status: accepted (2026-12-01)
The parent runs a single-threaded `pselect` loop; each relay runs in a forked child and reports
throughput over a pipe. Consequences: no tokio, no threads anywhere in the process (fork safety),
`unsafe` limited to `fork` and `sigaction` with `// SAFETY:` comments. Only the pselect loop
(`sloop_p.c`) is ported; `sloop_s.c` (plain select) is dropped.

## ADR-003: Targets
Status: accepted (2026-12-01)
`x86_64-unknown-linux-gnu` and `armv7-unknown-linux-gnueabihf`, plus musl variants for static
router binaries. FreeBSD, macOS, HP-UX and Cygwin code paths from `osdef.h` are dropped. IPv4 only.

## ADR-004: Bug compatibility
Status: accepted (2026-12-01)
Observable behaviour (status codes, headers, HTML, log texts, exit codes, env vars) is kept,
including harmless quirks. Memory-safety bugs of the original (e.g. `report_status` memset of
`sizeof(bufsz)`, uninitialised `m_addr` in `udp_relay`) disappear by construction; each resulting
observable difference is listed in `rust/known-diffs.md`.

## ADR-005: udpxrec is ported
Status: accepted (2026-12-01)
Same binary, dispatch on `argv[0]`, installed with a `udpxrec` symlink as today.

## ADR-006: Minimal dependency set
Status: accepted (2026-12-01)
Runtime: `nix`, `socket2`, `libc`, `lexopt`. Dev: `proptest`, `cc`, `trycmd`. No tokio, no clap
(binary size on ARMv7, getopt-exact usage/errors written by hand).

## ADR-007: Use the platform libc `getopt`
Status: superseded by ADR-015 (musl `getopt` reimplemented in Rust)
Argument permutation and error texts differ between glibc (`invalid option -- 'x'`) and musl
(`unrecognized option: x`). The current Docker image is Alpine/musl. Calling libc `getopt(3)`
through a small wrapper (`udpxy-app/src/getopt.rs`) makes the Rust build behave exactly like
the C build on the same libc. Proven: glibc 106/106 and musl 106/106 replay.

## ADR-008: libc for C number/address parsing
Status: accepted (2026-12-01)
`atoi`, `strtol`, `strtod`, `inet_aton`, `inet_pton` are called through libc instead of being
re-implemented. The differential tests found that a Rust re-implementation diverged from glibc
(`inet_aton("0x ")`), and musl differs from glibc again. Pure FFI calls with NUL-safe wrappers
(`udpxy-core/src/cstr.rs`).

## ADR-009: Docker image `udpxy-rust`
Status: accepted (2026-12-01)
Drop-in for `vistalba/udpxy`: Alpine runtime, `/usr/local/bin/udpxy` (static musl binary),
same `ENTRYPOINT ["sh","-c","/usr/local/bin/udpxy ${UDPXY_OPTS}"]`, plus a `udpxrec` symlink.
Base images are pinned (`rust:1.100-alpine3.24`; runtime `alpine:3.24`, since ADR-015 `scratch`) instead of `alpine:latest`.
Platforms: linux/amd64, linux/arm64, linux/arm/v7. Publishing to a registry only on manual
workflow dispatch.

## ADR-010: Actual dependency set (supersedes ADR-006)
Status: accepted (2026-12-01)
Runtime: `libc` and `socket2` only. `nix`, `lexopt`, `trycmd` were not needed: process control is
a handful of syscalls wrapped in `udpxy-app/src/sys.rs`, option parsing is libc `getopt`
(ADR-007), CLI cases are covered by the parity harness. Dev/test: `proptest`, `cc` (C oracle).
The harness crate `udpxy-parity` (not shipped) uses `regex`, `serde`, `toml`, `sha2`.

## ADR-011: Security hardening without breaking changes
Status: accepted (2026-12-01), branch `claude/rust-security-hardening`
On request of the user, security-relevant behaviour of the original is fixed where legitimate
use is unaffected: HTML escaping on the status page, sanitized logs, socket hygiene in relay
children, `O_NOFOLLOW` pidfile, opt-in `UDPXY_ALLOW_RESTART=0`, digest-pinned images, dependency
audit. Behaviour that clients or scripts could depend on stays identical (106/106 parity).
Details: `SECURITY.md`; deviations: `known-diffs.md`; tests: `hardening-cases/`.

## ADR-012: Non-root image with a permitted file capability
Status: accepted (2026-12-01), branch `claude/rust-optimized`
User choice: non-root by default. The binary gets `cap_net_bind_service=p` (permitted only, no
effective bit, so `execve` never fails with `--cap-drop ALL`); udpxy raises it just for a bind to a
port < 1024 and then drops all capabilities (+ `NO_NEW_PRIVS`). `--user 0` restores root behaviour.
Authentication is not part of udpxy (user: Basic Auth in the reverse proxy).

## ADR-013: Client-invisible stability and performance changes
Status: accepted (2026-12-01), branch `claude/rust-optimized`
Kept: fork-per-client model (user choice), all request formats and response bytes. Changed: fast
stop/reap, complete writes, monotonic clocks, split requests, opportunistic `recvmmsg` batching for
`-R 1`, 1 MiB receive buffer, healthcheck, `exec` entrypoint. Evidence: `OPTIMIZATION.md`.

## ADR-014: Modern mode as default, `UDPXY_COMPAT=legacy` as fallback
Status: accepted (2026-12-01), branch `claude/rust-modern`
User decision: clean HTTP/1.1 and the likely issues fixed by default. The original behaviour stays
available byte for byte with `UDPXY_COMPAT=legacy` (parity suite runs in that mode). The switch is
read once per process (`udpxy_core::compat`), tests can force a mode per thread. Real-client
matrix (ffmpeg/Jellyfin/Plex patterns, VLC, iOS headers, browser) guards player compatibility.

## ADR-015: Pure Rust — no C library calls, relays by re-exec, FROM scratch
Status: accepted (2026-12-01), branch `claude/rust-pure`
User decision: everything in Rust, no C/C++/shell code or C libraries. Consequences:
- System calls through `rustix` (linux_raw backend) and `syscalls` (inline asm); `libc` and
  `socket2` removed. libc functions whose results the original exposes (`strtol`, `strtod`,
  `inet_aton`, `inet_pton`, `strerror`, `getopt`, `localtime`) are reimplemented with **musl**
  semantics (the original image is Alpine) and checked against golden data from musl.
- No `fork()` in a Rust program without libc support (stale thread id in the C runtime of `std`
  makes `abort`/`raise` target the parent): each client is served by a new process image,
  `/proc/self/exe` started as `udpxy-relay` with the connection on fd 0. Gains: ASLR per client,
  no inherited descriptors, no capabilities. Daemon mode likewise re-executes itself.
- No signal handlers: the server and udpxrec block their signals and read a `signalfd` in
  `poll`; relays use the default action of SIGTERM (kernel cleans up), keeping one blocking read
  per wakeup.
- C original, C differential tests and shell scripts removed; recorded cases and musl golden data
  are the oracle; automation is `cargo xtask`. Runtime image `FROM scratch`.
- Remaining non-Rust code: musl, statically linked by Rust's `std` itself (unavoidable on stable).

## ADR-016: Fan-out — one relay process per channel
Status: accepted (2026-12-02), branch `claude/rust-fanout`
User decision: a channel watched by several clients is received once and distributed.
- Channel key: mode (`udp`/`rtp`), group, port, SSM source, `-m` interface.
- The server hands client connections to the channel's relay over a `SOCK_SEQPACKET`
  control socket (`SCM_RIGHTS`); the relay reports departures; the server ends the relay by
  closing the control socket when the last client left (single owner: no hand-over race).
- Per-client non-blocking output buffers; a client > 8 MiB behind or stalled 5 s is
  disconnected without delaying the others.
- Statistics per client: client id in the padding of the 24-byte `tput_stat` record.
- Modern default; `UDPXY_FANOUT=0` and legacy mode keep one relay per client (parity).
