#!/bin/sh
# Real-client test matrix against udpxy (modern mode).
#
# A real H.264/AAC MPEG-TS stream is generated with ffmpeg and sent to two
# multicast groups on lo (plain TS and RTP/MPEG-TS). Then the clients the
# user runs (or their engines) play it through udpxy:
#   ffprobe / ffmpeg  — Jellyfin and Plex use ffmpeg-based engines
#   VLC (cvlc)        — VLC desktop and VLC for iOS use libVLC
#   curl              — HEAD probes (Plex, Infuse), AppleCoreMedia headers (iOS)
#   Chrome headless   — status page in a browser
#
# Usage (from rust/): docker/client-matrix.sh [image]   (default: local target/release/udpxy)
# Needs: ffmpeg, ffprobe, curl; optional: cvlc, google-chrome; multicast on lo.
set -u
IMG=${1:-}
PORT=4570
TS_GROUP=239.10.30.1:7300
RTP_GROUP=239.10.30.2:7301
BASE="http://127.0.0.1:$PORT"
WORK=$(mktemp -d)
FAIL=0
pids=""

cleanup() {
  for p in $pids; do kill "$p" 2>/dev/null; done
  [ -n "$IMG" ] && docker rm -f udpxy-client-matrix >/dev/null 2>&1
  rm -rf "$WORK"
}
trap cleanup EXIT

pass() { echo "PASS  $1"; }
fail() { echo "FAIL  $1"; FAIL=1; }
check() { name=$1; shift; if "$@" >"$WORK/out" 2>&1; then pass "$name"; else fail "$name"; sed 's/^/      /' "$WORK/out" | tail -5; fi; }

# --- udpxy ------------------------------------------------------------------
OPTS="-T -a 127.0.0.1 -p $PORT -m 127.0.0.1 -c 20"
if [ -n "$IMG" ]; then
  docker run -d --name udpxy-client-matrix --network host -e UDPXY_OPTS="$OPTS" "$IMG" >/dev/null || exit 1
else
  HERE=$(cd "$(dirname "$0")/.." && pwd)
  # shellcheck disable=SC2086
  "$HERE/target/release/udpxy" $OPTS & pids="$pids $!"
fi
sleep 1

# --- sources: real H.264 + AAC ------------------------------------------------
src() {
  ffmpeg -hide_banner -loglevel error -re \
    -f lavfi -i testsrc=size=640x360:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
    -c:v libx264 -preset ultrafast -tune zerolatency -g 25 -c:a aac -b:a 96k \
    -t 90 "$@" &
  pids="$pids $!"
}
src -f mpegts "udp://$TS_GROUP?localaddr=127.0.0.1&ttl=1&pkt_size=1316"
src -f rtp_mpegts "rtp://$RTP_GROUP?localaddr=127.0.0.1&ttl=1&pkt_size=1328"
sleep 2

has_av() { # file-or-url
  s=$(ffprobe -v error -rw_timeout 8000000 -show_entries stream=codec_name -of csv=p=0 "$@" 2>/dev/null | sort -u | tr '\n' ' ')
  echo "streams: $s"
  echo "$s" | grep -q h264 && echo "$s" | grep -q aac
}
min_size() { [ -f "$1" ] && [ "$(wc -c < "$1")" -ge "$2" ] || { echo "$1: $(wc -c < "$1" 2>/dev/null) bytes < $2"; return 1; }; }

# --- HTTP basics ----------------------------------------------------------------
check "status page: HTTP/1.1 200, Content-Length, HTML" sh -c \
  "curl -sS -D $WORK/h $BASE/status/ -o $WORK/b && grep -q '^HTTP/1.1 200' $WORK/h && grep -qi '^Content-Length:' $WORK/h && grep -q 'udpxy status' $WORK/b"
check "HEAD stream: 200, no body (Plex/Infuse probe)" sh -c \
  "curl -sS -I -A 'PlexMediaServer/1.41' $BASE/udp/$TS_GROUP/ | tee $WORK/h | grep -q '^HTTP/1.1 200' && grep -qi '^Connection: close' $WORK/h"
