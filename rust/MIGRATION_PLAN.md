# Plan: Komplette Migration udpxy/udpxrec → Rust

> Historical plan. Since ADR-015 (`PURE.md`) the C sources in `chipmunk/` are removed; they remain in the git history.


> **Status (2026-12-01): completed.** Results and open decisions: `HANDOFF.md`; usage and Docker: `README.md`.

## Context
udpxy (C, ~8.8k LOC in `chipmunk/`, GPLv3, upstream unmaintained) relayt UDP/RTP-Multicast nach HTTP; `udpxrec` (gleiches Binary, Dispatch via `argv[0]`) zeichnet Multicast in Dateien auf. Ziel: vollständiger Rust-Ersatz, verhaltensgleich, auf Branch `claude/rust-migration-plan-sjwqdl`. Methodik nach Skill *rust-anything* (ADRs, Glossar, aufgezeichnete Ground-Truth-Cases, „done = gate passes"), angepasst an die Nutzerentscheide:

- **Big-Bang-Rewrite** (kein Front-Door/Strangler): Rust-App entsteht neben dem C-Code, Parität per Black-Box-Replay gegen das C-Original.
- **fork() pro Client wie Original** (kein Tokio, kein Threading – Voraussetzung für sicheres `fork`).
- **udpxrec wird mitportiert.**
- **Targets:** `x86_64-unknown-linux-gnu` und `armv7-unknown-linux-gnueabihf` (+ musl-Varianten für statische Router-Binaries). BSD/HP-UX/Cygwin-`#ifdef`s entfallen.
- IPv4-only bleibt (wie Original).

## Struktur (neu, alles unter `rust/`)
```
rust/
  Cargo.toml            Workspace, [profile.release] opt-level="s", lto, panic="abort", strip, codegen-units=1
  DECISIONS.md          ADRs (ADR-001 Big-Bang, -002 fork-Modell, -003 Targets, -004 Bug-Kompatibilität …)
  GLOSSARY.md           C-Begriff → Rust-Name (server_ctx→ServerCtx, dstream_ctx→DStream, tmfd_t→AcceptedSock …)
  MAP.md                Modul-Mapping + Status je Unit
  RULES.md              Porting-Regeln (s. unten)
  HANDOFF.md            Stand je Checkpoint
  research/             fork-safety.md, ssm-socket2.md, pselect-signals.md, http-quirks.md
  app-cases/            aufgezeichnete Cases (cli/, http/, stream/, rec/)
  crates/
    udpxy-core/         Lib: Parser, RTP, Stream-Formate, Status-Page, Optionen, Utils (pure, gut testbar)
    udpxy-net/          Lib: Sockets, Multicast/SSM, Interface-Lookup, Timeouts, Buffer-Sizing
    udpxy-app/          Bin `udpxy` (+ Symlink `udpxrec`), Dispatch argv[0]
  tests/parity/         Rust-Integrations-Harness: startet C- und Rust-Binary, vergleicht
  cutover.sh            interaktive Anleitung für Schritte, die nur der User macht
```
C-Code in `chipmunk/` bleibt unverändert als Referenz/Orakel.

## Modul-Mapping C → Rust
| C | Rust | Hinweise |
|---|---|---|
| `main.c`, `extrn.c` | `udpxy-app/src/main.rs`, `build.rs` | Version aus `VERSION/BUILD/PATCH/BLDTYPE` per `build.rs` → `env!` |
| `uopt.c/h` | `core::opt` (`UdpxyOpt`, `UdpxrecOpt`) | Defaults/Limits 1:1, Env-Vars `UDPXY_*` 1:1 |
| `util.c/h` | `core::util`, `app::daemon` | `a2size/a2time/a2int64/a2double` exakt (Suffixe, Grenzen), Logging `tmfprintf`-Format, Pidfile+Lock (`nix::fcntl::flock`), `daemonize`, `set_nice` |
| `rparse.c/h` | `core::rparse` | `get_request`, `parse_param`, `parse_udprelay` (Separatoren `:%~+-^`, SSM `src@`), Längenlimits 31/79/255 als Fehler statt Overflow |
| `rtp.c/h` | `core::rtp` | `RTP_check/verify/hdrlen/process` auf `&[u8]` |
| `dpkt.c/h` | `core::dstream` | Format-Erkennung TS/RTP_TS/UDS/RAW, Paket-Registry → `Vec<IoSlice>`, `write_data` via `writev` (`nix::sys::uio::writev`), UDS-Dateirecords |
| `mkpg.c`, `statpg.h`, `prbuf.c` | `core::statuspage` | HTML byte-exakt (Templates als `const &str`), `prbuf` → `String` mit Kapazitätslimit |
| `ifaddr.c/h` | `net::ifaddr` | `nix::ifaddrs::getifaddrs` statt SIOCGIFCONF; `get_addrport` |
| `netop.c/h` | `net::sock` | `socket2`: Listener, `join_multicast_v4`, `join_ssm_v4` (SSM), `IP_MULTICAST_IF`, SO_REUSEADDR/PORT, Timeouts, Buf-Grössen, nonblock |
| `ctx.c/h` | `app::ctx` | `ServerCtx`, `ClientCtx`, Throughput-Pipe (`tput_stat` als fixes `#[repr(C)]`-Record, atomar < PIPE_BUF) |
| `sloop*.c` | `app::sloop` | nur pselect-Variante (`nix::sys::select::pselect`, Signale ausser während Wait blockiert) |
| `udpxy.c` | `app::udpxy` | Request-Handling, `udp_relay` (fork), `relay_traffic`, Pause-Detect, MCast-Refresh, `/status`, `/restart`, Child-Reaping |
| `udpxrec.c` | `app::udpxrec` | Zeitfenster, Max-Size, Subscribe, Refresh, Large Files |
| `test/*.c` | Unit-Tests in den Crates | `test_a2size`, `test_a2time`, `test_addrport` → Tabellentests |

## Crates (bewusst minimal, gepflegt)
`nix` (fork, waitpid, sigaction, pselect, writev, flock, getifaddrs, setpriority), `socket2` (Multicast/SSM/Sockopts), `libc` (nur Konstanten), `lexopt` (getopt-kompatibles Parsing inkl. `-vT`, `-p8080`; Usage-Text 1:1 selbst). Dev: `proptest`, `cc` (C-Orakel in Tests), `trycmd`. **Kein** tokio/clap (Binary-Grösse ARMv7, fork-Sicherheit).

## Porting-Regeln (`rust/RULES.md`)
- Verhalten treu übernehmen (Statuscodes, Header, HTML, Log-Texte, Exit-Codes, Env-Vars). Bekannte C-Bugs: harmlose Verhaltens-Quirks bleiben; Memory-Bugs (`report_status` memset, uninit `m_addr`, 512-Byte-Kopie in `parse_udprelay`) entfallen naturgemäss → je ADR + Eintrag `known-diffs.md`.
- `fork()` nur im single-threaded Prozess; `unsafe` nur dort und bei `sigaction`, jeweils `// SAFETY:`. Signal-Handler setzen nur `AtomicBool`/`AtomicI32`.
- Kein `unwrap/expect/panic!` wo C einen Fehler zurückgibt; Fehler als `enum` mit `thiserror`-freiem `Display` (C-Meldungstexte).
- Integer: `wrapping_*`/`checked_*` wo C überlaufen kann; Zeit via `libc::time_t`-kompatible Typen.
- Gate je Crate: `cargo fmt --check`, `clippy -D warnings`, `cargo test`, `#[expect]` statt `#[allow]`, kein `todo!/unimplemented!`.

## Phasen
**P0 – Setup (Branch, Doku):** Workspace anlegen, ADR-001…005, GLOSSARY, MAP, RULES; GitHub-Actions-CI (fmt/clippy/test, Cross-Build x86_64 + armv7 via `cross`, Tests armv7 unter qemu).

**P1 – Ground Truth aus C aufzeichnen** (`rust/app-cases/`):
- C-Build (`make -C chipmunk`) im CI.
- **CLI-Cases** (trycmd): `-h`, fehlende `-p`, ungültige Werte (`-c 0`, `-B 1`, `-M 10`), udpxrec-Argumentfehler → stdout/stderr/Exit-Code.
- **HTTP-Cases:** Requests (gültig, malformed, zu lange Felder, SSM, alle Separatoren, `?tail`, 503 bei `-c 1`, `/status`, `/restart`) → Status, Header, Body (Zeit/PID normalisiert).
- **Stream-Cases:** Test-Sender schickt definierte TS- und RTP-Pakete (inkl. CSRC/Extension) an `239.x` auf `lo` → HTTP-Body byte-exakt vergleichen.
- **udpxrec-Cases:** Aufnahme mit `-b/-e/-M` → Datei-Inhalt/-Grösse.
- Jeder Case 2× gegen C laufen, Rauschen klassifizieren; Replay gegen C muss 100 % sein.
- Optional `rust-anything record` für pure C-Funktionen (rparse, rtp, a2size/a2time – Byte-Buffer/Skalare sind laut c.md bridgebar).

**P2 – `udpxy-core` (pure Logik), Reihenfolge nach Abhängigkeit:** util-Parser → rparse → rtp → dstream (Format-Erkennung, Registry) → opt (Env) → statuspage. Pro Modul: Unit-Tests + **Differential-Tests gegen C** (Original-`.c` via `cc` in `build.rs` nur für `cfg(test)` kompiliert, `proptest` vergleicht Outputs).

**P3 – `udpxy-net`:** Listener, Multicast-Join/SSM/Drop/Renew, Interface-Lookup, Timeouts, Buffer-Sync. Tests auf `lo` mit Multicast-Route.

**P4 – `udpxy` Daemon:** opt-Parsing/Usage, Daemonize/Pidfile, Signale, pselect-Serverloop mit Accept-Queue/Timeouts, Request-Dispatch, fork-Relay inkl. Throughput-Pipe, Pause-Detect, MCast-Refresh, Status/Restart.

**P5 – `udpxrec`:** Zeitparser, Warte-Loop mit Updates, Aufnahme, Max-Size, Refresh, argv[0]-Dispatch + Symlink.

**P6 – Parität & Härtung:** Volles Replay aller Cases gegen Rust-Binary = 100 % (abzgl. dokumentierter known-diffs); Last-Test (viele Clients, `-c 5000`-Grenze), Vergleich CPU/RSS/Binary-Grösse C vs. Rust auf x86_64 und ARMv7; Fuzzing von `rparse`/`rtp` (`cargo-fuzz`).

**P7 – Packaging & Cutover:** `make`-äquivalente Targets via `cargo` + `install`-Script (bin + Symlink + Man-Pages aus `chipmunk/doc/en`), README-Abschnitt Rust, `rust/cutover.sh`. C-Code bleibt bis zur Freigabe durch User im Repo.

Nach jeder Phase: Commit + Push auf `claude/rust-migration-plan-sjwqdl`, `HANDOFF.md` aktualisieren, Bericht an User, Freigabe abwarten.

## Verifikation
- `cargo fmt --check && cargo clippy --workspace -- -D warnings && cargo test --workspace`
- `cargo test -p parity` (startet C- und Rust-Binary, alle Cases in `rust/app-cases/`; Voraussetzung `ip route add 224.0.0.0/4 dev lo` bzw. Netns im CI)
- `cross build --release --target armv7-unknown-linux-gnueabihf` + Tests unter qemu
- Manuell: `udpxy -T -p 4022` + `ffmpeg … -f mpegts udp://239.1.1.1:1234` → `curl http://127.0.0.1:4022/udp/239.1.1.1:1234/ | ffprobe -`; `/status/` im Browser; `udpxrec -c 239.1.1.1:1234 -e +00:00:00.10 out.ts`.
