# Pure Rust (branch `claude/rust-pure`, image `:pure`)

Goal: everything is Rust — no C, C++ or shell code in the repository, no C
library called from our code, no C toolchain in the build, and a runtime image
that contains nothing but the Rust binary. Behaviour for HTTP clients is
unchanged (same cases, same client matrix as `:modern`).

## What changed

| Before (`:modern`) | Now (`:pure`) |
|---|---|
| `libc` crate: `fork`, `sigaction`, `pselect`, `recvmmsg`, `ioctl`, `getopt`, `strtol`, `strtod`, `inet_aton`, `strerror`, `localtime`, `syslog`, … | System calls through **rustix** (linux_raw backend, no libc) and **syscalls** (inline asm) for the three calls rustix does not wrap (`recvmmsg`, `rt_sigprocmask`/`signalfd4`, `ioctl(SIOCGIFADDR)`, `setsockopt(SO_RCVLOWAT)`) |
| `socket2` crate | rustix sockets |
| libc `getopt` | musl `getopt` semantics in Rust (`udpxy-app/src/getopt.rs`) |
| libc `strtol`/`strtod`/`inet_aton`/`inet_pton`/`strerror` | Rust implementations with **musl semantics** (the C library of the original Alpine image), verified against 12 510 golden results recorded from musl (`udpxy-core/tests/libc_golden.rs`) |
| libc `localtime`/`mktime` | **tz-rs** (TZ variable incl. POSIX strings, `/etc/localtime`) |
| libc `syslog` | RFC 3164 datagram to `/dev/log` (std `UnixDatagram`) |
| Signal handlers (`extern "C"` functions) | No handler at all: signals are blocked and read from a **signalfd** in the `poll` loop (server, udpxrec) |
| `fork()` per client | **re-exec** of the binary as `udpxy-relay` (ADR-015) |
| `fork()` ×2 for daemon mode | re-exec with a marker; `setsid`, `chdir("/")`, `umask(0)` in the daemon |
| C original in `chipmunk/`, C differential tests (`c-oracle`, `cc` build script) | removed; the recorded cases (from the musl C build) and the musl golden data are the oracle |
| Shell scripts (`docker-parity.sh`, `client-matrix.sh`, `cutover.sh`) | `cargo xtask docker-check`, `cargo xtask clients`; cutover steps in the README |
| `setcap` (libcap, C) in the Docker build | `cargo xtask setcap` writes the `security.capability` xattr |
| Alpine runtime (busybox, musl, apk: 13.8 MB) | **FROM scratch: 1.05 MB**, only `/usr/local/bin/udpxy` (+ the `udpxrec` and `udpxy-healthcheck` names) |
| `ENTRYPOINT sh -c "exec udpxy ${UDPXY_OPTS}"` | `ENTRYPOINT ["/usr/local/bin/udpxy"]`; without arguments udpxy reads `UDPXY_OPTS` itself |

Dependencies of the shipped binary (`cargo tree -e normal,build -p udpxy-app`):
`rustix`, `linux-raw-sys`, `bitflags`, `syscalls`, `tz-rs` — all pure Rust, no
build script compiles C. CI fails if `libc`, `socket2`, `cc` or `nix` appear.

## What remains, honestly

* **Rust's standard library links musl statically.** On Linux, `std` itself is
  built on the C library (memory allocator, thread start-up, `Command`); there is
  no stable `std` without it. The program calls no libc function itself, but the
  musl code inside `std` is part of the binary. Removing it would need `no_std`
  plus experimental runtimes (nightly, `origin`/`mustang`), which contradicts
  "stable". This is the only non-Rust code left, and it is not ours.
* Test-only dependencies (`proptest` → `getrandom` → `libc`) are never shipped.
* The builder image (`rust:alpine`) contains a C toolchain because the official
  Rust images do; it is not used (linking is done by `rust-lld`).

## Relay processes (ADR-015)

Per client the server starts `/proc/self/exe` with `argv[0] = udpxy-relay`:

* fd 0 = the client connection, fd 1 = the statistics pipe (`-S`), fd 2 = the log
  (inherited stderr, or the `-l` file);
* the parameters as `key=value` arguments (strictly parsed, unknown keys rejected);
* environment inherited (`UDPXY_*`, `TZ`).

Effects:

* every client gets a fresh, re-randomised address space (ASLR per client);
* nothing else is inherited: all other descriptors are close-on-exec
  (LIKELY_ISSUES B17 solved by construction);
* no capabilities: the server sets `NO_NEW_PRIVS` and drops all capabilities
  before any relay is started; a negative `-n` is applied between fork and exec
  (`pre_exec`), while the server still holds `CAP_SYS_NICE`, like the original;
* the relay installs no signal handling: `SIGTERM` (`/restart/`, shutdown)
  ends it immediately with the default action; the kernel closes the sockets and
  drops the multicast membership. The hot path stays one blocking `read`, one
  `recvmmsg` (batch of queued datagrams) and one `writev` per wakeup — the same
  system calls as `:optimized` (measured with `strace -c`).

Cost: one `execve` of a 0.7 MB static binary per new client (≈ 1 ms).

## Verification (2026-12-01)

| Check | Result |
|---|---|
| fmt, clippy `-D warnings`, unit/property/golden tests | green |
| Legacy parity (cases recorded from the musl C build) | 106/106 |
| optimized / hardening cases (legacy mode) | 7/7, 3/3 |
| modern cases | 152/152 (6 CLI cases re-recorded: musl `getopt` texts, as in the Alpine original) |
| `cargo xtask docker-check` (binary from the image) | 106/106, 7/7, 3/3, 152/152; smoke: status, healthcheck, uid 10001, byte-exact stream, port 81 non-root, `docker stop` 53 ms |
| `cargo xtask clients` (local and image) | 13/13: ffprobe TS/RTP, Jellyfin and Plex ffmpeg patterns, iOS AppleCoreMedia, VLC TS/RTP, Chrome, HEAD/404/405 |
| Daemon mode as root, `-n -2`, `/restart/`, `-S` statistics, `-l` log | checked manually |
| Benchmark 10 clients × 210 Mbit/s | 0 % loss (C original: loss); CPU within the noise of `:optimized` on the shared test VM; identical syscall pattern |
