# udpxy-rust: drop-in replacement for the C udpxy image (vistalba/udpxy).
#
# Same binary path, same configuration variable:
#   docker run -d --network host -e UDPXY_OPTS="-T -p 4022 -c 30" udpxy-rust
# Build context: the repository root (`docker build -f rust/Dockerfile .`).
#
# The runtime image is FROM scratch: it contains nothing but the statically
# linked Rust binary (plus the udpxrec / udpxy-healthcheck names for it) —
# no shell, no package manager, no C userland.

# The builder runs on the build host and cross-compiles a static musl binary
# for the target platform with rust-lld (no C toolchain is used; the official
# rust:alpine image has no arm/v7). Pinned by digest (supply-chain hardening);
# Dependabot updates the tag and the digest together (it needs the image in
# the FROM line itself, not in a build argument).
FROM --platform=$BUILDPLATFORM rust:1.100-alpine3.24@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS builder
ARG TARGETPLATFORM
RUN case "${TARGETPLATFORM:-linux/amd64}" in \
      linux/amd64)  t=x86_64-unknown-linux-musl ;; \
      linux/arm64)  t=aarch64-unknown-linux-musl ;; \
      linux/arm/v7) t=armv7-unknown-linux-musleabihf ;; \
      *) echo "unsupported platform $TARGETPLATFORM" >&2; exit 1 ;; \
    esac \
 && echo "$t" > /rust-target \
 && rustup target add "$t"
# IANA time zone database (data only), so TZ=Europe/Zurich works.
RUN apk add --no-cache tzdata
WORKDIR /src
COPY rust/Cargo.toml rust/Cargo.lock rust/clippy.toml ./
COPY rust/.cargo ./.cargo
COPY rust/crates ./crates
COPY LICENSE NOTICE /
# The host's own target uses rust-lld too, so no C linker is needed at all.
# Cache mounts keep downloaded crates and build output between local builds.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=udpxy-target-$TARGETPLATFORM \
    t=$(cat /rust-target) \
 && T=$(echo "$t" | tr 'a-z-' 'A-Z_') \
 && H=$(rustc -vV | sed -n 's/^host: //p' | tr 'a-z-' 'A-Z_') \
 && env "CARGO_TARGET_${T}_LINKER=rust-lld" "CARGO_TARGET_${H}_LINKER=rust-lld" \
      cargo build --release --locked -p udpxy-app --target "$t" \
 && env "CARGO_TARGET_${H}_LINKER=rust-lld" cargo build --release --locked -p xtask \
 && mkdir -p /out/usr/local/bin /out/usr/share \
 && cp -r /usr/share/zoneinfo /out/usr/share/zoneinfo \
 && cp "target/$t/release/udpxy" /out/usr/local/bin/udpxy \
 && ln -s udpxy /out/usr/local/bin/udpxrec \
 && ln -s udpxy /out/usr/local/bin/udpxy-healthcheck \
 && target/release/xtask setcap /out/usr/local/bin/udpxy \
 && target/release/xtask licenses /out/usr/share/licenses/udpxy-rust "$t"

FROM scratch
# Commit of the source code (GPL: corresponding source); set by CI.
ARG REVISION=unknown
LABEL org.opencontainers.image.title="udpxy-rust" \
      org.opencontainers.image.description="udpxy (UDP multicast to HTTP relay) and udpxrec, Rust port by vistalba of udpxy by Pavel V. Cherenkov" \
      org.opencontainers.image.authors="vistalba" \
      org.opencontainers.image.licenses="GPL-3.0-or-later" \
      org.opencontainers.image.source="https://github.com/vistalba/udpxy-source-code" \
      org.opencontainers.image.revision="${REVISION}"
COPY --from=builder /out/ /
ENV PATH=/usr/local/bin

# Non-root by default. The binary carries cap_net_bind_service as a *permitted*
# file capability: udpxy raises it only to bind a port < 1024 and drops all
# capabilities right after. Use `--user 0` for the exact root behaviour of the
# original image (needed for a negative -n).
USER 10001:10001

# Health: GET /status/ on the address/port from UDPXY_OPTS.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
  CMD ["/usr/local/bin/udpxy-healthcheck"]

# All options come from UDPXY_OPTS, as in the original image: started without
# arguments, udpxy splits UDPXY_OPTS at whitespace (the original's
# `sh -c "udpxy ${UDPXY_OPTS}"`). udpxy is PID 1, so `docker stop` (SIGTERM)
# reaches it directly.
ENTRYPOINT ["/usr/local/bin/udpxy"]
