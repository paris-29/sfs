#!/usr/bin/env bash
# A complete SFS network on this machine: a private Stellar network in Docker,
# the contracts, and a few storage nodes. Meant for development and tests.
#
#   scripts/devnet.sh up [nodes]   start everything (default: 6 nodes)
#   scripts/devnet.sh down         stop it and delete its data
#
# Needs docker, curl, cargo and stellar-cli 30 or newer ($STELLAR to override).
set -euo pipefail
cd "$(dirname "$0")/.."

STELLAR=${STELLAR:-stellar}
DEV=${SFS_DEV_DIR:-$PWD/.sfs/devnet}
PORT=${SFS_DEV_PORT:-8123}
NODE_PORT=${SFS_DEV_NODE_PORT:-7100}
EPOCH_LEDGERS=${SFS_DEV_EPOCH_LEDGERS:-20}
SAMPLES=${SFS_DEV_SAMPLES:-4}
CONTAINER=sfs-devnet-$PORT
export SFS_RPC=http://127.0.0.1:$PORT/rpc
export SFS_PASSPHRASE='Standalone Network ; February 2017'

stellar_() { "$STELLAR" --config-dir "$DEV/stellar" "$@"; }

wait_for() { # seconds, description, command...
  local deadline=$((SECONDS + $1)) what=$2
  shift 2
  until "$@" >/dev/null 2>&1; do
    ((SECONDS < deadline)) || { echo "timed out: $what" >&2; exit 1; }
    sleep 1
  done
}

fund() { curl -fsS "http://127.0.0.1:$PORT/friendbot?addr=$1"; }

start_node() {
  local i=$1 dir=$DEV/node$1 port=$((NODE_PORT + $1))
  SFS_SECRET_FILE=$dir/key RUST_LOG=${RUST_LOG:-info,sfs_chain=debug} \
    target/debug/sfs-node run --data "$dir/data" --listen "127.0.0.1:$port" \
    --endpoint "http://127.0.0.1:$port" --price "0.00$i" --capacity-mib 1024 \
    --poll-seconds 1 --settle-every 3 >>"$dir/log" 2>&1 &
  echo $! >"$dir/pid"
}

new_key() { # writes a funded secret key to $1
  local name
  name=$(basename "$(dirname "$1")")
  stellar_ keys generate "$name" >/dev/null 2>&1
  (umask 077 && stellar_ keys secret "$name" 2>/dev/null >"$1")
  wait_for 60 "funding $name" fund "$(stellar_ keys address "$name" 2>/dev/null)"
}

up() {
  local nodes=${1:-6}
  [ ! -e "$DEV" ] || { echo "$DEV exists, run '$0 down' first" >&2; exit 1; }
  mkdir -p "$DEV/deployer"
  cargo build -q --workspace
  (cd contracts && "$STELLAR" contract build >"$DEV/build.log" 2>&1) || { cat "$DEV/build.log"; exit 1; }

  docker run -d --name "$CONTAINER" -p "127.0.0.1:$PORT:8000" \
    stellar/quickstart:latest --local --limits testnet >/dev/null
  # Friendbot comes up last. Any valid address will do to probe it.
  wait_for 120 "the Stellar network" sh -c \
    "curl -s 'http://127.0.0.1:$PORT/friendbot?addr=GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7' | grep -qE 'hash|already'"

  new_key "$DEV/deployer/key"
  local net=(--rpc-url "$SFS_RPC" --network-passphrase "$SFS_PASSPHRASE" --source deployer)
  stellar_ contract asset deploy --asset native "${net[@]}" >/dev/null 2>&1 || true
  local token
  token=$(stellar_ contract id asset --asset native --rpc-url "$SFS_RPC" --network-passphrase "$SFS_PASSPHRASE" 2>/dev/null)
  SFS_CONTRACT=$(stellar_ contract deploy "${net[@]}" \
    --wasm contracts/target/wasm32v1-none/release/sfs_contract.wasm -- \
    --token "$token" --epoch_ledgers "$EPOCH_LEDGERS" --samples "$SAMPLES" 2>"$DEV/deploy.log" | tail -1) ||
    { cat "$DEV/deploy.log"; exit 1; }
  export SFS_CONTRACT
  SFS_SHELF=$(stellar_ contract deploy "${net[@]}" \
    --wasm contracts/target/wasm32v1-none/release/sfs_shelf.wasm 2>"$DEV/deploy.log" | tail -1) ||
    { cat "$DEV/deploy.log"; exit 1; }
  export SFS_SHELF

  local pids=()
  for i in $(seq 1 "$nodes"); do
    (
      mkdir -p "$DEV/node$i"
      new_key "$DEV/node$i/key"
      SFS_SECRET_FILE=$DEV/node$i/key target/debug/sfs-node deposit 100 >/dev/null
    ) &
    pids+=($!)
  done
  for pid in "${pids[@]}"; do wait "$pid"; done
  for i in $(seq 1 "$nodes"); do start_node "$i"; done
  for i in $(seq 1 "$nodes"); do
    wait_for 60 "node $i" grep -q "node is running" "$DEV/node$i/log"
  done

  cat >"$DEV/env" <<ENV
export SFS_RPC='$SFS_RPC'
export SFS_PASSPHRASE='$SFS_PASSPHRASE'
export SFS_CONTRACT='$SFS_CONTRACT'
export SFS_SHELF='$SFS_SHELF'
export SFS_FRIENDBOT='http://127.0.0.1:$PORT/friendbot'
ENV
  echo "ready. Load the settings with: source $DEV/env"
}

down() {
  local f
  for f in "$DEV"/node*/pid; do
    [ -e "$f" ] || continue
    # Only stop it if the id still belongs to one of our nodes.
    if [ "$(ps -o comm= -p "$(cat "$f")" 2>/dev/null)" = sfs-node ]; then kill "$(cat "$f")"; fi
  done
  docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
  rm -rf "$DEV"
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  case ${1:-} in
    up) up "${2:-6}" ;;
    down) down ;;
    *) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2 ;;
  esac
fi
