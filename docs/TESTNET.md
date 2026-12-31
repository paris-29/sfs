# Running on testnet

Two contracts are deployed (details in
[`deployments/testnet.json`](../deployments/testnet.json)):

- deals with providers:
  [`CDW6VR5KBCQGQCIYMUQ6EO4YOESMFXHO7OUA3YOS344RREYXMRB4BUVT`](https://stellar.expert/explorer/testnet/contract/CDW6VR5KBCQGQCIYMUQ6EO4YOESMFXHO7OUA3YOS344RREYXMRB4BUVT)
- the shelf, for files on chain:
  [`CC7LGMCZZJFYHFESFKEW7CG76QC5AQXSY72BXYWRACN6PWFQ2KUEA3MC`](https://stellar.expert/explorer/testnet/contract/CC7LGMCZZJFYHFESFKEW7CG76QC5AQXSY72BXYWRACN6PWFQ2KUEA3MC)

Small files can go on chain right away. Public nodes, for bigger ones, are coming soon:
nobody runs one yet, so until then you need to run your own.

Testnet is reset every few months, which deletes contracts, deals and balances. Do
not keep anything there that you need.

You need Rust 1.93, the `wasm32v1-none` target and
[stellar-cli](https://github.com/stellar/stellar-cli) 30 or newer.

## 1. Choose the contracts

To use the existing ones:

```sh
export SFS_CONTRACT=CDW6VR5KBCQGQCIYMUQ6EO4YOESMFXHO7OUA3YOS344RREYXMRB4BUVT
export SFS_SHELF=CC7LGMCZZJFYHFESFKEW7CG76QC5AQXSY72BXYWRACN6PWFQ2KUEA3MC
```

Or deploy your own:

```sh
stellar keys generate sfs-deployer --network testnet --fund
scripts/deploy.sh testnet sfs-deployer
export SFS_CONTRACT=C... SFS_SHELF=C...   # printed by the script
```

The epoch is about an hour by default. `EPOCH_LEDGERS=17280` makes it a day,
which costs providers 24 times less in fees. It cannot be changed later.

The account that deploys gets no special rights.

Deploying costs about 115 XLM, nearly all of it rent for the contracts for half a year. Set
`PREPAY`, in ledgers of five seconds, to pay for less. `deployments/testnet.json` also
lists the contracts that were replaced, as files stay where they were stored.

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
front of it, and allow request bodies as large as the shards you want to take in. The website can only
read from nodes with `https`.
`--endpoint` is the public URL. More options: `sfs-node run --help`.

A client that uses the default of 2 + 2 shards needs four nodes with different
addresses and endpoints.

## 3. Store something

```sh
cargo install --path crates/sfs-cli
sfs init
curl "https://friendbot.stellar.org/?addr=G..."   # the address printed by init

sfs providers
sfs quote ~/Documents/notes --epochs 48
sfs put ~/Documents/notes --epochs 48
sfs push
sfs status
sfs tend      # leave this running to repair and renew
```

`sfs init` prints where the key file is. **Back it up.** With it and nothing else,
`sfs init --secret-file <file>` followed by `sfs pull` brings everything back on
another machine.
