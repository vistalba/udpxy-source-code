# udpxy-rust: drop-in replacement for the C udpxy image (vistalba/udpxy).
#
# Same binary path, same entrypoint, same configuration variable:
#   docker run -d --network host -e UDPXY_OPTS="-T -p 4022 -c 30" udpxy-rust
# Build context: this directory (rust/).

FROM rust:1.100-alpine3.24 AS builder
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p udpxy-app \
 && /src/target/release/udpxy 2>&1 | head -n 1

FROM alpine:3.24
LABEL org.opencontainers.image.title="udpxy-rust" \
      org.opencontainers.image.description="udpxy (UDP multicast to HTTP relay) and udpxrec, ported to Rust" \
      org.opencontainers.image.licenses="GPL-3.0-or-later" \
      org.opencontainers.image.source="https://github.com/vistalba/udpxy-source-code"
COPY --from=builder /src/target/release/udpxy /usr/local/bin/udpxy
RUN ln -s udpxy /usr/local/bin/udpxrec

# Identical to the original image: all options come from UDPXY_OPTS.
# Use -T (foreground); without it udpxy daemonizes as root and the container exits.
ENTRYPOINT [ "sh", "-c", "/usr/local/bin/udpxy ${UDPXY_OPTS}" ]
