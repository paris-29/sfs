# Protocol

How SFS works, precisely enough to write another client or node.

## Overview

```text
 files ─► pack ─► encrypt ─► erasure code ─► n shards ─► n providers
                                               │
                              Merkle roots ────┴──► deals on Stellar
```

1. The client packs files into one byte stream, encrypts it and splits it into
   `n` shards, any `k` of which restore it.
2. In one transaction it offers one deal per shard, each to a different
   provider, and escrows the payment.
3. It uploads each shard. The provider checks it against the Merkle root in the
   deal, locks collateral and accepts.
4. In every epoch each provider proves that it still holds randomly chosen parts
   of the shard.
5. Settling pays for proven epochs, and refunds and compensates missed ones.

## Object format

| | |
|---|---|
| Block | 65,536 bytes: 65,520 bytes of plaintext and a 16-byte tag |
| Cipher | XChaCha20-Poly1305, one random 256-bit key per object |
| Nonce | block number, 64-bit little endian, then 16 zero bytes |
| Stripe | `k` consecutive blocks, plus `n - k` Reed-Solomon parity blocks |
| Shard `i` | block `i` of every stripe, in order |

The last segment is padded with zeros before encryption, and the last stripe is
filled up with encrypted zero blocks. There is always at least one stripe. The
true length is in the index, so providers learn the size only to within a stripe.

The parity code is the one of the
[`reed-solomon-simd`](https://crates.io/crates/reed-solomon-simd) crate
(Leopard-RS, GF(2¹⁶)).

## Merkle tree

- leaf: `sha256(0x00 ‖ 128 bytes)`
- node: `sha256(0x01 ‖ left ‖ right)`
- a node without a sibling at the end of a level moves up unchanged

A proof is the leaf followed by its siblings from bottom to top, without any
framing. The verifier knows the shape of the tree from the size in the deal.
`testdata/merkle96.txt` is a test vector: the root over 96 leaves, where leaf `i`
is `i` as 64-bit little endian followed by 120 bytes of `0x07`.

Clients make shard sizes a multiple of 64 KiB. Nodes refuse shards that are not a
multiple of 4 KiB.

## Epochs and challenges

Time is counted in epochs of a fixed number of ledgers, starting with the ledger
in which the contract was deployed.

The first `poke` in an epoch fixes its seed:
`sha256(previous seed ‖ 32 bytes from the host's PRNG ‖ epoch as u32 BE)`.

Challenge `i` for a deal is leaf number
`u64_be(sha256(seed ‖ deal id as u64 BE ‖ i as u32 BE)[0..8]) mod leaves`.
Because the id is included, two providers that hold the same shard cannot use
each other's proofs.

## Life of a deal

```text
            cancel (client)
 Pending ─────────────────────► Cancelled
    │ accept (provider)
    ▼
  Active ──── all epochs over ─► Completed
    └──── more than max_missed ► Failed
```

- The first proof is due in the epoch after acceptance.
- `settle` can be called by anyone, at any time, as often as they like. The final
  outcome does not depend on when or how often it is called.
- A proven epoch pays the provider `price`.
- A missed epoch refunds `price` to the client, and moves
  `collateral / (max_missed + 1)` from the provider to the client.
- When a deal fails, the client gets the rest of the payment and all of the
  remaining collateral.
- When a deal completes, the provider gets the remaining collateral back.

Payouts go to a balance inside the contract and are withdrawn from there. A
transfer that cannot be made therefore never blocks the other party.

## Index and recovery

The index maps paths to objects and holds every object key. It is stored like any
other object. A pointer to it (key, length, layout and deal ids) is encrypted and
written to the contract with `set_head`. The key for the pointer is
`HKDF-SHA256(Stellar secret seed, info = "sfs/v1/head")`.

So an account's secret key is all it takes to restore everything. `set_head`
expects the current version number, which stops two devices from overwriting each
other's index.

## Node API

| | |
|---|---|
| `GET /v1/info` | the node's Stellar address |
| `PUT /v1/deals/{id}` | upload the shard for a deal; `204` once accepted on chain |
| `GET /v1/shards/{root}` | download a shard; root in hex |

Uploads need no login: the deal on chain names the provider, the size and the
root, and is already paid for. If the node has the shard already, it ignores the
body. That is how deals are renewed.
