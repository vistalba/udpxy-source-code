# udpxy-rust

**udpxy** (UDP-multicast-to-HTTP relay) and **udpxrec** (multicast recorder) in
pure Rust — a drop-in replacement for the C original (`vistalba/udpxy` image).

* Same command line, same environment variables (`UDPXY_*`), same endpoints
  (`/udp/`, `/rtp/`, `/status/`, `/restart/`). Default is clean HTTP/1.1 with the
  likely issues of the original fixed ([`MODERN.md`](MODERN.md));
  `UDPXY_COMPAT=legacy` reproduces the original byte for byte.
* No C, C++ or shell code; the shipped binary uses pure-Rust crates only
  ([`PURE.md`](PURE.md)). Runtime image `FROM scratch`, 1 MB.
* A channel watched by several clients is received and processed once
  ([`FANOUT.md`](FANOUT.md)); a slow client never delays the others.
* Proven by 106 cases recorded from the C original (musl/Alpine build), 152 modern
  cases, musl golden-data tests and a real-client matrix (Plex/Jellyfin ffmpeg
  patterns, VLC, iOS AppleCoreMedia, browser). See [Verification](#verification).

## Docker: replacing the C container

Binary at `/usr/local/bin/udpxy`, options from `UDPXY_OPTS` as before, platforms
`linux/amd64`, `linux/arm64`, `linux/arm/v7`. Only the image name changes:

```yaml
services:
  udpxy:
    image: ghcr.io/vistalba/udpxy-rust:fanout    # was: vistalba/udpxy:latest
    network_mode: host                          # multicast needs the host network
    restart: unless-stopped
    environment:
      UDPXY_OPTS: "-T -p 4022 -c 30 -m eth1"    # unchanged
```

Keep `-T`. The image has no shell: udpxy started without arguments splits
`UDPXY_OPTS` at whitespace (shell quoting or `$VARS` inside it are not
interpreted). Arguments given to the container (`docker run … image -T -p 4022`)
take precedence over `UDPXY_OPTS`. `udpxrec` is in the image as well
(`docker run --rm --network host --entrypoint udpxrec …`).

Runs as uid 10001 with the permitted file capability `cap_net_bind_service`
(ports < 1024 work non-root); `--user 0` restores root (needed for a negative
`-n` or root-owned log/recording paths). Recommended hardening:
`--read-only --cap-drop ALL --security-opt no-new-privileges` (port ≥ 1024).
Time zone: `TZ` (e.g. `TZ=CET-1CEST,M3.5.0,M10.5.0/3`) or mount
`/etc/localtime:ro`; default UTC like the Alpine image.

Switching over: `docker pull` the new image, `docker stop udpxy && docker rename
udpxy udpxy-c-backup`, start the new container with the same `UDPXY_OPTS` and
network, check `/status/` and a channel. Rollback: remove the new container,
rename the backup back and start it.

Build:

```sh
docker build -t udpxy-rust rust/
docker buildx build --platform linux/amd64,linux/arm64,linux/arm/v7 -t udpxy-rust rust/
```

The builder cross-compiles static musl binaries with `rust-lld` on the build host
(no emulation, no C toolchain). The workflow `docker-rust` builds all platforms on
every push and pushes `ghcr.io/<owner>/udpxy-rust:{<tag>,<sha>}` when started
manually with *push = true*.

## Building and running without Docker

```sh
cd rust
cargo build --release                 # target/release/udpxy
ln -s udpxy target/release/udpxrec    # the recorder is the same binary
target/release/udpxy -T -p 4022 -m eth1
```

Static ARM builds: `rustup target add armv7-unknown-linux-musleabihf`, then
`CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=rust-lld cargo build --release
--target armv7-unknown-linux-musleabihf -p udpxy-app` (same for
`aarch64-unknown-linux-musl`).

## Layout

| Path | Content |
|---|---|
| `crates/udpxy-core` | Platform-independent logic: request parsing, HTTP, RTP, stream detection, options, status page, logging, musl-compatible number/address parsing, time |
| `crates/udpxy-net` | Sockets: listener, multicast/SSM membership, interface lookup, `recvmmsg` |
| `crates/udpxy-app` | The `udpxy` binary: server loop, relay process, udpxrec, healthcheck, process control |
| `crates/udpxy-parity` | Test harness (not shipped): record/replay of black-box cases, benchmark |
| `crates/xtask` | Automation (not shipped): `cargo xtask setcap / docker-check / clients` |
| `app-cases/`, `optimized-cases/`, `hardening-cases/`, `modern-cases/` | Recorded cases ([README](app-cases/README.md)) |
| `FANOUT.md`, `PURE.md`, `MODERN.md`, `OPTIMIZATION.md`, `SECURITY.md` | What each stage changed and why |
| `MIGRATION_PLAN.md`, `DECISIONS.md`, `MAP.md`, `RULES.md`, `GLOSSARY.md`, `HANDOFF.md` | Migration documentation |
| `LIKELY_ISSUES.md`, `known-diffs.md` | Quirks of the original and their status |

## Verification

```sh
cd rust
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                     # unit, property and musl golden-data tests

cargo build --release
./target/release/parity replay --bin target/release/udpxy --overrides optimized-cases --env UDPXY_COMPAT=legacy  # 106/106
./target/release/parity replay --bin target/release/udpxy --cases modern-cases                                  # 152/152
cargo xtask clients                        # real players against the local build
cargo xtask docker-check                   # image: all cases + smoke tests
ARCHES="arm64 arm/v7" cargo xtask docker-check   # + ARM under QEMU (binfmt needed)
./target/release/parity bench --bin target/release/udpxy --clients 10 --rate 20000
```

Multicast on `lo` is required for the relay cases (`sudo ip link set lo multicast on`
where `lo` lacks the flag). Behind a proxy pass build flags with
`DOCKER_BUILD_FLAGS="--network host --build-arg HTTPS_PROXY=…"`.

Performance: per wakeup one blocking `read`, one `recvmmsg` for the datagrams already
queued and one `writev` — no allocation per packet. 10 clients × 210 Mbit/s: no loss
(the C original loses ~13 %). Details: [`OPTIMIZATION.md`](OPTIMIZATION.md).

## Environment variables

| Variable | Default | Meaning |
|---|---|---|
| `UDPXY_OPTS` | — | The command-line options when udpxy is started without arguments (Docker) |
| `UDPXY_COMPAT` | modern | `legacy` = exact behaviour of the C original |
| `UDPXY_ALLOW_RESTART` | `1` | `0` disables `/restart/` |
| `UDPXY_FANOUT` | `1` | `0` = one relay process per client instead of one per channel ([`FANOUT.md`](FANOUT.md)) |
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

Flag variables accept `1/0`, `yes/no`, `on/off`, `true/false` (legacy mode: numbers only, like the Alpine original).

## Security notes

See [`SECURITY.md`](SECURITY.md) for the hardening (stored-XSS fix on `/status/`, log
sanitizing, opt-in `UDPXY_ALLOW_RESTART=0`, pinned images, `cargo audit`) and the recommended
least-privilege run options (`--read-only --tmpfs /run --cap-drop ALL`).


* No `unwrap`/`expect`/`panic!` (enforced by workspace lints); all request parsing is
  bounds-checked and fuzzed with property tests.
* No C library calls; `unsafe` is confined to raw system calls and descriptor
  ownership, each block documented (see `RULES.md`, rule 5).
* Memory-safety bugs of the C original (uninitialised buffers, over-reads) cannot occur;
  where they influenced behaviour, the safe interpretation is documented in
  `LIKELY_ISSUES.md` (section A).

## License

GPL-3.0-or-later, like the original (see `../LICENSE`).
