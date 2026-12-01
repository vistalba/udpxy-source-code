# udpxy (Rust)

UDP-multicast-to-HTTP relay **udpxy** and multicast recorder **udpxrec**,
rewritten in pure Rust as a drop-in replacement for the original C program
(udpxy 1.0-25.2 by Pavel V. Cherenkov).

Everything lives in [`rust/`](rust/): see [`rust/README.md`](rust/README.md) for the
Docker image, configuration and verification, and [`rust/PURE.md`](rust/PURE.md) for
what "pure Rust" means here. The original C sources are in the git history.

License: GPL-3.0-or-later ([`LICENSE`](LICENSE)).
