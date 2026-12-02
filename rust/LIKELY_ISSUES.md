# Likely issues in the C original (to be addressed later)

Found while recording (P1) and porting (P2–P5). **Rule (ADR-004):** the Rust port keeps every
observable behaviour listed here so that it is a drop-in replacement. Only undefined behaviour
(UB) and memory-safety bugs disappear by construction. Each item needs a user decision before
its behaviour is changed.

Legend — *Rust*: `same` = reproduced 1:1, `safe` = UB removed, observable result unchanged
in all recorded cases, `n/a` = code path not compiled in the production build.

## A. Memory safety / undefined behaviour

| ID | Where | Issue | Impact | Rust |
|---|---|---|---|---|
| A1 | `udpxy.c` `report_status` | `memset(buf, 0, sizeof(bufsz))` clears 8 bytes instead of `bufsz`. | Harmless today (page is fully written), but wrong intent. | safe |
| A2 | `udpxy.c` `udp_relay` | `m_addr` is not zeroed before use (`sin_zero` garbage passed to `bind`). | Linux ignores it; other kernels may reject. | safe |
| A3 | `rparse.c` `parse_udprelay` / `udp_relay` | Without `@`, `src_addr` stays uninitialised and `strlen(src_addr)` reads stack garbage. With `@`, `strncpy(s_addr, s, s_index)` does not NUL-terminate. | Random 400 "Invalid address" or a bogus SSM join, depending on stack content. `/udp/@239.1.1.1:5000/` (empty source) is undefined. | safe: no `@` → no SSM; empty source → plain join |
| A4 | `udpxy.c` `read_command` | `recv` fills all 2048 bytes without a terminating NUL, then `strstr` reads past the buffer. | Over-read for requests ≥ 2048 bytes. | safe: search limited to received bytes |
| A5 | `rparse.c` `parse_udprelay` | `optlen -= s_index + 1` on a `size_t` can underflow. | Only with malformed input; no crash observed. | safe |
| A6 | `util.c` `a2time` | Fields accumulate in `int` without overflow check (`-e 99999999999`). | Signed overflow (UB). | safe: wrapping arithmetic |
| A8 | `rtp.c` `RTP_hdrlen` | The extension length is read at the fixed offset 14 instead of after the CSRC list (`12 + 4*CC + 2`). With CC > 0 the length comes from CSRC bytes. Header bytes are read through signed `char` on x86 (unsigned on ARM), so lengths with a byte ≥ 0x80 differ per platform. | Wrong payload offset for RTP with CSRCs + extension. | same (incl. per-platform `char` signedness) |
| A9 | `mkpg.c` `mk_client_entries` | The client-chosen URL tail is inserted into the status page HTML unescaped. | **Stored XSS** on `/status/`. | **fixed** (hardening branch): HTML-escaped, see `SECURITY.md` |
| A10 | `udpxy.c` logging | Request data is logged verbatim (CR/LF/ESC). | Log forging with `-v`/`-l`. | **fixed** (hardening branch): control characters as `\xNN` |
| A11 | `udpxy.c` `/restart/` | Unauthenticated `GET` terminates all clients; CSRF-able. | DoS. | opt-in `UDPXY_ALLOW_RESTART=0` (hardening branch) |
| A12 | `util.c` `make_pidfile` | Pidfile opened without `O_NOFOLLOW`. | Symlink attack as root. | **fixed** (hardening branch) |
| A7 | `util.c` / `atoi` users | `atoi` on out-of-range values is UB in ISO C (glibc returns `(int)strtol`). | e.g. `-c 99999999999`. | same as glibc (`(int)strtol`) |

## B. Behaviour quirks (kept 1:1)

