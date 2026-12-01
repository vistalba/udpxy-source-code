#!/bin/sh
# Drop-in proof for the Docker image: build the C original the way the current
# udpxy image does (Alpine/musl) and the udpxy-rust image, record every case in
# app-cases/ from the C binary and replay it against the Rust binary, then run
# a container smoke test (status page + one multicast stream).
#
# Usage (from rust/): [ARCHES="arm64 arm/v7"] docker/docker-parity.sh [rust-image] [c-image]
# Extra build flags (e.g. proxies): DOCKER_BUILD_FLAGS="--network host" …
# Needs: docker, cargo, python3, curl, multicast on lo, root (installs the musl
# loader to /lib so the C binary runs on the host).
set -eu
RUST_IMG=${1:-udpxy-rust:test}
C_IMG=${2:-udpxy-c:test}
HERE=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"; docker rm -f udpxy-rust-smoke >/dev/null 2>&1 || true' EXIT

echo "== build images"
docker build -q ${DOCKER_BUILD_FLAGS:-} -t "$RUST_IMG" "$HERE" >/dev/null
docker build -q ${DOCKER_BUILD_FLAGS:-} -t "$C_IMG" -f "$HERE/docker/c-original.Dockerfile" "$HERE/.." >/dev/null

echo "== extract binaries"
for img in "$RUST_IMG" "$C_IMG"; do
  id=$(docker create "$img")
  docker cp "$id:/usr/local/bin/udpxy" "$WORK/$(echo "$img" | tr ':/' '__')"
  docker rm "$id" >/dev/null
done
id=$(docker create "$C_IMG")
docker cp -L "$id:/lib/ld-musl-$(uname -m).so.1" "$WORK/ld-musl"
docker rm "$id" >/dev/null
LOADER="/lib/ld-musl-$(uname -m).so.1"
if [ ! -e "$LOADER" ]; then
  if [ "$(id -u)" = 0 ]; then cp "$WORK/ld-musl" "$LOADER"; else sudo cp "$WORK/ld-musl" "$LOADER"; fi
fi
RUST_BIN="$WORK/$(echo "$RUST_IMG" | tr ':/' '__')"
C_BIN="$WORK/$(echo "$C_IMG" | tr ':/' '__')"

echo "== parity: record with C (musl), replay with Rust (musl)"
cp -r "$HERE/app-cases" "$WORK/cases"
cd "$HERE"
cargo build -q --release -p udpxy-parity
./target/release/parity record --bin "$C_BIN" --cases "$WORK/cases" | tail -n 1
L="--env UDPXY_COMPAT=legacy"
./target/release/parity replay --bin "$RUST_BIN" --cases "$WORK/cases" --overrides "$HERE/optimized-cases" $L | grep -v '^ok'
echo "== hardening and optimized cases (Rust, legacy mode)"
./target/release/parity replay --bin "$RUST_BIN" --cases "$HERE/hardening-cases" $L | grep -v '^ok'
./target/release/parity replay --bin "$RUST_BIN" --cases "$HERE/optimized-cases" $L | grep -v '^ok'
echo "== modern cases (default mode; CLI cases skipped: getopt texts are glibc)"
for part in /http/ /stream/ /rec/ /clients/; do
  ./target/release/parity replay --bin "$RUST_BIN" --cases "$HERE/modern-cases" --case "$part" | grep -v '^ok'
done

# Optional: replay the ARM builds of the image under QEMU user emulation
# (needs binfmt handlers, e.g. docker/setup-qemu-action), e.g. ARCHES="arm64 arm/v7".
for p in ${ARCHES:-}; do
  out="$WORK/out-$(echo "$p" | tr '/' '_')"
  docker buildx build -q ${DOCKER_BUILD_FLAGS:-} --platform "linux/$p" -o "type=local,dest=$out" "$HERE" >/dev/null
  echo "== parity linux/$p (QEMU): replay with Rust"
  ./target/release/parity replay --bin "$out/usr/local/bin/udpxy" --cases "$WORK/cases" --overrides "$HERE/optimized-cases" --env UDPXY_COMPAT=legacy | grep -v '^ok'
  ./target/release/parity replay --bin "$out/usr/local/bin/udpxy" --cases "$HERE/modern-cases" --case /stream/ | grep -v '^ok'
done

echo "== container smoke test"
# least privilege: non-root image user, read-only root fs, no capabilities
docker run -d --name udpxy-rust-smoke --network host \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e UDPXY_OPTS="-T -a 127.0.0.1 -p 4399 -m 127.0.0.1 -c 5" "$RUST_IMG" >/dev/null
sleep 1
curl -sf http://127.0.0.1:4399/status/ | grep -q "udpxy status"
docker exec udpxy-rust-smoke udpxy-healthcheck
[ "$(docker exec udpxy-rust-smoke id -u)" = 10001 ]
( curl -s --max-time 3 http://127.0.0.1:4399/udp/239.10.250.1:7250/ > "$WORK/stream.ts" || true ) &
sleep 0.5
python3 - <<'PY'
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton("127.0.0.1"))
pkt = b"\x47" + bytes(187)
for i in range(100):
    s.sendto(pkt * 7, ("239.10.250.1", 7250))
    time.sleep(0.005)
PY
wait
size=$(wc -c < "$WORK/stream.ts")
[ "$size" -eq 131600 ] || { echo "stream size $size != 131600"; exit 1; }
echo "smoke test ok: status page + 100 datagrams relayed ($size bytes), uid 10001, healthcheck"

echo "== privileged port as non-root (file capability)"
docker rm -f udpxy-rust-smoke >/dev/null
docker run -d --name udpxy-rust-smoke --network host \
  -e UDPXY_OPTS="-T -a 127.0.0.1 -p 81 -m 127.0.0.1" "$RUST_IMG" >/dev/null
sleep 1
curl -sf http://127.0.0.1:81/status/ | grep -q "udpxy status"
start=$(date +%s%N); docker stop udpxy-rust-smoke >/dev/null; ms=$(( ($(date +%s%N) - start) / 1000000 ))
[ "$ms" -lt 5000 ] || { echo "docker stop took $ms ms"; exit 1; }
echo "port 81 ok as uid 10001; docker stop in $ms ms"
