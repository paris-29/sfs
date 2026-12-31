# SFS: Stellar File System

Encrypted file storage on [Stellar](https://stellar.org): small files on the ledger
itself, bigger ones on independent machines that are paid through it and have to
prove that they still hold the data.

```console
$ sfs put ~/photos --epochs 90
stored 214 files (1893412771 bytes) in 4 shards, any 2 of which are enough
$ sfs push
published index version 1

# on a new machine, with nothing but the key
$ sfs init --secret-file key && sfs pull && sfs get photos
```

- **Three places.** On chain, with public providers, or with providers you chose.
  `sfs put` picks the cheapest for the size, and you can [pick another](docs/OPTIONS.md).
- **Private.** Files are encrypted before they leave your machine.
- **Redundant.** With providers, data is split so that any 2 of 4 providers can restore it. Both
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
sfs quote docs                      # what each place would cost
sfs put docs --epochs 100           # an epoch is only 20 seconds here
sfs status
sfs get docs restored
```

To open files in a browser, build the site. It is one HTML file, and it needs the
`wasm32-unknown-unknown` target and Node 22:

```sh
cargo build -p sfs-web --profile web --target wasm32-unknown-unknown --lib
node site/build.mjs
python3 -m http.server 8080 --bind 127.0.0.1 --directory site/dist

sfs put site/check/pages/hello
sfs share hello                     # paste this at http://127.0.0.1:8080
```

The site can also store files, up to 64 KB, with the [Freighter](https://www.freighter.app)
wallet. That works on testnet. If you load the settings of `scripts/devnet.sh` before
building, it works on the local network too.

`scripts/devnet.sh down` stops the network and deletes it.

`sfs put --on chain --temporary` costs half the rent or less, but the file is deleted when
the time ends. [Where files can live](docs/OPTIONS.md) has the details.

To use a real network, see [Running on testnet](docs/TESTNET.md).

## Commands

| | |
|---|---|
| `sfs quote` | show what each place would cost |
| `sfs put`, `get`, `ls`, `rm` | store, restore, list and forget files |
| `sfs push`, `pull` | publish the encrypted file index, or load it on another machine |
| `sfs share`, `fetch` | give others access with a link |
| `sfs status`, `repair`, `renew` | check shards, replace lost ones, extend deals |
| `sfs tend` | keep doing that by itself, and keep the published index alive |
| `sfs trust` | choose providers for `--on mine` |
| `sfs reclaim`, `withdraw` | collect refunds and compensation |

## How it works

| Part | |
|---|---|
| [`contracts/sfs`](contracts/sfs) | Soroban contract: escrow, collateral, challenges, proofs |
| [`contracts/shelf`](contracts/shelf) | Soroban contract that holds small files |
| [`crates/sfs-core`](crates/sfs-core) | encryption, erasure coding, Merkle trees, file index |
| [`crates/sfs-chain`](crates/sfs-chain) | typed client for the contract |
| [`crates/sfs-node`](crates/sfs-node) | storage provider daemon |
| [`crates/sfs-cli`](crates/sfs-cli) | the `sfs` command |
| [`crates/sfs-web`](crates/sfs-web), [`site`](site) | website that decrypts and shows files in the browser |

[Where files can live](docs/OPTIONS.md) ·
[Protocol](docs/PROTOCOL.md) ·
[Threat model](docs/THREAT_MODEL.md) ·
[Economics](docs/ECONOMICS.md) ·
[Contributing](CONTRIBUTING.md)

## License

[Apache-2.0](LICENSE)
