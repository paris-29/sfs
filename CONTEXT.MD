# SFS - Stellar File System

SFS is a blockchain-based decentralized storage system on Stellar.

Files are encrypted on the client. Small ones are kept on the ledger. Bigger ones are
split, stored by independent providers, and paid for through a Soroban contract that
makes providers prove, again and again, that they still have the data. SFS suggests
the cheapest place for each size. A website opens files with nothing but a link, or a
contract, file id and key.

## Goals

1. Store files so that no single party can read, change or lose them.
2. Pay only for storage that has been proven.
3. Recover everything from one Stellar key.
4. Keep on-chain cost as low as possible.
5. Stay neutral: no owner, no protocol fee, no token of its own.

Not goals for now: a mountable drive, hot storage or CDN speeds, proof of
replication, large files on chain.

## Stack

| Layer | Choice | Why |
|---|---|---|
| Chain | Stellar, protocol 30 | low fees, fast finality |
| Contract | Rust, `soroban-sdk` 30 | Stellar's native contract stack |
| Payment | any Stellar asset contract, XLM by default | fixed at deployment |
| Website | one HTML file, Rust as WebAssembly | keys never leave the browser |
| Website login | a signature by the Freighter wallet | file keys come from it, so there is no password to keep |
| Client and node | Rust 1.93, `tokio`, `axum`, `reqwest`, `clap` | one language, shared code |
| Encryption | XChaCha20-Poly1305, HKDF-SHA256 | fast without special hardware, simple nonces |
| Redundancy | Reed-Solomon (`reed-solomon-simd`) | survives losses with less space than copies |
| Proofs | SHA-256 Merkle trees, random challenges | cheap to check in Soroban |
| Local network | `stellar/quickstart` in Docker | tests against the real host |
| CI | GitHub Actions | lint, unit tests, full end-to-end run |

## Decisions

- **Only small files go on chain.** The ledger is the cheapest place up to about 4 KB
  after compression, and far too expensive beyond. The limit is not in the code: SFS
  asks for the prices. Files are contract data, not contract code as in EthFS on
  Ethereum, because on Stellar code is never cheaper. See
  [docs/OPTIONS.md](docs/OPTIONS.md).
- **Own providers stay own.** What was stored with `--on mine` is never repaired onto
  a stranger's machine, even if that means it stays degraded.
- **Stored pages are strangers.** The website runs them in a frame without an origin.
- **No proof of replication.** It would need sealing hardware like Filecoin's. SFS
  says openly that it proves possession, not redundancy.
- **The contract cannot be changed.** A bug means a new deployment. In return,
  nobody has to be trusted with the escrow.
- **Clients pick random deal ids.** A shared counter makes simultaneous
  transactions fail on Soroban.
- **Files are packed into one object per `put`.** Proof fees do not depend on size.

## Status

Works end to end on a local network with testnet's limits. Both contracts are on
testnet (see `deployments/testnet.json`), and small files can be kept there on chain.
Public nodes are coming soon: the code works, but nobody runs one yet. Not audited.

## Next

1. Public nodes on testnet, on different machines, and uploads to them from the website
2. Partial downloads, so that one file does not need the whole object
3. Payment for downloads
4. An external audit, before anything touches mainnet

## Where to look

[README](README.md) · [Options](docs/OPTIONS.md) ·
[Protocol](docs/PROTOCOL.md) ·
[Threat model](docs/THREAT_MODEL.md) · [Economics](docs/ECONOMICS.md) ·
[Testnet](docs/TESTNET.md) · [Contributing](CONTRIBUTING.md)
