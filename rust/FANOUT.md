# Fan-out (branch `claude/rust-fanout`, image `:fanout`)

Until `:pure`, every HTTP client got its own relay process with its own multicast
socket — exactly like the C original. In the LAN this never doubled the traffic (the
kernel joins a group once per interface), but on the host every relay read, parsed
and wrote every datagram on its own.

Now **one relay process serves all clients of a channel** (same `/udp/` or `/rtp/`,
group, port, SSM source and `-m` interface). Default in modern mode;
`UDPXY_FANOUT=0` or `UDPXY_COMPAT=legacy` give one relay per client again.

## How it works (ADR-016)

| Step | What happens |
|---|---|
| First client of a channel | The server starts `udpxy-relay` with a `SOCK_SEQPACKET` control socket as stdin and hands the client connection over it (`SCM_RIGHTS`, 4-byte client id). |
| Further clients | The server hands the connection to the running relay — no new process, no new subscription. The client gets its `200` head and the stream from the next datagram on. |
| A client leaves (or is too slow) | The relay closes it and reports the id. |
| Last client left | The server closes the control socket; the relay drops the membership and ends. The server alone decides, so a client is never handed to a relay that is ending. |
| No multicast data for `UDPXY_RCV_TMOUT` | The relay ends for all its clients (as before). |
| `/restart/`, shutdown | SIGTERM to the relays (as before). |

Per client the relay keeps a non-blocking socket and an output buffer:

* the batch is written directly with one `writev`; what the socket does not take is
  buffered;
* a client more than **8 MiB** behind, or one that takes nothing for **5 s** (the send
  timeout of the original), is disconnected — **the other clients are never delayed**
  (before, a stuck client only stalled its own relay, too);
* with `UDPXY_ALLOW_PAUSES=1` a stalled client's data is dropped instead of buffered
  and it is disconnected after `UDPXY_PAUSE_MSEC`.

`/status/` lists every client (they share the relay's process id); `-S` throughput is
reported per client (client id in the former padding of the statistics record);
`-c` counts clients, not relays.

## Client view

Unchanged: same `200` head, same bytes. Proven by the fan-out cases in
`modern-cases/new/fanout/` (three clients byte-identical, joining a running channel,
one client leaving, `/udp/` + `/rtp/` on one group, status page, `-c`), which give the
same results with `UDPXY_FANOUT=0`, plus all earlier suites and the client matrix.

## Cost per extra client on the same channel

| | `:pure` | `:fanout` |
|---|---|---|
| Processes | +1 | 0 |
| Multicast sockets / receive buffers (1 MiB) | +1 | 0 |
| Reads per datagram batch | +2 (`read`, `recvmmsg`) | 0 |
| Writes per batch | +1 `writev` | +1 `writev` |

One client alone costs one `poll` more per wakeup than in `:pure`; from the second
client on, fan-out is cheaper. Measurements: see `HANDOFF.md`.
