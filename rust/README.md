# udpxy-rust

A Rust port of **udpxy** (UDP-multicast-to-HTTP relay) and **udpxrec** (multicast
recorder), built as a drop-in replacement for the C original in `../chipmunk/`.

* Same command line, same environment variables (`UDPXY_*`), same HTTP endpoints
  (`/udp/`, `/rtp/`, `/status/`, `/restart/`), same responses byte for byte, same
  exit codes, same process model (one forked relay per client).
* Proven by 106 recorded black-box cases replayed against the C build (glibc and
  musl/Alpine), differential tests against the original C functions, and a container
  smoke test. See [Verification](#verification).
* Known bugs and quirks of the original are **kept** on purpose and listed in
  [`LIKELY_ISSUES.md`](LIKELY_ISSUES.md) for a later, deliberate cleanup.

## Docker: replacing the C container

The image `udpxy-rust` is built from [`Dockerfile`](Dockerfile) and mirrors the
current `vistalba/udpxy` image: binary at `/usr/local/bin/udpxy`, the same entrypoint
`sh -c "/usr/local/bin/udpxy ${UDPXY_OPTS}"`, Alpine base, platforms
`linux/amd64`, `linux/arm64`, `linux/arm/v7`. Replacing the container means changing
only the image name:

```yaml
services:
  udpxy:
    image: ghcr.io/vistalba/udpxy-rust:latest   # was: vistalba/udpxy:latest
    network_mode: host                          # multicast needs the host network
    restart: unless-stopped
    environment:
      UDPXY_OPTS: "-T -p 4022 -c 30 -m eth1"    # unchanged
```

```sh
docker run -d --name udpxy --network host -e UDPXY_OPTS="-T -p 4022 -c 30" udpxy-rust
```

Keep `-T` in `UDPXY_OPTS`: without it udpxy daemonizes when running as root and the
container's main process exits (same as the C image). `udpxrec` is available in the
image as well (`docker run --rm --network host --entrypoint udpxrec udpxy-rust …`).

The builder stage runs on the build host and cross-compiles a static musl binary for
the target platform (linked with `rust-lld`), so multi-arch builds need no emulation.

Build locally:

```sh
docker build -t udpxy-rust rust/
docker buildx build --platform linux/amd64,linux/arm64,linux/arm/v7 -t udpxy-rust rust/
```

The GitHub workflow `docker-rust` builds all three platforms on every push and pushes
`ghcr.io/<owner>/udpxy-rust:{latest,<sha>}` only when started manually with
*push = true*.

## Building and running without Docker

```sh
cd rust
cargo build --release                 # target/release/udpxy
ln -s udpxy target/release/udpxrec    # the recorder is the same binary
target/release/udpxy -T -p 4022 -m eth1
```

Cross builds (static musl for routers, ARM boards):

```sh
cross build --release --target armv7-unknown-linux-musleabihf -p udpxy-app
cross build --release --target aarch64-unknown-linux-gnu -p udpxy-app
```

## Layout

| Path | Content |
|---|---|
| `crates/udpxy-core` | Platform-independent logic: request parsing, RTP, stream detection and batching, options, status page, logging |
| `crates/udpxy-net` | Sockets: listener, multicast/SSM membership, interface lookup |
| `crates/udpxy-app` | The `udpxy` binary: server loop, relay process, udpxrec, POSIX wrappers |
| `crates/udpxy-parity` | Test harness (not shipped): record/replay of black-box cases, benchmark |
| `app-cases/` | 106 recorded ground-truth cases ([README](app-cases/README.md)) |
| `docker/` | C oracle image and the Docker parity script |
| `MIGRATION_PLAN.md`, `DECISIONS.md`, `MAP.md`, `RULES.md`, `GLOSSARY.md`, `HANDOFF.md` | Migration documentation |
| `LIKELY_ISSUES.md` | Bugs and quirks of the original, kept for compatibility |
| `research/c-behaviour.md` | Behaviour of the original as observed in the recordings |

## Verification

```sh
cd rust
cargo fmt --all --check
cargo clippy --workspace --all-targets --features udpxy-core/c-oracle -- -D warnings
cargo test --workspace --features udpxy-core/c-oracle     # unit, robustness, C differential tests

make -C ../chipmunk                                        # the C oracle
cargo build --release
./target/release/parity replay --bin ../chipmunk/udpxy    # recordings are stable: 106/106
./target/release/parity replay --bin target/release/udpxy # Rust port:            106/106

docker/docker-parity.sh                                    # Alpine/musl images + container smoke test
ARCHES="arm64 arm/v7" docker/docker-parity.sh              # + ARM builds under QEMU (binfmt needed)
./target/release/parity bench --bin ../chipmunk/udpxy --bin target/release/udpxy
```

Multicast on `lo` is required for the relay cases (`sudo ip link set lo multicast on`
where `lo` lacks the flag).

Results (2026-12-01, x86_64, 10 clients × 52.6 Mbit/s for 10 s):

| Build | Delivered | Loss | CPU (server + relays) | RSS (all processes) |
|---|---|---|---|---|
| C, glibc | 65.8 MB per client | 0 | 1.36–1.75 s | 14.6 MB |
| Rust, glibc | 65.8 MB per client | 0 | 1.70–2.21 s | 12.3–13.1 MB |
| C, musl (current image) | 65.8 MB per client | 0 | 2.40 s | 6.5 MB |
| Rust, musl (udpxy-rust image) | 65.8 MB per client | 0 | 2.45 s | 4.9 MB |

GitHub Actions runner (10 clients × 52.6 Mbit/s, 5 s): C 1.42 s CPU, Rust 1.43 s CPU, no loss,
RSS 14.1 MB vs 12.8 MB.

The relay hot path performs exactly one `read` and one `write` (or `writev` for RTP)
per datagram batch, like the C code, with no allocation per packet. Image size:
13.8 MB (C image: 13.1 MB).

## Branch `claude/rust-optimized` / image `:optimized`

Non-root image (uid 10001) with healthcheck, immediate `docker stop`, no data loss under bursts
thanks to batching — identical bytes for every client. Details and measurements:
[`OPTIMIZATION.md`](OPTIMIZATION.md). Use `--user 0` if you need a negative `-n` or write logs /
recordings into root-owned directories.

## Branch `claude/rust-modern` / image `:modern`

Clean HTTP/1.1 and the likely issues of the original fixed — default since this branch; set
`UDPXY_COMPAT=legacy` to get the exact original behaviour back. Tested with Plex, Jellyfin, VLC
(desktop and iOS) and iOS header profiles. Details: [`MODERN.md`](MODERN.md).

## Environment variables

| Variable | Default | Meaning |
|---|---|---|
| `UDPXY_OPTS` | — | Docker image only: the command-line options |
| `UDPXY_COMPAT` | modern | `legacy` = exact behaviour of the C original |
| `UDPXY_ALLOW_RESTART` | `1` | `0` disables `/restart/` |
| `UDPXY_CONTENT_TYPE` | `application/octet-stream` | Content type of stream responses (e.g. `video/mp2t`) |
| `UDPXY_HTTP200_FTR_LN` / `UDPXY_HTTP200_FTR_FILE` | — | Extra header line(s) for stream responses |
| `UDPXY_RCV_TMOUT` | `5` | Seconds without multicast data before a relay ends |
| `UDPXY_DHOLD_TMOUT` | `1` | Default for `-H` |
| `UDPXY_SSEL_TMOUT` | `1` | Seconds a connection may take to send its request |
| `UDPXY_LQ_BACKLOG` | `16` | Listen backlog |
| `UDPXY_RCV_LWMARK` | `0` | `SO_RCVLOWAT` for client sockets (the original README calls it `UDPXY_SRV_RLWMARK`) |
| `UDPXY_TCP_NODELAY` | `1` | `TCP_NODELAY` on client sockets |
| `UDPXY_SOCKBUF_LEN` / `UDPXREC_SOCKBUF_LEN` | 1 MiB / 64 KiB | Multicast receive buffer (udpxy / udpxrec) |
| `UDPXY_SSOCKBUF_NOSYNC` / `UDPXY_DSOCKBUF_NOSYNC` | `0` | Do not resize the multicast / client socket buffer |
| `UDPXY_ALLOW_PAUSES` / `UDPXY_PAUSE_MSEC` | `0` / `1000` | Tolerate clients that pause reading |
| `UDPXY_SREAD_TMOUT` / `UDPXY_SWRITE_TMOUT` | `1` | Parsed for compatibility, unused (as in the original) |

Flag variables accept `1/0`, `yes/no`, `on/off`, `true/false` (legacy mode on musl: numbers only).

## Security notes

See [`SECURITY.md`](SECURITY.md) for the hardening (stored-XSS fix on `/status/`, log
sanitizing, opt-in `UDPXY_ALLOW_RESTART=0`, pinned images, `cargo audit`) and the recommended
least-privilege run options (`--read-only --tmpfs /run --cap-drop ALL`).


* No `unwrap`/`expect`/`panic!` (enforced by workspace lints); all request parsing is
  bounds-checked and fuzzed with property tests.
* `unsafe` is confined to thin, documented FFI wrappers (see `RULES.md`, rule 5).
* Memory-safety bugs of the C original (uninitialised buffers, over-reads) cannot occur;
  where they influenced behaviour, the safe interpretation is documented in
  `LIKELY_ISSUES.md` (section A).

## License

GPL-3.0-or-later, like the original (see `../chipmunk/gpl.txt`).
