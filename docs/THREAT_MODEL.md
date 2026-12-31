# Threat model

What SFS protects against, and what it does not. Please read the second part
before you rely on it.

## What holds

- **Providers cannot read your data.** They only see ciphertext. They do learn its
  approximate size, your Stellar address and when you access it.
- **Files on chain can only be read with the key.** Everyone sees the ciphertext, and
  its size to the byte.
- **What you store with your own providers stays there.** Repairs do not move it to
  others.
- **A stored page cannot get at your key or at the website that shows it.** It runs in
  a frame without an origin, and the website forgets the key once a file is open.
- **Providers cannot change your data unnoticed.** Downloads are checked against
  the Merkle root on chain, then every block is authenticated.
- **Providers cannot get paid for data they have thrown away.** Apart from luck:
  see the next section.
- **Nobody can take your money.** The contract has no owner, no upgrade path and
  no fees. Escrow leaves it only by the rules in [PROTOCOL.md](PROTOCOL.md).
- **A provider cannot be tricked into a bad deal.** It accepts only after it has
  the data and has checked it.

## What does not

- **Proofs show possession, not redundancy.** One operator can run several nodes
  under different addresses and keep just enough shards to recompute the others.
  Your real redundancy may be lower than it looks. Filecoin solves this with
  expensive sealing. SFS does not solve it.
- **Losing a small part goes unnoticed for a while.** Each epoch checks a few
  random leaves. A provider that lost a share `f` passes one epoch with
  probability `(1-f)^samples`. With 4 samples:

  | lost | caught within 1 epoch | 10 epochs | 30 epochs |
  |---|---|---|---|
  | 50% | 94% | ~100% | ~100% |
  | 10% | 34% | 99% | ~100% |
  | 1% | 4% | 33% | 70% |

- **Nobody is forced to serve downloads.** A provider can prove possession and
  still refuse to hand out the data. Its shard then counts as bad in
  `sfs status`, and `sfs repair` replaces it, but you are not compensated.
- **The random seed can be influenced a little.** A provider can send `poke`
  through a contract that reverts if it dislikes the seed, and try again in the
  next ledger. It loses this game as soon as anyone else pokes, which honest
  nodes do at the start of every epoch. The validator that builds a ledger has
  some influence on the PRNG as well.
- **Someone has to be online.** Leave `sfs tend` running, or run `sfs repair` and
  `sfs renew` yourself. Otherwise data disappears when deals end or too many
  providers leave.
- **What is on chain stays there.** The ciphertext is public forever. If the key gets
  out, or the cipher is broken one day, so is the file.
- **Rent on chain runs out.** The file is then archived and has to be paid for before
  it can be read again.
- **Different networks are not different owners.** Shards go to different parts of the
  internet, but one operator can rent machines in several. A provider can also make
  deals with itself to get a good record.
- **The website is trusted.** Whoever serves it could change it to steal keys. Build it
  yourself, or open your own copy from disk. It also asks a Stellar server, which
  learns your IP address and what you read.
- **A stored page may find a way to phone home.** Unless you switch the internet on for
  it, the browser's content policy stops it from loading or sending anything. That
  policy does not cover WebRTC, so the website removes WebRTC with a script instead,
  and a script can have gaps. If one is found, the author of a page could learn that
  you opened it, and your IP address, but not your key. `site/check/hostile` has the
  attempts that are tested, in Chromium only.
- **The secret key is a single point of failure.** Whoever has it can read
  everything. If it is lost, so is everything that is not in the local index.
- **Deleting is not erasing.** `sfs rm` forgets the key. Providers keep the
  ciphertext until the deal ends, or for longer if they like.
- **Share links cannot be revoked.**
- **Registration can be spammed.** Listing a provider only costs a transaction
  fee. Clients ignore listings whose node does not answer with the right address.

## Status

The contract, the cryptography and the nodes have **not been audited**. Use
testnet.

## Logging in with a wallet

The website cannot see the secret key of a wallet. It has the wallet sign one fixed message
and derives the key of every file from that signature.

- **That signature opens all files uploaded with the wallet.** Another website that gets you to sign
  the same message can read them. The message says so, but a wallet cannot tell sites apart
  for you. It cannot spend anything with it.
- The signature is kept in memory until you log out or close the page. It is never stored.
- A shared link holds the key of one upload only.
- The list of files is encrypted, on chain and in the browser. The network can still see
  which account stored something, when, and about how large it is.
- The website shows the server's price for a transaction. The wallet shows what you sign:
  check it there.
- Files stored to be deleted are gone when their time ends. Nobody can bring them back,
  but copies that somebody made of the encrypted data stay.
- Prices are asked for with noise of the same size, not with your file.
- Losing the wallet loses the files that you have no link for.
