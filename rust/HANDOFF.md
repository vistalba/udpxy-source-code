# Handoff

## Checkpoint P1 (2026-12-01)
- Done: record/replay harness `crates/udpxy-parity` (`parity record|replay --bin …`).
- 94 ground-truth cases recorded from the C original in `app-cases/`:
  42 CLI (udpxy + udpxrec argument errors), 22 HTTP, 21 stream (TS/RTP/SSM/separators/buffering),
  9 udpxrec. Each recorded twice identically, plus a third identical replay (100 %).
- Observed C behaviour and quirks: `research/c-behaviour.md`.
- CI job `parity-oracle` replays all cases against the C build on GitHub runners.
- Open: `rec/end-time` keeps only 9 of 10 datagrams with exit 3 – explain while porting.
  CI job not yet run (first run after push).
- Next: P2 – `udpxy-core` (util parsers → rparse → rtp → dstream → opt → statuspage) with
  differential tests against the C functions.

## Checkpoint P0 (2026-12-01)
- Migration plan, ADR-001…006, glossary, port map, rules, workspace skeleton, CI.
