# Running on testnet

There is no official SFS deployment yet, so the first step is your own. Testnet is
reset every few months, which deletes contracts, deals and balances. Do not keep
anything there that you need.

You need Rust 1.93, the `wasm32v1-none` target and
[stellar-cli](https://github.com/stellar/stellar-cli) 30 or newer.

## 1. Deploy the contract

```sh
stellar keys generate sfs-deployer --network testnet --fund
scripts/deploy.sh testnet sfs-deployer
export SFS_CONTRACT=C...   # printed by the script
```

The epoch is about an hour by default. `EPOCH_LEDGERS=17280` makes it a day,
which costs providers 24 times less in fees. It cannot be changed later.

The account that deploys gets no special rights.

## 2. Run providers

On each machine, with a separate key for each node:

```sh
cargo install --path crates/sfs-node
stellar keys generate node1 --network testnet --fund
(umask 077; stellar keys secret node1 > node.key)

sfs-node deposit 100
sfs-node run --endpoint https://node1.example.org --price 0.00001 --capacity-mib 10240
```

The node listens on port 7070 over plain HTTP. Put a reverse proxy with TLS in
front of it, and allow request bodies as large as the shards you want to take in.
`--endpoint` is the public URL. More options: `sfs-node run --help`.

A client that uses the default of 2 + 2 shards needs four nodes with different
addresses and endpoints.

## 3. Store something

```sh
cargo install --path crates/sfs-cli
sfs init
curl "https://friendbot.stellar.org/?addr=G..."   # the address printed by init

sfs providers
sfs put ~/Documents/notes --epochs 48
sfs push
sfs status
```

`sfs init` prints where the key file is. **Back it up.** With it and nothing else,
`sfs init --secret-file <file>` followed by `sfs pull` brings everything back on
another machine.
