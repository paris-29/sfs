# Protocol

How SFS works, precisely enough to write another client or node. Files are kept
either with providers, which most of this document is about, or
[on chain](#on-chain).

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

## The record of a provider

The contract counts deals that a provider kept to the end and deals that failed.
Listing again does not reset the count. Clients skip providers that failed more than
one deal, if that is more than one in five.

## On chain

A *capsule* holds small files in the contract `contracts/shelf`:

1. A table of the files, followed by their contents, is compressed (deflate, or not at
   all if that does not help).
2. The result is encrypted in one piece with XChaCha20-Poly1305 and a new key.
3. It is cut into parts of at most 65,408 bytes. Each part is contract data, stored
   under its own SHA-256.

The id of a capsule is the hash of its root. The first byte of the root is `0` if the
encrypted data follows, or `1` if the hashes of the parts follow. The root is stored
last. `crates/sfs-core/src/capsule.rs` has the details.

Readers take the ledger entries with `getLedgerEntries`, compare each with its hash,
and decrypt. No transaction and no account is needed. `keep` extends the rent, and
brings back parts that the network has archived.

`put_temp` stores a part as temporary contract data instead. It is filed under the same
hash, but the network deletes it when the rent ends. Links do not say which kind a file
is, so readers ask for both. `put_listed` stores a part and calls `set_head` in the deal
contract, in one transaction. What the owner signs for it names the new head.

## Links

`sfs2:` followed by base64url, without padding. Inside are the first four bytes of the
network id and, for each object, the contract, the key and either the capsule's id or
the deals and the file table. `sfs1:` links, which do not say where they lead, can
still be read by `sfs fetch`.

## Index and recovery

The index maps paths to objects and holds every object key. It is stored like any
other object, on chain or with providers. It also notes which objects may only be with
providers the owner chose. A pointer to it (key, length and where it is) is encrypted
and written to the contract with `set_head`. The key for the pointer is
`HKDF-SHA256(Stellar secret seed, info = "sfs/v1/head")`.

So an account's secret key is all it takes to restore everything. `set_head`
expects the current version number, which stops two devices from overwriting each
other's index.

## Files of the website

Wallets do not hand out the secret seed. So the website has the wallet sign the message
`LOGIN` in `site/wallet.js`, and uses the 64 bytes of the signature as its secret:

- key of a file: `HKDF-SHA256(signature, info = "sfs/v1/web/file" || salt)`, with a random
  salt of 8 bytes for each upload
- key of the list: `HKDF-SHA256(signature, info = "sfs/v1/web/list")`

The list goes where the index pointer of the command line client would be, encrypted with
XChaCha20-Poly1305 and a random nonce. An account can use one or the other: the website
never replaces a head that it cannot read. Decrypted, it is a version byte, `2`, then one
bit per file (lowest first, set if the file is temporary), then salt and id of each file,
40 bytes together. Version `1` had no bits. The newest 24 files fit.

## Node API

| | |
|---|---|
| `GET /v1/info` | the node's Stellar address |
| `PUT /v1/deals/{id}` | upload the shard for a deal; `204` once accepted on chain |
| `GET /v1/shards/{root}` | download a shard; root in hex. Websites may read it |

Uploads need no login: the deal on chain names the provider, the size and the
root, and is already paid for. If the node has the shard already, it ignores the
body. That is how deals are renewed.
