# Known differences Rust vs. C

Each entry needs user approval and a reason. Approved by the user's request "fix all security relevant issues without breaking changes" (hardening branch). Pinned by `hardening-cases/`.

| Case | C behaviour | Rust behaviour | Reason | ADR |
|---|---|---|---|---|
| `hardening-cases/http/xss-tail` | tail inserted raw into `/status/` (`<script>` executes) | tail HTML-escaped | stored XSS (A9) | ADR-011 |
| `hardening-cases/http/restart-disabled` | n/a (variable unknown to C) | `UDPXY_ALLOW_RESTART=0` → `400 Unrecognized request` | opt-in DoS/CSRF protection (A11) | ADR-011 |
| – (logs only) | request data logged verbatim | control characters as `\xNN` | log injection (A10) | ADR-011 |
| – (not observable via HTTP) | relay child keeps other clients' sockets | closed in the child | B17 | ADR-011 |
| – (not observable) | pidfile follows symlinks | `O_NOFOLLOW` | A12 | ADR-011 |
| `optimized-cases/http/restart-with-client` | relay ends ~5 s after `/restart/`; status still lists it | connection closed at once; status shows 0 clients | B12, stability | ADR-013 |
| `optimized-cases/http/split-request` | request split over two segments gets no answer | answered | robustness | ADR-013 |
| – (timing only) | one `read`+`write` per datagram | queued datagrams batched; identical bytes | performance | ADR-013 |
| – (container) | runs as root, shell is PID 1 | uid 10001 + file capability, `exec` | least privilege | ADR-012 |
| `modern-cases/**` (default mode) | see `MODERN.md` | HTTP/1.1 heads and status codes, likely issues fixed | user decision "modern as default" | ADR-014 |
