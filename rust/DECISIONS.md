# Architecture Decision Records

ADRs are numbered and never renumbered. A superseded decision gets a new ADR.

## ADR-001: Big-bang rewrite, C original as oracle
Status: accepted (2026-12-01)
The Rust app is written next to `chipmunk/` instead of a strangler/front-door setup.
Parity is proven by black-box replay of cases recorded from the C binary (`rust/app-cases/`)
and differential tests of pure functions against the C sources. `chipmunk/` stays unchanged.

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
