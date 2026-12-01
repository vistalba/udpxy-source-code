# Handoff

## Checkpoint P7 — migration complete (2026-12-01)
- **udpxy and udpxrec are fully ported** (`crates/udpxy-{core,net,app}`).
- **Parity:** 106 recorded cases (43 CLI, 26 HTTP, 28 stream, 9 udpxrec):
  - glibc: C 106/106, Rust 106/106 (`parity replay`).
  - musl/Alpine: C image (built like vistalba/udpxy) recorded, Rust image replayed 106/106,
    plus container smoke test (`docker/docker-parity.sh`).
- **Differential tests** against `rparse.c`, `rtp.c`, `util.c`, `dpkt.c` and libc (feature
  `c-oracle`, thousands of proptest inputs each) and robustness property tests: green.
- **Performance:** no loss at 10 × 52.6 Mbit/s; one read + one write per batch like C; CPU on
  par (musl 2.40 s C vs 2.45 s Rust), RSS lower (4.9 vs 6.5 MB). See README.
- **Docker:** `Dockerfile` (drop-in: same path, entrypoint, `UDPXY_OPTS`), multi-arch workflow
  `docker-rust` (push only on manual dispatch), `cutover.sh`.
- **Documentation:** `LIKELY_ISSUES.md` (40 items kept for compatibility), ADR-001…010.
- Open / for the user to decide:
  - Which `LIKELY_ISSUES.md` items to fix (would change behaviour).
  - Registry/tag for publishing (`docker-rust` workflow → GHCR by default).
  - Whether to remove `chipmunk/` after the cutover (kept as oracle for now).

## Checkpoint P1 (2026-12-01)
- Record/replay harness, 94 ground-truth cases, CI job replaying against C.

## Checkpoint P0 (2026-12-01)
- Migration plan, ADR-001…006, glossary, port map, rules, workspace skeleton, CI.
