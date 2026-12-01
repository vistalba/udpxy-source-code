# Ground-truth cases

Recorded from the C original (`chipmunk/udpxy`). The Rust port is correct when
`parity replay` passes every case. Never edit an `.expected` file by hand; only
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
make -C ../chipmunk                       # build the oracle
cargo run -p udpxy-parity -- record --bin ../chipmunk/udpxy            # all cases, 2 runs each
cargo run -p udpxy-parity -- record --bin ../chipmunk/udpxy --case http/status
cargo run -p udpxy-parity -- replay --bin ../chipmunk/udpxy            # must be 100 %
cargo run -p udpxy-parity -- replay --bin target/release/udpxy         # the Rust port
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
