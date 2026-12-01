# Security hardening (branch `claude/rust-security-hardening`)

Goal: remove the security-relevant weaknesses of udpxy **without breaking changes**: same
command line, same environment variables, same endpoints, same responses for every legitimate
request. Verified by the 106 parity cases (glibc and musl/Docker, amd64/arm64/armv7) plus the
`hardening-cases/` that pin the new behaviour.

## Fixed

| ID | Issue (C original) | Risk | Fix in udpxy-rust | Compatible? |
|---|---|---|---|---|
| A9 | The URL tail (`/udp/…/?<anything>`) of any client is written **unescaped** into the status page. | Stored XSS: any client can run script in the browser of whoever opens `/status/` (e.g. trigger `/restart/`). | All dynamic values on the status/restart page are HTML-escaped (`statuspage::html_escape`). | Yes: IPs and normal tails are unchanged; `&` becomes `&amp;`, rendered identically. |
| A10 | Request data (command, parameters, addresses) is logged verbatim. | Log forging / terminal escape injection via CR, LF, ESC in requests (with `-v`/`-l`). | Untrusted text is logged with control characters as `\xNN` (`log::sanitize`). | Yes: logs only. |
| B17 | A forked relay keeps copies of all other clients' not-yet-processed connections open. | Connections of other clients stay open after the server closes them; descriptor exhaustion with many clients. | The relay child closes the other accepted sockets right after `fork`. | Yes. |
| A11 | `/restart/` is an unauthenticated `GET` that terminates all streams. | Any client – or any web page via CSRF (`<img src=…/restart/>`) – can drop all viewers. | Opt-in: `UDPXY_ALLOW_RESTART=0` answers `/restart/` with `400 Unrecognized request`. Default unchanged. | Yes (default on). |
| A12 | The pidfile is opened without `O_NOFOLLOW`. | A planted symlink in the pid directory makes root overwrite another file. | `O_NOFOLLOW | O_CLOEXEC`. | Yes. |
| A1–A8 | Memory-safety bugs (uninitialised buffers, over-reads, out-of-bounds write). | Undefined behaviour, potential crashes/info leaks. | Impossible in safe Rust; parsers are fuzzed (`tests/robustness.rs`) and differential-tested against C. | Yes. |

## Supply chain and build

* Shipped dependencies: `libc`, `socket2` only. `cargo audit`: no advisories (CI job `audit`,
  fails on warnings). Dependabot for crates, base images and Actions.
* `Cargo.lock` is committed and builds use `--locked`.
* Base images pinned by digest (`RUST_IMAGE`, `RUNTIME_IMAGE` build args in `Dockerfile`).
* Static musl binary, stripped, `panic = "abort"`, no `unwrap`/`expect`/`panic!` (lints).
* `unsafe` only in documented FFI wrappers (`RULES.md`, rule 5).
* Workflows run with `permissions: contents: read`; only the image push job can write packages,
  and only on manual dispatch.

## Hardened run options (no behaviour change)

> With the `:optimized` image (non-root, see `OPTIMIZATION.md`) `--tmpfs /run` is no longer
> needed: no pidfile is written as non-root, and ports < 1024 work through a file capability.

The image keeps running as root like the original (ports < 1024, negative `-n`, pidfile in
`/var/run`). It needs no Linux capabilities for the usual setup (port ≥ 1024, `-n` ≥ 0), so it can
be locked down:

```sh
docker run -d --name udpxy --network host \
  --read-only --tmpfs /run \
  --cap-drop ALL --security-opt no-new-privileges \
  -e UDPXY_OPTS="-T -p 4022 -c 30" udpxy-rust:security
```

`--tmpfs /run` is required with `--read-only` (pidfile). Add `--cap-add NET_BIND_SERVICE` for a
port below 1024 and `--cap-add SYS_NICE` for a negative `-n`. Set `UDPXY_ALLOW_RESTART=0` if
nobody needs the restart button.

## Not changed (would break compatibility) — decide later

* No authentication or IP allow-list for any endpoint (as in C; restrict at the network level).
* The `Server:` header and status page disclose version and kernel (`[Linux 6.x x86_64]`).
* Any client may make udpxy join any multicast group (bounded by `-c`).
* `/status/` and the restart form are plain HTTP without CSRF tokens (only the opt-in above).
* The remaining behavioural quirks in `LIKELY_ISSUES.md` (B*, C*).
