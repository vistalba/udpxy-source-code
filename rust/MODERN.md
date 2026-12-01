# udpxy-rust `:modern` (branch `claude/rust-modern`)

Default behaviour since this branch: clean HTTP/1.1 and the likely issues of the original fixed.
`UDPXY_COMPAT=legacy` restores the exact behaviour of the C original (all 106 parity cases pass
in that mode). Tested with the engines behind the user's players: **Plex, Jellyfin** (ffmpeg),
**VLC** and **VLC for iOS** (libVLC), **iOS AppleCoreMedia** request headers, **Infuse/Plex HEAD
probes**, browsers.

## HTTP

| | Original / legacy | Modern (default) |
|---|---|---|
| Stream response | `HTTP/1.1 200 OK`, `Server: udpxy 1.0-25.2 (prod) standard [Linux 6.x x86_64]`, `Content-Type:application/octet-stream` (no space) | `HTTP/1.1 200 OK`, `Server: udpxy/1.0-25.2`, `Date`, `Content-Type: application/octet-stream`, `Cache-Control: no-cache`, `Connection: close` |
| Status / restart page | `HTTP/1.0 200 OK` with LF line ends, `Content-type: text/html` | `HTTP/1.1 200 OK`, CRLF, `Content-Type: text/html; charset=utf-8`, `Content-Length`, `Cache-Control: no-store`, `Connection: close` |
| `HEAD` | no answer | headers only (streams: no multicast join, no relay process) |
| `POST`, `OPTIONS`, … | no answer | `405 Method Not Allowed` + `Allow: GET, HEAD` |
| Malformed request, `GET /` not at the start | no answer | `400 Bad Request` |
| Request line / path too long | no answer | `414 URI Too Long` |
| Unknown command | `400 Unrecognized request` | `404 Not Found` |
| Invalid address / port / empty SSM source | `400 Invalid address` | `400 Bad Request` with a short reason |
| Client limit | `503 Client limit reached` | `503 Service Unavailable` + `Retry-After: 5` |
| Relay cannot start | `500 Service error` (even after `200`) | `500 Internal Server Error`, only before the `200` head |
| Incomplete request at timeout | closed | `408 Request Timeout` (if anything was received) |
| Absolute-form target (`GET http://host/udp/…`) | no answer | accepted |
| Request without version (`GET /status/`) | no answer | accepted |
| Error bodies | none | short `text/plain` body with `Content-Length` |

Unchanged on purpose: URL syntax (`/udp/`, `/rtp/`, `src@group`, separators `:%~+-^`, `?tail`),
streams are never chunked or ranged (`Range` → full `200`), every response closes the
connection, `/restart/` stays a `GET` (`UDPXY_ALLOW_RESTART=0` disables it), the status page HTML.

## Streams

| ID | Original / legacy | Modern |
|---|---|---|
| A8 | RTP extension length read at a fixed offset (wrong with CSRCs); header bytes signed on x86 | RFC 3550: extension after the CSRC list, unsigned — such streams are no longer corrupted |
| B15 | Datagrams cut to 1500 B (RTP / probing) or to `-B` | Complete datagrams up to 64 KiB |
| B13 | `/rtp/` with plain TS: `200`, then closed | Plain TS is detected and passed through |
| — | One invalid or empty datagram ends the relay | Skipped; the stream continues |
| B14 | Buffered data dropped at a receive timeout | Delivered, then the relay ends |
| B10 | Port 65535 rejected, long group addresses silently truncated | 65535 valid, long addresses rejected (`400`) |
| A3 | `/udp/@group:port/` undefined | `400` |

## Command line and environment

| ID | Original / legacy | Modern |
|---|---|---|
| B1 | `-M`/`-i 70000` wraps to 4464 and is accepted | rejected with the given value |
| B2 | `-p abc` → `Invalid port number: [0]`; ports > 65535 wrap | message shows the input; 1–65535 only |
| B5, B6 | usage shows wrong / current defaults | real defaults |
| C6 | on Alpine (musl) `UDPXY_…=yes/on/true/no/off/false` ignored | words work on every libc; empty value = default |

## udpxrec

| ID | Original / legacy | Modern |
|---|---|---|
| B3 | `-c` without port: exit 1, no message | `Invalid multicast channel: [...]` |
| B4 | "defaults to now" printed for an invalid `-e` | only for a valid `-e` |
| B18 | channel check consumed a datagram and resubscribed (lost data) | peek only, the subscription is reused |
| B19 | end by `-e`: exit 3 after up to 5 s | exit 0, immediately |
| B20 | stops before reaching `-M` | file is exactly `-M` bytes |
| B22 | exit log without program name | `udpxrec is exiting …` |
| B24 | 15-character group addresses rejected | accepted |
| B26 | existing destination never overwritten (O_EXCL by accident) | overwritten (`O_TRUNC`), symlinks refused (`O_NOFOLLOW`) |

## Tests
* `modern-cases/` (152 cases): 115 earlier cases in modern mode (`http/mrefresh-wrap` became a CLI error case) plus 37 new ones (HTTP methods,
  status codes, absolute form, HTTP/0.9 line, Range/Icy headers, client header profiles of VLC,
  Jellyfin, Plex, iOS AppleCoreMedia, Infuse HEAD+GET, A8/B13/B15 streams, CLI and udpxrec fixes).
* Legacy: 106/106 + optimized 7/7 + hardening 3/3 with `--env UDPXY_COMPAT=legacy`; C differential
  tests run in legacy mode.
* `cargo xtask clients` (was `docker/client-matrix.sh`): real H.264/AAC stream (ffmpeg) played via udpxy by ffprobe, ffmpeg
  (Jellyfin and Plex patterns), VLC (TS and RTP), curl with iOS AppleCoreMedia headers, HEAD
  probe, Chrome — all pass against the local build and the Docker image.

Note for iOS: Apple's native player (AVPlayer, Safari) does not play raw MPEG-TS over HTTP without
HLS — neither with the original udpxy. iOS apps that use their own engine (VLC for iOS, Infuse,
nPlayer, Plex/Jellyfin apps via the server) work; they are covered by the libVLC/ffmpeg tests above.
