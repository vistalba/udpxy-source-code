#!/bin/sh
# Interactive guide for switching a running udpxy container to udpxy-rust.
# Only prints and asks; every command that changes something needs a "y".
set -eu

ask() { printf '%s [y/N] ' "$1"; read -r a; [ "$a" = y ] || [ "$a" = Y ]; }
run() { echo "+ $*"; if ask "run this?"; then sh -c "$*"; else echo "skipped"; fi; }

echo "udpxy -> udpxy-rust cutover"
echo
printf 'Name of the current udpxy container [udpxy]: '; read -r NAME; NAME=${NAME:-udpxy}
printf 'New image [ghcr.io/vistalba/udpxy-rust:latest]: '; read -r IMG
IMG=${IMG:-ghcr.io/vistalba/udpxy-rust:latest}

OPTS=$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$NAME" 2>/dev/null | sed -n 's/^UDPXY_OPTS=//p')
NET=$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$NAME" 2>/dev/null || echo host)
echo "Current UDPXY_OPTS: ${OPTS:-<not found>}"
echo "Current network:    $NET"
case " $OPTS " in *" -T "*|*"-T"*) ;; *) echo "WARNING: -T missing in UDPXY_OPTS; the container would exit after daemonizing." ;; esac
PORT=$(echo "$OPTS" | sed -n 's/.*-p *\([0-9]*\).*/\1/p')

echo
echo "1. Pull the new image"
run "docker pull $IMG"

echo "2. Note the current status page (for comparison)"
[ -n "$PORT" ] && run "curl -s http://127.0.0.1:$PORT/status/ | sed -n 's/.*<td>\\([0-9.:]*\\)<\\/td>.*/\\1/p'"

echo "3. Stop and rename the old container (kept for rollback)"
run "docker stop $NAME && docker rename $NAME ${NAME}-c-backup"

echo "4. Start udpxy-rust with the same options"
run "docker run -d --name $NAME --restart unless-stopped --network $NET -e UDPXY_OPTS='$OPTS' $IMG"

echo "5. Check: status page and a channel in your player"
[ -n "$PORT" ] && run "curl -s http://127.0.0.1:$PORT/status/ | grep -c 'udpxy status'"

echo
echo "Rollback: docker rm -f $NAME && docker rename ${NAME}-c-backup $NAME && docker start $NAME"
echo "When satisfied: docker rm ${NAME}-c-backup"
