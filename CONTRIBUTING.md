# Contributing

## Setup

- Rust 1.93 or newer with the `wasm32v1-none` target
- [stellar-cli](https://github.com/stellar/stellar-cli) 30 or newer
- Docker, for the local network
- For the site: Node 22 and the `wasm32-unknown-unknown` target. Its checks need Python with
  `playwright` and `cryptography`, and Chromium

## Checks

CI runs these, so run them before you open a pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

cd contracts
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cd ..

scripts/e2e.sh   # a private network with six nodes, takes a few minutes
```

After a change to the site, also run `site/check/browser.py` and `site/check/wallet.py`
against the local network. They open the site in Chromium, let hostile pages attack it,
and upload with a stand-in for the wallet.

`scripts/devnet.sh up` starts the same network and leaves it running for you to
play with.

## Things to know

- The contract is its own workspace, because it needs a different release profile.
- Contract doc comments end up in the Wasm, where everyone pays rent for them.
  Use `//` instead of `///` there.
- `merkle.rs` exists twice, in the contract and in `sfs-core`. They must agree.
  A shared test vector makes sure that they do.
- A change to the object format, the Merkle tree or the index needs a new version
  number and an update to [docs/PROTOCOL.md](docs/PROTOCOL.md).

By contributing you agree to license your work under MIT, and to follow the
[Code of Conduct](CODE_OF_CONDUCT.md).
