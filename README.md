# udpxy-rust

**udpxy** (UDP multicast → HTTP relay) and **udpxrec** (multicast recorder) in pure Rust —
a drop-in replacement for the C original and its Docker image `vistalba/udpxy`.

Rust port (refactored and extended) by **vistalba**, based on udpxy 1.0-25.2 by
Pavel V. Cherenkov. Licensed under the GPL, version 3 or later (see [License](#license)).

* Same command line, `UDPXY_*` variables and endpoints (`/udp/`, `/rtp/`, `/status/`,
  `/restart/`). Default is clean HTTP/1.1 with the bugs of the original fixed;
  `UDPXY_COMPAT=legacy` reproduces the original byte for byte.
* A channel watched by several clients is received and processed **once** (fan-out);
  a slow client never delays the others.
* No C code, no C library calls; runtime image `FROM scratch`, about 3 MB (binary, time zone data, license texts).
* Tested against 115 cases recorded from the C original (legacy mode), 155 cases of
  the default behaviour and real players (Plex/Jellyfin ffmpeg patterns, VLC, iOS,
  browser).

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

Only the `latest` tag is supported. The behaviour is chosen with the environment
variables below (e.g. `UDPXY_COMPAT=legacy` for the exact original, `UDPXY_FANOUT=0`
for one process per client).

## Configuration

Command line as in the original (`udpxy -h`, `udpxrec -h`). Environment variables:

| Variable | Default | Meaning |
|---|---|---|
| `UDPXY_OPTS` | — | Command-line options when udpxy is started without arguments (Docker) |
| `UDPXY_COMPAT` | modern | `legacy` = exact behaviour of the C original |
| `UDPXY_FANOUT` | `1` | `0` = one relay process per client instead of one per channel |
| `UDPXY_ALLOW_RESTART` | `1` | `0` disables `/restart/` (anyone who can reach udpxy may otherwise stop all streams) |
| `UDPXY_CONTENT_TYPE` | `application/octet-stream` | Content type of streams (e.g. `video/mp2t`) |
| `UDPXY_HTTP200_FTR_LN` / `UDPXY_HTTP200_FTR_FILE` | — | Extra header line(s) for stream responses |
| `UDPXY_RCV_TMOUT` | `5` | Seconds without multicast data before a relay ends |
| `UDPXY_DHOLD_TMOUT` | `1` | Default for `-H` |
| `UDPXY_SSEL_TMOUT` | `1` | Seconds a connection may take to send its request |
| `UDPXY_LQ_BACKLOG` | `16` | Listen backlog |
| `UDPXY_RCV_LWMARK` | `0` | `SO_RCVLOWAT` of client sockets |
| `UDPXY_TCP_NODELAY` | `1` | `TCP_NODELAY` on client sockets |
| `UDPXY_SOCKBUF_LEN` / `UDPXREC_SOCKBUF_LEN` | 1 MiB / 64 KiB | Multicast receive buffer |
| `UDPXY_SSOCKBUF_NOSYNC` / `UDPXY_DSOCKBUF_NOSYNC` | `0` | Do not resize the multicast / client socket buffer |
| `UDPXY_ALLOW_PAUSES` / `UDPXY_PAUSE_MSEC` | `0` / `1000` | Tolerate clients that pause reading |

Flag variables accept `1/0`, `yes/no`, `on/off`, `true/false` (legacy mode: numbers only).
Authentication is not part of udpxy: put a reverse proxy (e.g. Basic Auth) in front if needed.

## Status page

`/status/` shows the server, every channel with its clients (address, process,
throughput with `-S`, URL tail) and a restart button. It is responsive (phone and
desktop), follows the system's light/dark setting and reloads every 5 s. It uses no
JavaScript and is sent with a strict Content-Security-Policy, `X-Frame-Options: DENY`,
`X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`.
`UDPXY_COMPAT=legacy` serves the original page.

## Differences to the original (modern mode)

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

20 000 datagrams/s × 1316 bytes (210 Mbit/s per client), musl builds:

| Clients on one channel | C original | `UDPXY_FANOUT=0` | default (fan-out) |
|---|---|---|---|
| 10 — loss | 12.7 % | 0 | 0 |
| 10 — CPU / RAM | — | 3.1 s / 7.6 MB | 1.2 s / 1.4 MB |
| 1 — CPU | — | 0.23 s | 0.25 s |

Per wakeup one `read`, one `recvmmsg` for the datagrams already queued and one `writev`
per client; no allocation per packet.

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
