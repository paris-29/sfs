#!/usr/bin/env bash
# End-to-end test on a private network: store, prove, lose nodes, repair,
# recover from the key alone, get paid. Takes about three minutes.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUST_LOG=${RUST_LOG:-info,sfs_chain=debug}
export SFS_DEV_DIR=${SFS_DEV_DIR:-$PWD/.sfs/e2e} SFS_DEV_PORT=${SFS_DEV_PORT:-8124} SFS_DEV_NODE_PORT=${SFS_DEV_NODE_PORT:-7200}
source scripts/devnet.sh

T=$DEV/test
finish() {
  local code=$?
  if [ $code -ne 0 ]; then
    echo "FAILED. Last node messages:" >&2
    tail -n 8 "$DEV"/node*/log >&2 || true
  fi
  if [ -z "${KEEP:-}" ]; then down; fi
  exit $code
}
trap finish EXIT

step() { printf '\n== %s (%ss)\n' "$1" "$SECONDS"; }
fail() { echo "$1" >&2; exit 1; }
alice() { target/debug/sfs --home "$T/alice" "$@" 2> >(tee -a "$DEV/alice.log" | grep -v DEBUG >&2); }
stop_node() { kill "$(cat "$DEV/node$1/pid")"; }
proofs() { cat "$DEV"/node*/log | sed -n 's/.*proven \([0-9]*\) deals.*/\1/p' | awk '{n+=$1} END {print n+0}'; }
same() { diff -r "$1" "$2" || fail "$1 and $2 differ"; }

step "starting network, contract and 6 nodes"
up 6
mkdir -p "$T/data/sub"
printf 'hello stellar\n' >"$T/data/hello.txt"
: >"$T/data/empty"
head -c 3000000 /dev/urandom >"$T/data/sub/random.bin"
printf '#!/bin/sh\necho hi\n' >"$T/data/run.sh"
chmod +x "$T/data/run.sh"

step "setting up a client"
alice init | tee "$T/init"
fund "$(awk '/^address/ {print $2}' "$T/init")" >/dev/null
alice providers
[ "$(alice providers | wc -l)" = 6 ] || fail "expected 6 providers"

step "storing and restoring"
alice put "$T/data" --epochs 100 --max-missed 1
alice get data "$T/out1"
same "$T/data" "$T/out1/data"
[ -x "$T/out1/data/run.sh" ] || fail "lost the executable bit"
if alice get data "$T/out1" 2>/dev/null; then fail "overwrote files without --force"; fi
if grep -rqa 'hello stellar' "$DEV"/node*/data; then fail "a node holds plaintext"; fi

step "recovering on a new machine from the key alone"
alice push --epochs 100
(umask 077 && cp "$T/alice/secret" "$T/secret")
target/debug/sfs --home "$T/bob" init --secret-file "$T/secret" >/dev/null
target/debug/sfs --home "$T/bob" pull
target/debug/sfs --home "$T/bob" get data/sub/random.bin "$T/out2"
cmp "$T/data/sub/random.bin" "$T/out2/random.bin"

step "waiting for proofs of possession"
enough_proofs() { [ "$(proofs)" -ge 12 ]; }
wait_for 120 "12 proofs" enough_proofs
echo "$(proofs) proofs accepted"
if grep -h 'cannot prove' "$DEV"/node*/log; then fail "a proof failed"; fi
alice status

step "sharing by link"
link=$(alice share data)
target/debug/sfs --home "$T/carol" init >/dev/null
target/debug/sfs --home "$T/carol" fetch "$link" "$T/out5"
same "$T/data" "$T/out5/data"
if alice share data/hello.txt 2>/dev/null; then fail "shared the key of other files"; fi

step "renewing"
alice renew --within 200 --epochs 120 --max-missed 1 | tee "$T/renew"
grep -q 'renewed 4 deals' "$T/renew" || fail "expected 4 renewals"
alice get data "$T/out6"
same "$T/data" "$T/out6/data"

step "losing two of four shards"
# The cheapest four hold the data. One goes offline, one loses its disk.
stop_node 1
rm -rf "$DEV"/node2/data/shards/*
alice get data "$T/out3"
same "$T/data" "$T/out3/data"
alice status | tee "$T/status"
grep -q 'degraded' "$T/status" || fail "the loss went unnoticed"

step "repairing"
alice repair --epochs 100
stop_node 3
stop_node 4
alice get data "$T/out4"
same "$T/data" "$T/out4/data"

step "failed deals compensate the client"
refunded() { alice reclaim; ! alice account | grep -qE 'refunds +0$'; }
wait_for 90 "a refund" refunded
alice account

step "providers get paid"
paid() { grep -q 'collected earnings' "$DEV"/node*/log; }
wait_for 90 "a payout" paid

printf '\nall good after %ss\n' "$SECONDS"
