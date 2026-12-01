# Observed C behaviour (from the P1 recordings)

> The C sources referenced here were removed (ADR-015); see the git history up to commit `a51ed13`.


Source: `app-cases/**.expected`, recorded from `chipmunk/` at commit `31d4bcf`
(udpxy 1.0-25.2, glibc, Linux x86_64). Each point names the case(s) that prove it.
The Rust port must reproduce all of them (ADR-004) unless an entry in
`known-diffs.md` says otherwise.

## Command line
- Option parsing is glibc `getopt`: unknown options print
  `udpxy: invalid option -- 'x'` (program name = basename of argv[0]) and then
  udpxy's own `Unrecognized option: [-x]`. Missing argument: `option requires an argument -- 'p'`.
  (`cli/unknown-opt`, `cli/help`, `cli/port-missing-arg`)
- All argument errors exit with code 1 (`ERR_PARAM`). (`cli/*`)
- `-B` with an unparsable size calls `exit()` immediately; a size out of range only sets rc. Both exit 1.
- `-p abc` → `atoi` = 0 → `Invalid port number: [0]` (the value, not the text). (`cli/port-text`)
- `-M` is cast to `u_short` before the range check: `-M 70000` becomes 4464 and is accepted.
  (`http/mrefresh-wrap`)
- `udpxrec -c` without a port fails silently (exit 1, no message). (`cli/rec-bad-channel`)
- `udpxrec -e` without `-b` prints `Start-recording time defaults to now [<asctime>]` even when
  `-e` itself is invalid. (`cli/rec-bad-time`)

## HTTP
- Relay/error responses: `HTTP/1.1 <code> <reason>\r\nServer: <app info>\r\nContent-Type:<type>\r\n\r\n`
  — note: **no space** after `Content-Type:`. Default type `application/octet-stream`,
  overridable via `UDPXY_CONTENT_TYPE`. (`http/root`, `http/content-type-env`)
- `UDPXY_HTTP200_FTR_LN` adds one extra header line to 200 responses only. (`stream/footer-env`)
- Status and restart pages are different: `HTTP/1.0 200 OK\nContent-type: text/html\n\n` (LF only,
  lowercase `type`, with space). (`http/status`, `http/restart`)
- Requests that fail `get_request`/`parse_param` (not `GET /`, no space after the path, command
  > 31 chars, param > 79 chars) get **no response**: the connection is just closed.
  (`http/garbage`, `http/post`, `http/no-space`, `http/cmd-too-long`, `http/param-too-long`)
- `GET /` → `400 Unrecognized request`. Unknown command → same. (`http/root`, `http/unknown-cmd`)
- `/udp/` with empty param, no separator, port 0, port 65535, or a non-IPv4 group/source →
  `400 Invalid address`. (`http/udp-*`, `http/ssm-bad-src`)
- `/status` works with and without trailing slash; a tail longer than 255 chars is truncated, not
  rejected. (`http/status-noslash`, `http/tail-too-long`)
- Client limit reached → `503 Client limit reached`; status page lists the client with its `?tail`
  appended to `group:port`, throughput `N/A` without `-S`. (`http/client-limit`)
- `/restart/` sends the restart page (JS redirect to `../status/` after 3 s), SIGQUITs the
  children, but a relay child only notices after its 5 s receive timeout
  (`RLY_SOCK_TIMEOUT`): 1.8 s later the status page still shows 1 active client and the client
  connection is still open. (`http/restart-with-client`)

## Relay
- `/udp/`: first datagram is probed. TS passes unchanged; RTP with MP2T payload (also with CSRCs and
  header extension) is stripped to the TS payload; RTP with a non-TS payload (PT 14) and unknown
  data pass through unchanged. (`stream/udp-*`)
- `/rtp/` with plain TS (no RTP header): 200 header is sent, then the connection is closed without
  data. (`stream/rtp-ts`)
- All port separators `: % ~ + - ^` work. (`stream/sep-*`)
- SSM: `src@group:port` joins source-specific; a wrong source delivers nothing (connection stays
  open). (`stream/ssm`, `stream/ssm-other-src`)
- `-B 32Kb -R -1 -H 1`: data is flushed in buffer-full batches; the remainder stays buffered beyond a
  600 ms idle window (24 of 40 datagrams delivered). (`stream/rmsgs-all`)

## udpxrec
- Stops *before* exceeding `-M`: writes while `total + chunk < max`. 20×1316 with `-M 13160` → 9
  datagrams (11844 bytes). `-M 10Kb` → 7 datagrams. (`rec/max-size-*`)
- RTP is stripped like in udpxy. (`rec/max-size-rtp*`)
- No data for 5 s (receive timeout) → exit 3, empty file. (`rec/no-data`, `rec/ssm-other-src`)
- `-e +0.03` ends after 3 s with exit **3** (the alarm interrupts the read), and only 9 of 10
  sent datagrams are in the file — to be explained while porting `dpkt.c`/`udpxrec.c`. (`rec/end-time`)
- Without `-m` the group is joined on `INADDR_ANY`, i.e. the default-route interface — not used in
  cases because it is host-dependent.
