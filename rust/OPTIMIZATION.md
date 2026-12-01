# udpxy-rust `:optimized` (branch `claude/rust-optimized`)

Goal: stability, performance and least privilege — **without any difference for HTTP clients**.
Every request that works with the original works the same way; the byte stream of every relay is
identical (verified against the C original). Authentication stays outside udpxy (reverse proxy
with Basic Auth).

## What changed

### Stability
| Change | Before (C / `:security`) | Now |
|---|---|---|
| Stop and restart | A relay ended only at its 5 s receive timeout after SIGQUIT/SIGTERM; `/restart/` left the clients in the table; `docker stop` hit the 10 s kill timeout (shell was PID 1). | Relays end immediately; `/restart/` and shutdown reap every relay (2 s grace, then SIGKILL); `exec` in the entrypoint makes udpxy PID 1 — `docker stop` takes ~60 ms. |
| Slow clients | A partial `writev` dropped the rest of the batch (corrupt TS). | Partial writes are continued until complete (blocking mode). |
| Clock jumps | Hold time `-H`, pause detection, multicast refresh and accept timeouts used wall-clock seconds. | Monotonic clock (ms). |
| Pause detection (`UDPXY_ALLOW_PAUSES`) | Never reset; a second short pause later could drop the client. | Reset after every successful write. |
| `fork()` failure | Client slot leaked, request unanswered. | `500 Service error`, no leak. |
| Request split over TCP segments | Only the first `recv` was parsed → no answer. | Bytes are collected until the request line is complete (2048 B / timeout limit unchanged). |
| `-S` statistics | Counted loop iterations. | Counts datagrams (same update frequency with batching). |
| Health | none | `udpxy-healthcheck` (+ `HEALTHCHECK` in the image): `GET /status/` on the address/port from `UDPXY_OPTS`. |

### Performance
| Change | Effect |
|---|---|
| Opportunistic batching for the default `-R 1`: after the blocking read, datagrams that are **already queued** are taken with one `recvmmsg(MSG_DONTWAIT)` and sent with one `writev`. Each datagram is truncated exactly as the C code would (`-B`, 1500 B while probing / in RTP mode); a datagram that would end the relay in C still ends it at the same byte. | Under load ~0.12 syscalls per datagram instead of 2; no added latency (nothing waits for more data). |
| Multicast receive buffer: default minimum 1 MiB (was 64 KiB); `UDPXY_SOCKBUF_LEN` is still honoured exactly. Capped by `net.core.rmem_max`. | Fewer drops on bursts. |
| `opt-level = 3`, no allocation per batch. | |

Benchmark (`parity bench`, x86_64 sandbox, 8 s; "min rcv" = least data received by any client):

| Load | Build | min rcv | loss | CPU s | RSS MB |
|---|---|---|---|---|---|
| 10 clients × 52.6 Mbit/s | C | 52.6 MB | 0 | 1.45 | 14.6 |
| | `:security` | 52.6 MB | 0 | 1.80 | 12.9 |
| | `:optimized` | 52.6 MB | 0 | 1.38 | 13.6 |
| 10 clients × 210 Mbit/s | C | 183.9 MB | **12.7 %** | 4.01 | 14.6 |
| | `:security` | 187.1 MB | **11.2 %** | 4.75 | 12.3 |
| | `:optimized` | 210.6 MB | **0** | 4.16 | 14.2 |
| 50 clients × 52.6 Mbit/s | C | 51.7 MB | 1.7 % | 18.9 | 65.7 |
| | `:security` | 50.9 MB | 3.2 % | 16.8 | 58.3 |
| | `:optimized` | 52.6 MB | **0** | 19.3 | 61.3 |

`strace -c` of one relay at 50-datagram bursts: 10 000 datagrams → 402 `read` + 402 `recvmmsg`
+ 402 `writev` (C: 10 000 `read` + 10 000 `write`).

### Least privilege
| Change | Notes |
|---|---|
| Image runs as **uid/gid 10001** (`USER 10001:10001`). | `--user 0` restores the exact root behaviour of the original image. |
| `cap_net_bind_service=p` file capability on the binary; udpxy raises it **only** to bind a port < 1024. | Ports < 1024 work as non-root with Docker's default capabilities. Without capabilities (`--cap-drop ALL` / `no-new-privileges`) only ports ≥ 1024 work. |
| After binding, udpxy drops **all** capabilities (keeps `CAP_SYS_NICE` only for a negative `-n`) and sets `NO_NEW_PRIVS` — also when started as root. | Verified: `CapEff 0`, `NoNewPrivs 1` in `/proc/<pid>/status`. |
| No pidfile as non-root (as in C) → `--read-only` works without `--tmpfs`. | |

Things that need `--user 0` (or volume permissions for uid 10001): a negative `-n`, `-l` into a
root-owned directory, udpxrec writing into a root-owned directory.

## Compatibility evidence
* 106 recorded cases replay identically (glibc, musl, arm64, arm/v7); the only intended change is
  `http/restart-with-client` (connection closed at once instead of after 5 s, status page then shows
  0 clients) — see `optimized-cases/` and `known-diffs.md`.
* New cases in `optimized-cases/`: bursts (TS, RTP, raw, jumbo, `/rtp/` stop) and a split request.
  The burst byte streams (sha256) are identical to the C original's output for the same datagrams.
* Property test (`udpxy-app`, relay tests): batched relay output == one-datagram-per-batch output
  for random datagram sequences, modes and buffer sizes.
* `cargo xtask docker-check` (was `docker/docker-parity.sh`): non-root image, `--read-only --cap-drop ALL`, port 81 as uid 10001,
  healthcheck, `docker stop` time.
