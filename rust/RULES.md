# Porting rules

1. Faithful first, idiomatic second. Refactor only after a unit's parity tests pass.
2. Keep observable behaviour: status codes, headers, HTML, log texts, exit codes, env vars, CLI usage.
3. A failing recorded case means the port is wrong. Never edit a recorded case; intended differences
   need user approval and an entry in `known-diffs.md`.
4. No `unwrap`/`expect`/`panic!` where C returns an error. Impossible states: `// INFALLIBLE:` comment.
5. No C library calls (ADR-015). `unsafe` only for raw system calls and descriptor ownership:
   `udpxy-net/src/raw.rs`, `udpxy-app/src/sys.rs` (`rt_sigprocmask`, `signalfd4`) and
   `udpxy-app/src/udpxy/relay.rs` (fds 0/1 of a relay, `pre_exec` nice), `sys::daemonize` (`remove_var`), each block with
   `// SAFETY:` (enforced by `clippy::undocumented_unsafe_blocks`). No threads in the process (ADR-002).
6. No signal handlers: block signals and read them from the `signalfd` (`sys::wait_ready`).
7. C integer semantics: use `wrapping_*` / `checked_*` where C can overflow; keep C widths at boundaries.
8. Fixed C buffer limits (cmd 31, param 79, tail 255, request 2048) become explicit length errors with
   the same HTTP response the C code produces.
9. Lints: `#[expect(lint, reason = "...")]`, never `#[allow]`.
10. Gate per crate: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, no `todo!`/`unimplemented!`.
11. Read the matching `research/<topic>.md` before porting a unit it covers.
