# Economics

What SFS costs, measured, and what follows from that.

## Fees

Measured on a private network with testnet's limits and fee settings, which are
the same as mainnet's (December 2026). Protocol 30, 4 samples, 1.5 MiB shards.
Reproduce with `KEEP=1 scripts/e2e.sh; scripts/fees.sh .sfs/e2e`.

| Call | Who pays | How often | XLM |
|---|---|---|---|
| `register` | provider | once | 0.0197 |
| `create_deals` | client | per deal (measured with 4 at once) | 0.0042 |
| `accept_deal` | provider | per deal | 0.0007 |
| `prove` | provider | per deal and epoch (measured with 2 at once) | 0.0007 |
| `poke` | one provider | per epoch, shared by everyone | 0.0003 to 0.0030 |
| `settle` | provider | every few epochs | 0.0006 |
| `set_head` | client | per published index | 0.0130 |

The contract itself charges nothing. These are Stellar's network fees. Rent for
longer deals adds to `create_deals`, as entries are kept live for up to 30 days in
advance.

## Small objects are expensive

A proof costs about the same for a kilobyte as for a gigabyte. With epochs of a
day and 2 + 2 shards, an object costs roughly 0.1 XLM a month in proofs, whatever
its size. At $0.11 per XLM that is about one cent. For comparison, big cloud
providers charge about two cents per gigabyte and month.

Below about 4 KB, after compression, the ledger itself is cheaper than that, so
`sfs put` keeps such objects [on chain](OPTIONS.md).

With providers, an object of 1 MB is hundreds of times more expensive than cloud storage, and
one of several gigabytes is not. This has shaped the design:

- `sfs put` packs everything it is given into one object. One call for a whole
  directory is far cheaper than one call per file.
- A provider's price has two parts: one per deal, to cover the proof, and one per
  MiB, to cover the disk.
- Long epochs are cheap and short ones are not. Use a day for anything real.

## How the fees got this low

About 80% of a proof's fee pays for the bytes in the transaction. The first version
needed 0.0030 XLM per proof and deal. What helped:

| Change | Effect |
|---|---|
| Leaves of 128 bytes instead of 1024 | less than half the bytes per sample |
| 4 samples instead of 8 | half the bytes; still 99% likely to catch a loss of 10% within 10 epochs |
| Proofs without any framing, no event | fewer bytes |
| Many deals in one transaction | the fixed cost is shared |
| Deals stored without field names | less rent |
| Rent for the contract bought two epochs at a time | the worst `poke` went from 13.4 XLM to 0.003 |
| No doc comments in the Wasm | 11% less contract to pay rent for |

## Limits

- An account can get one transaction into each ledger. A node batches up to 50
  deals per transaction, so with epochs of a day one node could prove several
  hundred thousand deals in theory. Looking up each deal over RPC will be the
  limit long before that.
- Keeping the contract alive costs somewhere around 0.2 XLM a day in rent, however
  many people use it. The providers share this through `poke`.
- Providers are not paid for bandwidth. They have to price it in.
