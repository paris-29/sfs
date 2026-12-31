#!/usr/bin/env bash
# Builds the contracts and deploys them: one for deals with providers, and the
# shelf, for files on chain.
#
#   scripts/deploy.sh <network> <source>
#
# <network> is a network known to stellar-cli, e.g. testnet.
# <source>  is a stellar-cli identity with some XLM. For a new one on testnet:
#             stellar keys generate sfs-deployer --network testnet --fund
#
# These are fixed for good once deployed:
#   EPOCH_LEDGERS  ledgers per epoch (default 720, about an hour; 17280 is a day)
#   SAMPLES        leaves per proof (default 4)
#   TOKEN          payment token contract (default: native XLM)
set -euo pipefail
cd "$(dirname "$0")/.."

[ $# = 2 ] || { sed -n '2,15s/^# \{0,1\}//p' "$0"; exit 2; }
network=$1 source=$2
STELLAR=${STELLAR:-stellar}
if [ "$network" = mainnet ] && [ "${I_KNOW_THIS_IS_UNAUDITED:-}" != yes ]; then
  echo "SFS has not been audited. Do not put real money into it." >&2
  exit 1
fi

# Before the file below is written, as that counts as a change.
commit=$(git rev-parse HEAD)$(git diff --quiet HEAD || echo -dirty)
(cd contracts && "$STELLAR" contract build)
wasm=contracts/target/wasm32v1-none/release/sfs_contract.wasm
token=${TOKEN:-$("$STELLAR" contract id asset --asset native --network "$network")}
id=$("$STELLAR" contract deploy --wasm "$wasm" --source "$source" --network "$network" -- \
  --token "$token" --epoch_ledgers "${EPOCH_LEDGERS:-720}" --samples "${SAMPLES:-4}" | tail -1)

shelf_wasm=contracts/target/wasm32v1-none/release/sfs_shelf.wasm
shelf=$("$STELLAR" contract deploy --wasm "$shelf_wasm" --source "$source" --network "$network" | tail -1)

# Rent of the contracts themselves, as far ahead as the network allows. Otherwise it
# is added to what the first users pay, and is more than the price of their files.
for one in "$id" "$shelf"; do
  "$STELLAR" contract extend --id "$one" --ledgers-to-extend "${PREPAY:-3000000}" \
    --durability persistent --source "$source" --network "$network" >/dev/null
done
for one in "$wasm" "$shelf_wasm"; do
  "$STELLAR" contract extend --wasm "$one" --ledgers-to-extend "${PREPAY:-3000000}" \
    --durability persistent --source "$source" --network "$network" >/dev/null
done

# Files stay in the contract that they were stored in, so the website looks there too.
older=$(node -e '
  const fs = require("fs"), file = process.argv[1];
  const now = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : null;
  const all = now ? [{ deals: now.contract, shelf: now.shelf }, ...(now.older ?? [])] : [];
  console.log(JSON.stringify(all));' "deployments/$network.json")

mkdir -p deployments
cat >"deployments/$network.json" <<JSON
{
  "contract": "$id",
  "token": "$token",
  "epoch_ledgers": ${EPOCH_LEDGERS:-720},
  "samples": ${SAMPLES:-4},
  "wasm_sha256": "$(sha256sum "$wasm" | cut -d' ' -f1)",
  "shelf": "$shelf",
  "shelf_wasm_sha256": "$(sha256sum "$shelf_wasm" | cut -d' ' -f1)",
  "commit": "$commit",
  "older": $older
}
JSON
echo "deployed $id and $shelf"
echo "export SFS_CONTRACT=$id SFS_SHELF=$shelf"
