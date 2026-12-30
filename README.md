# SFS: Stellar File System

Encrypted file storage on independent machines, with payment and proof of storage
on [Stellar](https://stellar.org).

```console
$ sfs put ~/photos --epochs 90
stored 214 files (1893412771 bytes) in 4 shards, any 2 of which are enough
$ sfs push
published index version 1

# on a new machine, with nothing but the key
$ sfs init --secret-file key && sfs pull && sfs get photos
```

- **Private.** Files are encrypted before they leave your machine.
- **Redundant.** Data is split so that any 2 of 4 providers can restore it. Both
  numbers are up to you.
- **Provable.** In every epoch, providers show the contract randomly chosen pieces
  of your data. Those who cannot are not paid, and lose collateral to you.
- **Recoverable.** Your Stellar key is enough to get everything back.
- **Neutral.** The contract has no owner, no fee and no upgrade path.

> [!WARNING]
> SFS is experimental, has **not been audited**, and is meant for testnet. Please read
> what it [does not protect against](docs/THREAT_MODEL.md#what-does-not).

## Try it

You need Docker, Rust 1.93 with the `wasm32v1-none` target, and
[stellar-cli](https://github.com/stellar/stellar-cli) 30 or newer. This starts a
private Stellar network and six storage nodes on your machine:

```sh
scripts/devnet.sh up
source .sfs/devnet/env
alias sfs='target/debug/sfs --home .sfs/me'

sfs init
curl "$SFS_FRIENDBOT?addr=G..."     # the address printed by init
sfs put docs
sfs status
sfs get docs restored

scripts/devnet.sh down
```

To use a real network, see [Running on testnet](docs/TESTNET.md).

## Commands

| | |
|---|---|
| `sfs put`, `get`, `ls`, `rm` | store, restore, list and forget files |
| `sfs push`, `pull` | publish the encrypted file index, or load it on another machine |
| `sfs share`, `fetch` | give others access with a link |
| `sfs status`, `repair`, `renew` | check shards, replace lost ones, extend deals |
| `sfs reclaim`, `withdraw` | collect refunds and compensation |

## How it works

| Part | |
|---|---|
| [`contracts/sfs`](contracts/sfs) | Soroban contract: escrow, collateral, challenges, proofs |
| [`crates/sfs-core`](crates/sfs-core) | encryption, erasure coding, Merkle trees, file index |
| [`crates/sfs-chain`](crates/sfs-chain) | typed client for the contract |
| [`crates/sfs-node`](crates/sfs-node) | storage provider daemon |
| [`crates/sfs-cli`](crates/sfs-cli) | the `sfs` command |

[Protocol](docs/PROTOCOL.md) ·
[Threat model](docs/THREAT_MODEL.md) ·
[Economics](docs/ECONOMICS.md) ·
[Contributing](CONTRIBUTING.md)

## License

[Apache-2.0](LICENSE)
