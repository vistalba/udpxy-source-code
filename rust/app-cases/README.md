# Ground-truth cases

Recorded from the C original built like the old Alpine image (musl), before the C
sources were removed (ADR-015; the C tree is in the git history up to commit `a51ed13`).
They are now golden files: the Rust port is correct when `parity replay` passes every
case in legacy mode (`--env UDPXY_COMPAT=legacy --overrides optimized-cases`). Never edit an `.expected` file by hand; only
`parity record` writes them (see `rust/RULES.md`, rule 3).

| Dir | Kind | What is captured |
|---|---|---|
| `cli/` | `cli` | Argument errors of `udpxy` and `udpxrec`: exit code, stdout, stderr |
| `http/` | `server` | HTTP request handling: status line, headers, bodies (status/restart pages), connection close |
| `stream/` | `server` | Relay of deterministic multicast payloads on `lo`: 200 header + body length/sha256 |
| `rec/` | `rec` | `udpxrec` recordings: exit code, output file length/sha256, stderr |

## Files

- `<name>.toml` – the case: `kind`, `app` (argv[0]), `args`, `env`, `steps`, `note`.
  `{PORT}` is the HTTP port picked by the harness, `{OUT}` the udpxrec output file;
  `{CASES}` in `env` values is the absolute path of this directory.
- `<name>.expected` – the normalized transcript.

Steps: `request` (send, read until close), `open` (send, read header, keep the
connection), `send` (multicast datagrams via `127.0.0.1`), `drain` (read until idle),
`close`, `sleep`. Payload kinds are defined in `crates/udpxy-parity/src/payload.rs`.

Normalized noise: uname in the version banner (`[UNAME]`), asctime dates (`[DATE]`),
server and client PIDs (`[PID]`), the HTTP port (`[PORT]`), client peer ports
(`[PEERPORT]`), the udpxrec output path (`[OUT]`), `-S` throughput values (`[TPUT]`),
log timestamps and pid tags (`[STAMP]`).

## Commands

```sh
cd rust
cargo build --release
./target/release/parity replay --bin target/release/udpxy --overrides optimized-cases --env UDPXY_COMPAT=legacy
./target/release/parity replay --bin target/release/udpxy --cases modern-cases
# new cases are recorded from a reviewed build (never edit .expected by hand):
./target/release/parity record --bin target/release/udpxy --cases modern-cases --case new/http/xyz
```

`record` refuses to write a case whose runs differ. The binary is started with
`argv[0]` = `app`, so the same file serves `udpxy` and `udpxrec`.

## Requirements

Multicast loopback on `lo`: all relays use `-m 127.0.0.1` and the sender sets
`IP_MULTICAST_IF=127.0.0.1`. On hosts where `lo` lacks the `MULTICAST` flag:
`sudo ip link set lo multicast on`. Ports `239.10.x.y:6xxx` must be free.
Cases are run as root here; with `-T` the observable behaviour does not depend on the uid.

The expectations are recorded from a **glibc** build. On musl (Alpine) only the `getopt`
messages of six CLI cases differ; `docker/docker-parity.sh` therefore records a fresh set
from the musl C build and replays the musl Rust build against it.

Benchmark: `parity bench --bin A --bin B [--clients N] [--seconds S] [--rate PPS] [-- args]`.
