# Handoff

## Checkpoint fanout (2026-12-02) — branch `claude/rust-fanout`, image `:fanout`
- Fan-out (ADR-016, `FANOUT.md`): one relay per channel, clients handed over by `SCM_RIGHTS`,
  per-client output buffers (slow client > 8 MiB behind / stalled 5 s is disconnected alone).
  `UDPXY_FANOUT=0` / legacy: one relay per client.
- B11 (query > 255 → 414), B21 (log hint without `-m`), Edition 2024, CI action majors,
  Dependabot.
- Tests: legacy 106/106 (+7 +3), modern 159/159 (7 new fan-out cases, same results with
  `UDPXY_FANOUT=0`), client matrix 14/14 incl. two players on one channel, docker-check green.
- Benchmark (musl binaries from the images, 20 000 datagrams/s × 1316 B, 6 s, 3–5 runs):
  10 clients one channel: CPU 3.05–3.20 s (`:pure`) → 1.18–1.23 s, RSS 7.6 → 1.4 MB, no loss;
  1 client: CPU 0.23 → 0.25 s, no loss.

## Checkpoint pure (2026-12-01) — branch `claude/rust-pure`, image `:pure`
- No C, C++ or shell code in the repository; the shipped binary uses pure-Rust crates only
  (rustix, syscalls, tz-rs). Relays by re-exec, signals via signalfd, `FROM scratch` image
  (1.05 MB). Only musl inside Rust's `std` remains (see `PURE.md`).
- Tests: legacy parity 106/106 (recordings from the musl C build), optimized 7/7, hardening 3/3,
  modern 152/152; `cargo xtask docker-check` and `cargo xtask clients` green against the image.
- Details: `PURE.md`, ADR-015.

## Checkpoint modern (2026-12-01) — branch `claude/rust-modern`, image `:modern`
- Default: HTTP/1.1 (Date, Content-Length, Connection: close, HEAD, 400/404/405/408/414/503),
  likely issues A3, A8, B1–B10, B13–B15, B18–B26, C1, C6 fixed. `UDPXY_COMPAT=legacy` = original.
- Tests: legacy parity 106/106 (+7 +3), modern-cases 152/152, client matrix (ffprobe, ffmpeg
  Jellyfin/Plex patterns, VLC TS/RTP, iOS AppleCoreMedia headers, HEAD, Chrome) all green locally and
  against the image; healthcheck healthy in both modes.
- Details: `MODERN.md`, ADR-014.

## Checkpoint optimized (2026-12-01) — branch `claude/rust-optimized`, image `:optimized`
- Stability: immediate stop/restart with reaping, complete writes, monotonic clocks, split
  requests, fork-failure answer, healthcheck, `exec` entrypoint (docker stop ~60 ms).
- Performance: opportunistic `recvmmsg` batching (identical bytes), 1 MiB receive buffer;
  0 % loss at 10 × 210 Mbit/s where C loses 12.7 %.
- Least privilege: uid 10001, `cap_net_bind_service=p`, all capabilities dropped after bind,
  `NO_NEW_PRIVS`; works with `--read-only --cap-drop ALL`.
- Tests: 106/106 with `--overrides optimized-cases` (one intended change), optimized 7/7,
  hardening 3/3, batching property test; Docker parity amd64/arm64/armv7.
- Details: `OPTIMIZATION.md`, ADR-012/013.

## Checkpoint P7 — migration complete (2026-12-01)
- **udpxy and udpxrec are fully ported** (`crates/udpxy-{core,net,app}`).
- **Parity:** 106 recorded cases (43 CLI, 26 HTTP, 28 stream, 9 udpxrec):
  - glibc: C 106/106, Rust 106/106 (`parity replay`).
  - musl/Alpine: C image (built like vistalba/udpxy) recorded, Rust image replayed 106/106,
    plus container smoke test (`docker/docker-parity.sh`).
  - ARM: the linux/arm64 and linux/arm/v7 image builds replay 106/106 under QEMU (CI).
- **Differential tests** against `rparse.c`, `rtp.c`, `util.c`, `dpkt.c` and libc (feature
  `c-oracle`, thousands of proptest inputs each) and robustness property tests: green.
- **Performance:** no loss at 10 × 52.6 Mbit/s; one read + one write per batch like C; CPU on
  par (musl 2.40 s C vs 2.45 s Rust; CI runner 1.42 s vs 1.43 s), RSS lower. See README.
- **Docker:** `Dockerfile` (drop-in: same path, entrypoint, `UDPXY_OPTS`), multi-arch workflow
  `docker-rust` (push only on manual dispatch), `cutover.sh`.
- **Documentation:** `LIKELY_ISSUES.md` (41 items kept for compatibility), ADR-001…010.
- **CI (all green):** fmt/clippy/tests incl. C differential tests; cross builds armv7 gnu/musl,
  aarch64; parity C + Rust + bench; Docker parity amd64/arm64/armv7 + smoke test; multi-arch build.
- Open / for the user to decide:
  - Which `LIKELY_ISSUES.md` items to fix (would change behaviour).
  - Registry/tag for publishing (`docker-rust` workflow → GHCR by default).
  - Whether to remove `chipmunk/` after the cutover (kept as oracle for now).

## Checkpoint P1 (2026-12-01)
- Record/replay harness, 94 ground-truth cases, CI job replaying against C.

## Checkpoint P0 (2026-12-01)
- Migration plan, ADR-001…006, glossary, port map, rules, workspace skeleton, CI.
