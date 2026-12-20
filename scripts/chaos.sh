#!/usr/bin/env bash
# Sends files between two CLI copies over a bad loopback network and checks
# that every byte arrives: packet loss, delay and reordering (Linux `tc
# netem`), a transfer that breaks halfway and resumes, and a folder of many
# small files.
#
#   cargo build --release -p onedrop-cli
#   scripts/chaos.sh                 # Linux: needs sudo for tc
#   NETEM=0 scripts/chaos.sh         # any system: the same checks, no netem
#
# ONEDROP_BIN picks the binary (default: target/release/onedrop).

set -euo pipefail

BIN=${ONEDROP_BIN:-target/release/onedrop}
NETEM=${NETEM:-1}
PORT=${PORT:-47830}
WORK=$(mktemp -d)
RX_PID=

cleanup() {
  if [ "$NETEM" = 1 ]; then sudo tc qdisc del dev lo root 2>/dev/null || true; fi
  if [ -n "$RX_PID" ]; then
    kill "$RX_PID" 2>/dev/null || true
    wait "$RX_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

step() { printf '\n== %s\n' "$*"; }

# Random bytes, so nothing compresses or repeats.
random_file() { head -c "$2" /dev/urandom > "$1"; }

mkdir -p "$WORK/out/many/deep/er" "$WORK/in"
random_file "$WORK/out/big.bin" $((48 * 1024 * 1024))
random_file "$WORK/out/resume.bin" $((24 * 1024 * 1024))
for i in $(seq 1 300); do
  random_file "$WORK/out/many/f$i.txt" $((RANDOM % 5000))
done
for i in $(seq 1 50); do
  random_file "$WORK/out/many/deep/er/g$i.bin" $((RANDOM * 4))
done
: > "$WORK/out/many/empty.txt"

if [ "$NETEM" = 1 ]; then
  step "Loopback: 5% loss, 15 ms ± 5 ms delay, 10% reordered"
  sudo tc qdisc add dev lo root netem loss 5% delay 15ms 5ms reorder 10% 50%
fi

rx() { ONEDROP_CONFIG_DIR="$WORK/rx-id" ONEDROP_NAME="Chaos Receiver" "$BIN" "$@"; }
tx() { ONEDROP_CONFIG_DIR="$WORK/tx-id" ONEDROP_NAME="Chaos Sender" "$BIN" "$@"; }

FP=$(rx id | awk '/^Fingerprint/ { print $2 }')
# `exec`, so RX_PID is the receiver itself and stopping it ends it.
(ONEDROP_CONFIG_DIR="$WORK/rx-id" ONEDROP_NAME="Chaos Receiver" \
  exec "$BIN" receive --dir "$WORK/in" --port "$PORT" --yes --no-mdns) &
RX_PID=$!
sleep 1

send() { tx send "$@" --to "127.0.0.1:$PORT" --fp "$FP"; }

step "A 48 MB file"
time send "$WORK/out/big.bin"
cmp "$WORK/out/big.bin" "$WORK/in/big.bin"

step "A 24 MB file that breaks after 2 chunks, then resumes"
if send "$WORK/out/resume.bin" --abort-after-chunks 2; then
  echo "the broken send should have failed" >&2
  exit 1
fi
[ ! -e "$WORK/in/resume.bin" ] || { echo "a half file was shown as finished" >&2; exit 1; }
send "$WORK/out/resume.bin"
cmp "$WORK/out/resume.bin" "$WORK/in/resume.bin"

step "A folder of 351 small files"
send "$WORK/out/many"
diff -r "$WORK/out/many" "$WORK/in/many"

step "Text"
send --text "chaos text ✓" > /dev/null

printf '\nAll checks passed.\n'
