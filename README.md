# udpxy-rust

**udpxy** (UDP multicast → HTTP relay) and **udpxrec** (multicast recorder) in pure Rust —
a drop-in replacement for the C original and its Docker image `vistalba/udpxy`.

Rust port (refactored and extended) by **vistalba**, based on udpxy 1.0-25.2 by
Pavel V. Cherenkov. Licensed under the GPL, version 3 or later (see [License](#license)).

* Same command line, `UDPXY_*` variables and endpoints (`/udp/`, `/rtp/`, `/status/`,
  `/restart/`). Clean HTTP/1.1, the bugs of the original fixed.
* A channel watched by several clients is received and processed **once** (fan-out);
  a slow client never delays the others.
* No C code, no C library calls; runtime image `FROM scratch`, about 3 MB (binary, time zone data, license texts).
* Tested against 155 recorded cases and real players (Plex/Jellyfin ffmpeg patterns,
  VLC, iOS, browser).

| Image | Branch | Content |
|---|---|---|
| `ghcr.io/vistalba/udpxy-rust:latest` | `master` | this version |
| `ghcr.io/vistalba/udpxy-rust:legacy` | `legacy-rust` | frozen 1:1 port: behaves exactly like the C original, including its bugs (Alpine, root, one process per client) |

The original C sources are in the branch `legacy`.

Developer and agent documentation: [`AGENTS.md`](AGENTS.md).

## Docker

```yaml
services:
  udpxy:
    image: ghcr.io/vistalba/udpxy-rust:latest   # was: vistalba/udpxy:latest
    network_mode: host                          # multicast needs the host network
    restart: unless-stopped
    environment:
      UDPXY_OPTS: "-T -p 4022 -c 30 -m eth1"    # unchanged
```

Platforms: `linux/amd64`, `linux/arm64`, `linux/arm/v7`.

* Keep `-T` (no daemon mode in a container).
* The image has no shell. udpxy started without arguments splits `UDPXY_OPTS` at
  whitespace; quotes and `$VARS` inside it are not interpreted. Container arguments
  (`command:`) take precedence over `UDPXY_OPTS`.
* Runs as uid 10001. Ports below 1024 work through a file capability that is dropped
  right after binding. `--user 0` restores root (needed for a negative `-n` or
  root-owned log/recording paths).
* Recommended hardening (port ≥ 1024): `--read-only --cap-drop ALL --security-opt no-new-privileges`.
* Time zone: `TZ=Europe/Zurich` (zone names and POSIX rules work) or mount
  `/etc/localtime:ro`; default UTC.
* Health check built in (`GET /status/`); `docker stop` takes well under a second.
* `udpxrec` is in the image too: `docker run --rm --network host --entrypoint udpxrec …`.

Switching over: pull the new image, `docker stop udpxy && docker rename udpxy udpxy-old`,
start the new container with the same `UDPXY_OPTS` and network, check `/status/` and a
channel. Rollback: remove the new container, rename the old one back, start it.

Behaviour details are set with the environment variables below (e.g. `UDPXY_FANOUT=0`
for one process per client). For the exact original behaviour use the `:legacy` image.

## Configuration

Command line as in the original (`udpxy -h`, `udpxrec -h`). Environment variables:

| Variable | Default | Meaning |
|---|---|---|
| `UDPXY_OPTS` | — | Command-line options when udpxy is started without arguments (Docker) |
| `UDPXY_FANOUT` | `1` | `0` = one relay process per client instead of one per channel |
| `UDPXY_ALLOW_RESTART` | `1` | `0` disables `/restart/` (anyone who can reach udpxy may otherwise stop all streams) |
| `UDPXY_CONTENT_TYPE` | `application/octet-stream` | Content type of streams (e.g. `video/mp2t`) |
| `UDPXY_HTTP200_FTR_LN` / `UDPXY_HTTP200_FTR_FILE` | — | Extra header line(s) for stream responses |
| `UDPXY_RCV_TMOUT` | `5` | Seconds without multicast data before a relay ends |
| `UDPXY_DHOLD_TMOUT` | `1` | Default for `-H` |
| `UDPXY_SSEL_TMOUT` | `1` | Seconds a connection may take to send its request |
| `UDPXY_LQ_BACKLOG` | `16` | Listen backlog |
| `UDPXY_TCP_NODELAY` | `1` | `TCP_NODELAY` on client sockets |
| `UDPXY_SOCKBUF_LEN` / `UDPXREC_SOCKBUF_LEN` | 1 MiB / 64 KiB | Multicast receive buffer |
| `UDPXY_SSOCKBUF_NOSYNC` / `UDPXY_DSOCKBUF_NOSYNC` | `0` | Do not resize the multicast / client socket buffer |
| `UDPXY_ALLOW_PAUSES` / `UDPXY_PAUSE_MSEC` | `0` / `1000` | Tolerate clients that pause reading |

Flag variables accept `1/0`, `yes/no`, `on/off`, `true/false`.
Authentication is not part of udpxy: put a reverse proxy (e.g. Basic Auth) in front if needed.

## Status page

`/status/` shows the server, every channel with its clients (address, process,
throughput with `-S`, URL tail) and a restart button. It is responsive (phone and
desktop), follows the system's light/dark setting and reloads every 5 s. It uses no
JavaScript and is sent with a strict Content-Security-Policy, `X-Frame-Options: DENY`,
`X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`.

## Differences to the original

**HTTP** — every response is HTTP/1.1 with `Date`, `Connection: close` and a correct
`Server: udpxy/1.0-25.2`; status page with `Content-Length`. `HEAD` is answered
(headers only, no multicast join). Errors get proper codes and a short body:
`400` malformed, `404` unknown path, `405` other methods, `408` incomplete request,
`414` URI or query too long, `503` + `Retry-After` at the client limit, `500` only
before the stream starts. The original answered many of these with nothing.
Unchanged: URL syntax, no ranges or chunking (`Range` → full `200`), `/restart/` as GET.

**Streams** — RTP headers with CSRC + extension are stripped correctly (RFC 3550);
datagrams up to 64 KiB are relayed complete; `/rtp/` with plain TS passes it through;
invalid or empty datagrams are skipped instead of ending the stream; buffered data is
delivered at a timeout; port 65535 is valid.

**Clients** — one relay per channel with per-client buffers; a client more than 8 MiB
behind or stalled for 5 s is disconnected alone. Stop and `/restart/` end relays
immediately; partial writes are completed (no corrupted TS on slow clients).

**Command line** — out-of-range values are rejected with the given value; usage shows
the real defaults; flag words work.

**udpxrec** — clear error for `-c` without port; no lost datagrams between channel check
and start; `-e` ends immediately with exit 0; files are exactly `-M` bytes; existing
destinations are overwritten (never through a symlink); a log hint without `-m`.

**Security** — status page HTML-escaped (stored XSS in the original), control characters
in logs escaped, pidfile without symlink following, non-root with all capabilities
dropped, every relay a fresh process without inherited descriptors or capabilities.

iOS note: Apple's own player (Safari, AVPlayer) needs HLS and does not play raw MPEG-TS —
with the original neither. Apps with their own engine (VLC, Infuse, nPlayer, Plex,
Jellyfin) work.

## Performance

The C original is the **baseline**; the two Rust builds are measured against it. Three
builds, each a static musl binary from its own Docker build: **Original (C)** (udpxy
1.0-25.2, as in the old Alpine image), **Rust (legacy)** (the 1:1 port, image `:legacy`)
and **Modern** (this version, image `:latest`). Each scenario ran **10 times**, the three
builds interleaved (run 1: A, B, C; run 2: A, B, C; …), 6 s per run, 1316-byte MPEG-TS
datagrams over loopback multicast, on a shared 4-vCPU VM.

**Improvement over the C original** (median of 10 runs; negative = less is better):

| Scenario | CPU Rust (legacy) | CPU Modern | RAM Rust (legacy) | RAM Modern | Loss Original → Modern |
|---|---|---|---|---|---|
| S1 | ±0 % | **-47 %** | -31 % | **+8 %** | 27.78 % → **0.00 %** |
| S2 | +8 % | **-68 %** | -25 % | **-77 %** | 0.00 % → **0.00 %** |
| S3 | +9 % | **-60 %** | -25 % | **-78 %** | 13.09 % → **0.00 %** |
| S4 | +3 % | **-73 %** | -27 % | **-66 %** | 6.30 % → **0.00 %** |

Details per scenario — median [min – max]; Δ = change of the median against the C
original (CPU and RAM in %, loss in percentage points). Loss = data the worst client
missed; CPU = server plus all relay processes; RAM = resident memory of all processes.

**S1 — one client, 210 Mbit/s**

| Build | Loss % | Δ loss | CPU s | Δ CPU | RAM MB | Δ RAM |
|---|---|---|---|---|---|---|
| Original (C) — baseline | 27.78 [26.43–31.28] | — | 0.43 [0.41–0.44] | — | 1.3 [1.2–1.3] | — |
| Rust (legacy) | 27.35 [23.94–31.82] | -0.43 pp | 0.43 [0.42–0.47] | ±0 % | 0.9 [0.8–1.0] | -31 % |
| **Modern** | 0.00 [0.00–0.00] | -27.78 pp | 0.23 [0.21–0.26] | -47 % | 1.4 [1.4–1.5] | +8 % |

**S2 — ten clients on one channel, 52.6 Mbit/s each**

| Build | Loss % | Δ loss | CPU s | Δ CPU | RAM MB | Δ RAM |
|---|---|---|---|---|---|---|
| Original (C) — baseline | 0.00 [0.00–1.19] | — | 1.04 [0.91–1.18] | — | 6.4 [6.3–6.4] | — |
| Rust (legacy) | 0.00 [0.00–0.23] | ±0 | 1.12 [0.97–1.17] | +8 % | 4.8 [4.3–5.2] | -25 % |
| **Modern** | 0.00 [0.00–0.00] | ±0 | 0.33 [0.30–0.34] | -68 % | 1.5 [1.4–1.5] | -77 % |

**S3 — ten clients on one channel, 210 Mbit/s each**

| Build | Loss % | Δ loss | CPU s | Δ CPU | RAM MB | Δ RAM |
|---|---|---|---|---|---|---|
| Original (C) — baseline | 13.09 [9.06–21.03] | — | 2.94 [2.85–3.13] | — | 6.4 [6.2–6.4] | — |
| Rust (legacy) | 12.91 [11.22–17.86] | -0.18 pp | 3.19 [3.05–3.35] | +9 % | 4.8 [4.3–4.8] | -25 % |
| **Modern** | 0.00 [0.00–1.37] | -13.09 pp | 1.17 [1.14–1.23] | -60 % | 1.4 [1.4–1.5] | -78 % |

**S4 — ten clients on two channels (5 + 5), 210 Mbit/s each**

| Build | Loss % | Δ loss | CPU s | Δ CPU | RAM MB | Δ RAM |
|---|---|---|---|---|---|---|
| Original (C) — baseline | 6.30 [4.35–8.33] | — | 3.67 [3.44–3.97] | — | 6.4 [6.2–6.4] | — |
| Rust (legacy) | 8.57 [6.47–13.27] | +2.27 pp | 3.77 [3.51–4.11] | +3 % | 4.7 [4.3–4.9] | -27 % |
| **Modern** | 0.00 [0.00–0.00] | -6.30 pp | 1.00 [0.90–1.11] | -73 % | 2.2 [2.1–2.2] | -66 % |

What makes the difference:

* **Original and Rust (legacy) behave alike** — the port is faithful, including the
  limits: one `read` and one `write` per datagram and a 64 KiB receive buffer, so bursts
  overflow the socket and data is lost at high rates.
* **Modern** drains all queued datagrams after each wake-up and writes them with one
  `writev`, uses a 1 MiB receive buffer, and receives each channel only once for all its
  clients (fan-out): no loss in the median (worst single run: 1.37 % in S3), 60–73 %
  less CPU, and memory that hardly grows with the
  number of clients.

Absolute numbers depend on the machine; the relations are what matter. Reproduce with
`parity bench --bin Original=… --bin Modern=… --runs 10 --markdown` (see `AGENTS.md`).

## Building from source

```sh
cd rust
cargo build --release                 # target/release/udpxy (Rust ≥ 1.87)
ln -s udpxy target/release/udpxrec
target/release/udpxy -T -p 4022 -m eth1

docker build -f rust/Dockerfile -t udpxy-rust .
docker buildx build -f rust/Dockerfile --platform linux/amd64,linux/arm64,linux/arm/v7 -t udpxy-rust .
```

Static ARM builds: `rustup target add armv7-unknown-linux-musleabihf`, then
`CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=rust-lld cargo build --release
--target armv7-unknown-linux-musleabihf -p udpxy-app`.

The workflow `docker-rust` pushes `ghcr.io/<owner>/udpxy-rust:latest` (and the commit
SHA) when started manually with *push = true*.

## License

* udpxy-rust — Copyright (C) 2026 vistalba (Rust port).
* udpxy — Copyright (C) 2008-2018 Pavel V. Cherenkov (original C version).

GNU General Public License, version 3 or (at your option) any later version
([`LICENSE`](LICENSE), [`NOTICE`](NOTICE)). The Rust port is a derived work of udpxy and
therefore under the same license. The original C sources are in the git history up to
commit `a51ed13`.

The image contains the license texts in `/usr/share/licenses/udpxy-rust/`: `LICENSE`,
`NOTICE` and `THIRD-PARTY-LICENSES.txt` (Rust crates rustix, linux-raw-sys, bitflags,
syscalls, tz-rs; the Rust standard library; musl libc — all MIT, Apache-2.0 or
BSD-2-Clause, compatible with the GPL). The label `org.opencontainers.image.revision`
names the exact source commit of each image.
