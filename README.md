# SFS: Stellar File System

Store small files on [Stellar](https://stellar.org) itself, encrypted in your browser, and
open them with a link.

**Try it on testnet: <https://sfs-reader-testnet.web.app>**. You need the
[Freighter](https://www.freighter.app) wallet, set to Testnet. Opening a link needs no wallet.

- **Private.** Files are encrypted before they leave your machine. The network only sees noise.
- **No password.** The key comes from your wallet. A link opens one upload and nothing else.
- **You choose how long.** One day to 180 days. At the end a file goes to sleep and can be
  woken, or gets deleted, which costs half the rent or less.
- **Small.** Up to 64 KB per upload on the website, after compression. A 1 KB file for 30
  days costs about 0.06 XLM on testnet, or 0.03 if it is deleted at the end.
- **Neutral.** The contracts have no owner, no fee and no upgrade path.

| Where files can live | |
|---|---|
| On chain | works today, on testnet |
| Public nodes, for bigger files | **coming soon** |

The code for public nodes is in this repository: the contract, the node and the client
work together on a [local network](#run-everything-yourself). What is missing are people who
run nodes, and support for them on the website.

> [!WARNING]
> SFS is experimental, has **not been audited**, and is meant for testnet. Please read
> what it [does not protect against](docs/THREAT_MODEL.md#what-does-not).

## Command line

The `sfs` command stores files on chain too, and finds them again on a new machine with
nothing but your key:

```console
$ sfs put notes --on chain
stored 3 files (5120 bytes) on chain
$ sfs push --on chain
published index version 1

# on a new machine
$ sfs init --secret-file key && sfs pull && sfs get notes
```

[Running on testnet](docs/TESTNET.md) has the settings.

## Run everything yourself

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

Load the settings of `scripts/devnet.sh` before building if you want to upload to the local
network. The animations use [GSAP](https://gsap.com), which has
[its own licence](https://gsap.com/standard-license). It is not in this repository: the build
downloads it, and works without it.

`scripts/devnet.sh down` stops the network and deletes it.

`sfs put --on chain --temporary` costs half the rent or less, but the file is deleted when
the time ends. [Where files can live](docs/OPTIONS.md) has the details.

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
| [`contracts/sfs`](contracts/sfs) | Soroban contract: lists of files, and deals with nodes: escrow, collateral, proofs |
| [`contracts/shelf`](contracts/shelf) | Soroban contract that holds small files |
| [`crates/sfs-core`](crates/sfs-core) | encryption, erasure coding, Merkle trees, file index |
| [`crates/sfs-chain`](crates/sfs-chain) | typed client for the contract |
| [`crates/sfs-node`](crates/sfs-node) | storage node, for the public nodes to come |
| [`crates/sfs-cli`](crates/sfs-cli) | the `sfs` command |
| [`crates/sfs-web`](crates/sfs-web), [`site`](site) | website that encrypts, stores and opens files in the browser |

[Where files can live](docs/OPTIONS.md) ·
[Protocol](docs/PROTOCOL.md) ·
[Threat model](docs/THREAT_MODEL.md) ·
[Economics](docs/ECONOMICS.md) ·
[Contributing](CONTRIBUTING.md)

## License

[MIT](LICENSE). Bug reports and pull requests are welcome, see
[Contributing](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).
Please report security problems [privately](SECURITY.md).
