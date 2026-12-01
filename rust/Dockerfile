# udpxy-rust: drop-in replacement for the C udpxy image (vistalba/udpxy).
#
# Same binary path, same entrypoint, same configuration variable:
#   docker run -d --network host -e UDPXY_OPTS="-T -p 4022 -c 30" udpxy-rust
# Build context: this directory (rust/).

# The builder always runs on the build host and cross-compiles a static musl
# binary for the target platform (the official rust:alpine image has no arm/v7).
# Base images are pinned by digest (supply-chain hardening); update both the
# tag and the digest together.
ARG RUST_IMAGE=rust:1.100-alpine3.24@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915
ARG RUNTIME_IMAGE=alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf

FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS builder
ARG TARGETPLATFORM
RUN apk add --no-cache musl-dev
RUN case "${TARGETPLATFORM:-linux/amd64}" in \
      linux/amd64)  t=x86_64-unknown-linux-musl ;; \
      linux/arm64)  t=aarch64-unknown-linux-musl ;; \
      linux/arm/v7) t=armv7-unknown-linux-musleabihf ;; \
      *) echo "unsupported platform $TARGETPLATFORM" >&2; exit 1 ;; \
    esac \
 && echo "$t" > /rust-target \
 && rustup target add "$t"
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# rust-lld links the self-contained musl targets without a cross C toolchain.
RUN t=$(cat /rust-target) \
 && T=$(echo "$t" | tr 'a-z-' 'A-Z_') \
 && env "CARGO_TARGET_${T}_LINKER=rust-lld" \
      cargo build --release --locked -p udpxy-app --target "$t" \
 && mkdir -p /out \
 && cp "target/$t/release/udpxy" /out/udpxy \
 && ln -s udpxy /out/udpxrec

FROM ${RUNTIME_IMAGE}
LABEL org.opencontainers.image.title="udpxy-rust" \
      org.opencontainers.image.description="udpxy (UDP multicast to HTTP relay) and udpxrec, ported to Rust" \
      org.opencontainers.image.licenses="GPL-3.0-or-later" \
      org.opencontainers.image.source="https://github.com/vistalba/udpxy-source-code"
# udpxy and the udpxrec symlink; no RUN here, so cross builds need no emulation.
COPY --from=builder /out/ /usr/local/bin/

# Runs as root like the original image (needed for ports < 1024, negative -n
# and the pidfile in /var/run). Recommended least-privilege run options that
# keep the behaviour: see README ("Hardened run options").

# Identical to the original image: all options come from UDPXY_OPTS.
# Use -T (foreground); without it udpxy daemonizes as root and the container exits.
ENTRYPOINT [ "sh", "-c", "/usr/local/bin/udpxy ${UDPXY_OPTS}" ]
