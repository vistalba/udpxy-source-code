# Known differences Rust vs. C

Each entry needs user approval and a reason. Approved by the user's request "fix all security relevant issues without breaking changes" (hardening branch). Pinned by `hardening-cases/`.

| Case | C behaviour | Rust behaviour | Reason | ADR |
|---|---|---|---|---|
| `hardening-cases/http/xss-tail` | tail inserted raw into `/status/` (`<script>` executes) | tail HTML-escaped | stored XSS (A9) | ADR-011 |
| `hardening-cases/http/restart-disabled` | n/a (variable unknown to C) | `UDPXY_ALLOW_RESTART=0` → `400 Unrecognized request` | opt-in DoS/CSRF protection (A11) | ADR-011 |
| – (logs only) | request data logged verbatim | control characters as `\xNN` | log injection (A10) | ADR-011 |
| – (not observable via HTTP) | relay child keeps other clients' sockets | closed in the child | B17 | ADR-011 |
| – (not observable) | pidfile follows symlinks | `O_NOFOLLOW` | A12 | ADR-011 |
