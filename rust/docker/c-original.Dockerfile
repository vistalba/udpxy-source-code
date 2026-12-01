# The C original built exactly like vistalba/udpxy (Alpine/musl), but from the
# local chipmunk/ tree. Used only as the oracle for docker-parity.sh.
# Build context: repository root.
FROM alpine:3.24 AS builder
RUN apk add --no-cache build-base
WORKDIR /tmp
COPY chipmunk ./chipmunk
RUN cd chipmunk && make && make install
FROM alpine:3.24
COPY --from=builder /usr/local/bin/udpxy /usr/local/bin/udpxy
ENTRYPOINT [ "sh", "-c", "/usr/local/bin/udpxy ${UDPXY_OPTS}" ]