| ID | Where | Behaviour | Recorded in |
|---|---|---|---|
| B1 | `udpxy.c` `-M`, `udpxrec.c` `-i` | Value is cast to `u_short` before the range check: `-M 70000` → 4464 s, accepted. | `http/mrefresh-wrap` |
| B2 | `udpxy.c` `-p` | `-p abc` reports `Invalid port number: [0]` (the parsed value, not the input). | `cli/port-text` |
| B3 | `udpxrec.c` `-c` | Channel without port (or unparsable) fails with exit 1 and **no message**. | `cli/rec-bad-channel` |
| B4 | `udpxrec.c` `-e` | Prints `Start-recording time defaults to now [...]` even when `-e` is invalid. | `cli/rec-bad-time` |
| B5 | `udpxrec.c` usage | Usage says `-R` default `-1`, the real default is `1`. | — |
| B6 | `udpxy.c` usage | Defaults in the usage text show the *current* option values (e.g. after `-R 5`). | — |
| B7 | HTTP | Requests failing `get_request`/`parse_param` (no `GET /`, no space after the path, command > 31 chars, parameter > 79 chars) are closed **without any HTTP response**. | `http/garbage`, `http/post`, `http/no-space`, `http/cmd-too-long`, `http/param-too-long` |
| B8 | HTTP | `get_request` searches `GET /` anywhere in the first 2048 bytes, not only at the start of the request line. | — |
| B9 | HTTP | Inconsistent headers: relay/error responses `HTTP/1.1` + `Content-Type:` **without space**; status/restart pages `HTTP/1.0` + `Content-type: text/html` with LF-only line ends. | `http/status`, `http/root` |
| B10 | HTTP | Port 65535 is rejected (`pval < MAX_PORT`), group address silently truncated to 15 chars. | `http/udp-port-max` |
| B11 | HTTP | Tail (`?…`) longer than 255 chars is truncated, not rejected. | `http/tail-too-long` |
| B12 | `/restart/` | Clients get SIGQUIT, but `read_buf` retries `recv` after `EINTR`, so a relay only ends after its receive timeout (5 s). `wait_all` returns early when no SIGCHLD is pending, so the status page still lists the clients. | `http/restart-with-client` |
| B13 | `/rtp/` | With a non-RTP stream, the client receives `200 OK` and then the connection is closed without data. | `stream/rtp-ts` |
| B14 | relay | A receive timeout (no multicast data for `UDPXY_RCV_TMOUT`, default 5 s) ends the relay; data already buffered in that batch is dropped. | — |
| B15 | relay | In `/rtp/` mode (and for the first `/udp/` datagram) at most 1500 bytes per datagram are read; larger datagrams are truncated. | — |
| B16 | relay | `writev` partial writes are not retried (RTP-stripped output on a slow client may lose bytes). | — |
| B17 | relay child | The forked child keeps copies of all other accepted-but-unprocessed client sockets open. | **fixed** on the hardening branch (child closes them) |
| B18 | `udpxrec -e`/`-b` | `verify_channel` subscribes on a separate socket and consumes the first datagram; datagrams that arrive before `record()` subscribes are lost (→ 9 of 10 recorded). | `rec/end-time` |
| B19 | `udpxrec -e` | The end alarm interrupts `recv`, but `read_buf` retries after `EINTR`; recording therefore stops only at the next 5 s receive timeout and exits with **code 3** (`ERR_INTERNAL`) instead of 0. | `rec/end-time` |
| B20 | `udpxrec` | Stops *before* exceeding `-M` (`total + chunk >= max` → stop); the last chunk that would reach the limit is discarded. | `rec/max-size-*` |
| B21 | `udpxrec` | Without `-m` the group is joined on `INADDR_ANY` (default-route interface). | — |
| B22 | `udpxrec` | Exit log line prints an empty program name (`app_finfo` never filled): `" is exiting with rc=[…]"`. | — |
| B24 | `ifaddr.c` `get_addrport` | `udpxrec -c` with a 15-character group address (e.g. `239.100.100.100:5000`) is rejected silently (`i >= len` check after the colon). | — |
| B25 | relay `pause_detect` | Only called for blocked writes, so the pause start time is never reset: with `UDPXY_ALLOW_PAUSES`, a second, short pause long after the first one disconnects the client immediately. | — |
| B26 | `udpxrec` `record` | The permission bits are OR-ed into the `open()` flags; `S_IWUSR` (0200) equals `O_EXCL` on Linux, so an **existing destination file is never overwritten** (exit 3, `File exists`). | — |
| B27 | `dpkt.c` `read_data` | The hold timeout `-H` is measured with `time()` in whole seconds: a batch is flushed as soon as the wall-clock second changes, so batching with `-R > 1` depends on timing. | `stream/rmsgs-*` use `-H -1` for determinism |
| B23 | status page | Buffer of 4096 + 512/client bytes; a page longer than that would be silently truncated (not reachable with current templates). | — |

