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
RUN apk add --no-cache musl-dev libcap-setcap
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
 && ln -s udpxy /out/udpxrec \
 && ln -s udpxy /out/udpxy-healthcheck \
 && setcap cap_net_bind_service=p /out/udpxy

FROM ${RUNTIME_IMAGE}
LABEL org.opencontainers.image.title="udpxy-rust" \
      org.opencontainers.image.description="udpxy (UDP multicast to HTTP relay) and udpxrec, ported to Rust" \
      org.opencontainers.image.licenses="GPL-3.0-or-later" \
      org.opencontainers.image.source="https://github.com/vistalba/udpxy-source-code"
# udpxy and the udpxrec symlink; no RUN here, so cross builds need no emulation.
COPY --from=builder /out/ /usr/local/bin/

# Non-root by default. The binary carries cap_net_bind_service as a *permitted*
# file capability: udpxy raises it only to bind a port < 1024 and drops all
# capabilities right after. Use `--user 0` for the exact root behaviour of the
# original image (needed for a negative -n).
USER 10001:10001

# Health: GET /status/ on the address/port from UDPXY_OPTS.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD ["/usr/local/bin/udpxy-healthcheck"]

# All options come from UDPXY_OPTS, as in the original image. `exec` makes
# udpxy PID 1, so `docker stop` (SIGTERM) reaches it directly.
ENTRYPOINT [ "sh", "-c", "exec /usr/local/bin/udpxy ${UDPXY_OPTS}" ]