check "unknown path: 404" sh -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' $BASE/nope/)\" = 404 ]"
check "POST: 405" sh -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/status/)\" = 405 ]"

# --- engines ---------------------------------------------------------------------
check "ffprobe /udp/ (TS): h264 + aac" has_av "$BASE/udp/$TS_GROUP/"
check "ffprobe /rtp/ (RTP/TS): h264 + aac" has_av "$BASE/rtp/$RTP_GROUP/"
check "Jellyfin pattern: ffmpeg -user_agent -reconnect, copy 5 s" sh -c \
  "ffmpeg -hide_banner -loglevel error -user_agent 'Jellyfin-Server/10.10.3' -reconnect 1 -reconnect_streamed 1 \
     -i $BASE/udp/$TS_GROUP/ -t 5 -map 0 -c copy -f mpegts -y $WORK/jellyfin.ts && \
   ffprobe -v error -show_entries stream=codec_name -of csv=p=0 $WORK/jellyfin.ts | grep -q h264"
check "Plex pattern: HEAD, then ffmpeg GET, decode 3 s" sh -c \
  "curl -sfI -A 'PlexMediaServer/1.41.3' $BASE/udp/$TS_GROUP/ >/dev/null && \
   ffmpeg -hide_banner -loglevel error -user_agent 'PlexMediaServer/1.41.3' -i $BASE/udp/$TS_GROUP/ -t 3 -f null -"
check "iOS AppleCoreMedia headers (Range: bytes=0-1): 200 + stream data" sh -c \
  "curl -sS --max-time 4 -o $WORK/ios.ts -D $WORK/ih \
     -H 'X-Playback-Session-Id: 0F8C5E1A-2B3C-4D5E-8F90-1234567890AB' -H 'Range: bytes=0-1' \
     -H 'Accept-Encoding: identity' -A 'AppleCoreMedia/1.0.0.22A3354 (iPhone; U; CPU OS 18_0 like Mac OS X; en_us)' \
     $BASE/udp/$TS_GROUP/; grep -q '^HTTP/1.1 200' $WORK/ih && [ \$(wc -c < $WORK/ios.ts) -ge 100000 ]"
check "iOS file is playable TS" has_av "$WORK/ios.ts"

if command -v cvlc >/dev/null 2>&1; then
  RUNAS=""
  [ "$(id -u)" = 0 ] && RUNAS="runuser -u nobody --" && chmod 777 "$WORK"
  check "VLC (libVLC, as in VLC for iOS): record 6 s, h264 + aac" sh -c \
    "$RUNAS cvlc -q --intf dummy --run-time=6 --http-user-agent 'VLC/3.0.21 LibVLC/3.0.21' $BASE/udp/$TS_GROUP/ \
       --sout '#std{access=file,mux=ts,dst=$WORK/vlc.ts}' vlc://quit >/dev/null 2>&1; true"
  check "VLC output playable" has_av "$WORK/vlc.ts"
  check "VLC via /rtp/" sh -c \
    "$RUNAS cvlc -q --intf dummy --run-time=5 $BASE/rtp/$RTP_GROUP/ \
       --sout '#std{access=file,mux=ts,dst=$WORK/vlc-rtp.ts}' vlc://quit >/dev/null 2>&1; true"
  check "VLC /rtp/ output playable" has_av "$WORK/vlc-rtp.ts"
else
  echo "SKIP  VLC (cvlc not installed)"
fi

CHROME=$(command -v google-chrome || command -v chromium || true)
if [ -n "$CHROME" ]; then
  check "browser renders status page" sh -c \
    "'$CHROME' --headless=new --no-sandbox --disable-gpu --dump-dom $BASE/status/ 2>/dev/null | grep -q 'udpxy status'"
else
  echo "SKIP  browser (no chrome)"
fi

check "status lists no leftover clients" sh -c "sleep 7; curl -s $BASE/status/ | grep -q '<td>0</td>'"

[ "$FAIL" = 0 ] && echo "client matrix: all passed" || echo "client matrix: FAILURES"
exit "$FAIL"