## C. Documentation / operations

| ID | Issue |
|---|---|
| C1 | README documents `UDPXY_SRV_RLWMARK`; the code reads `UDPXY_RCV_LWMARK`. `UDPXY_SOCKBUF_LEN` and `UDPXREC_SOCKBUF_LEN` are undocumented. |
| C2 | Running as root without `-T` daemonizes; in a container the main process then exits immediately. `-T` is mandatory in Docker (`UDPXY_OPTS`). |
| C3 | Running as root always writes `/var/run/udpxy<port>.pid` and holds a lock; a second instance on the same port exits with `File [...] is locked`. |
| C4 | `-r`/`-w` file I/O (`UDPXY_FILEIO`) is not compiled in the production build and therefore not ported (`dpkt.c` file/UDS readers). |
| C5 | glibc and musl `getopt` differ (argument permutation, error texts). The original Docker image is Alpine/musl; since ADR-015 the Rust port implements musl `getopt` itself, on every platform. |
| C6 | On **musl** (the Alpine image) `strtol`/`strtod` set `EINVAL` when nothing is converted. The original therefore ignores word values of flag variables (`UDPXY_ALLOW_PAUSES=yes`, `UDPXY_TCP_NODELAY=off`, … → default) and empty values; only numbers work (`=1`/`=0`). `-B ""`/`-M ""` are rejected on musl but mean 0 on glibc. The Rust port reproduces this per libc. **Use numeric values in `UDPXY_*` variables.** |


## Status on branch `claude/rust-optimized`
| ID | Status |
|---|---|
| B12 | fixed: relays stop immediately on SIGQUIT; restart/shutdown reap them (2 s grace, then SIGKILL) |
| B16 | fixed: partial `writev` continued in blocking mode |
| B17 | fixed (since `:security`) |
| B19 | improved: udpxrec `-e` ends immediately (exit code 3 kept) |
| B25 | fixed: pause detection resets after a successful write |
| B27 | fixed: monotonic millisecond clock for `-H` |
| C2 | improved: `exec` in the entrypoint (udpxy is PID 1); `-T` still required |
| new | split requests answered; fork() failure answered with 500 |

## Status on branch `claude/rust-modern` (default mode; `UDPXY_COMPAT=legacy` keeps the original)
| ID | Status |
|---|---|
| A3, A8 | fixed |
| B1, B2, B3, B4, B5, B6 | fixed |
| B7, B8, B9 | fixed (HTTP/1.1, see `MODERN.md`) |
| B10, B13, B14, B15 | fixed |
| B18, B19, B20, B22, B24, B26 | fixed |
| C1, C6 | fixed (README lists all variables; flags work on musl) |
| B11, B21 | fixed on `claude/rust-fanout`: query > 255 bytes → 414; udpxrec logs a hint without `-m` |
| A11 | kept on purpose (`UDPXY_ALLOW_RESTART=0` disables `/restart/`) |
| B17 | solved by construction since ADR-015 (relays are new processes; descriptors are close-on-exec) |
| A7, B23, C3, C4, C5 | unchanged / not applicable |
