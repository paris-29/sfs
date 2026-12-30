# SFS - Stellar File System

SFS is a blockchain-based decentralized storage system on Stellar.

Files are encrypted and split on the client, stored by independent providers, and
paid for through a Soroban contract that makes providers prove, again and again,
that they still have the data. Stellar holds the money and the proofs, never the
files.

## Goals

1. Store files so that no single party can read, change or lose them.
2. Pay only for storage that has been proven.
3. Recover everything from one Stellar key.
4. Keep on-chain cost as low as possible.
5. Stay neutral: no owner, no protocol fee, no token of its own.

Not goals for now: a mountable drive, hot storage or CDN speeds, proof of
replication, storing file contents on chain.

## Stack

| Layer | Choice | Why |
|---|---|---|
| Chain | Stellar, protocol 30 | low fees, fast finality |
| Contract | Rust, `soroban-sdk` 30 | Stellar's native contract stack |
| Payment | any Stellar asset contract, XLM by default | fixed at deployment |
| Client and node | Rust 1.93, `tokio`, `axum`, `reqwest`, `clap` | one language, shared code |
| Encryption | XChaCha20-Poly1305, HKDF-SHA256 | fast without special hardware, simple nonces |
| Redundancy | Reed-Solomon (`reed-solomon-simd`) | survives losses with less space than copies |
| Proofs | SHA-256 Merkle trees, random challenges | cheap to check in Soroban |
| Local network | `stellar/quickstart` in Docker | tests against the real host |
| CI | GitHub Actions | lint, unit tests, full end-to-end run |

## Decisions

- **Files stay off chain.** Unlike the Ethereum File System (EthFS), which stores
  contents in contract code. That is fine for a few kilobytes and far too expensive
  beyond. What SFS shares with it is content addressing and files anyone can be
  given access to.
- **No proof of replication.** It would need sealing hardware like Filecoin's. SFS
  says openly that it proves possession, not redundancy.
- **The contract cannot be changed.** A bug means a new deployment. In return,
  nobody has to be trusted with the escrow.
- **Clients pick random deal ids.** A shared counter makes simultaneous
  transactions fail on Soroban.
- **Files are packed into one object per `put`.** Proof fees do not depend on size.

## Status

Works end to end on a local network with testnet's limits. The contract is on
testnet (see `deployments/testnet.json`), but no public providers run yet. Not
audited.

## Next

1. Public testnet providers on different machines
2. Automatic renewal and repair in the background
3. Partial downloads, so that one file does not need the whole object
4. Payment for downloads
5. An external audit, before anything touches mainnet

## Where to look

[README](README.md) · [Protocol](docs/PROTOCOL.md) ·
[Threat model](docs/THREAT_MODEL.md) · [Economics](docs/ECONOMICS.md) ·
[Testnet](docs/TESTNET.md) · [Contributing](CONTRIBUTING.md)
