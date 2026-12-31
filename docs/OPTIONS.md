# Where files can live

SFS has three places for a file. **Only the first works for everybody today.** Public
providers are coming soon: the code is here, but nobody runs one yet. Where there are
several, `sfs put` suggests one, and you can always pick another.

| | Think of it as | Good for |
|---|---|---|
| **On chain** (`--on chain`) | a note pinned to the town's notice board, in your own secret writing | a page, a config, a key backup, the SFS index itself |
| **Public providers** (`--on public`) | renting four lockers from four strangers, each holding a piece | anything bigger |
| **My providers** (`--on mine`) | lockers in the homes of friends you chose | when you would rather trust people than a list |

`sfs quote <files>` shows what each would cost right now. `sfs put` does the same
and then takes the suggestion.

## The rule

**The cheapest place that can keep the file for as long as you asked.**

There is no size limit in the code. SFS asks the network what storing exactly this
file would cost, and asks the providers for their prices. At today's prices that
comes out at **about 4 KB, after compression**: below that the ledger wins, above it
providers do. Text and code shrink to a half or a third, so that is a web page of 8
to 12 KB. A photo does not shrink.

## Asleep or deleted

A file on chain comes in two kinds. You choose when you store it.

| | Goes to sleep (normal) | Gets deleted (`--temporary`) |
|---|---|---|
| When the time ends | asleep, paying rent wakes it | gone for good |
| Rent | full | half |
| Shortest time you pay for on mainnet | 120 days | 1 day |
| 1 KB for 7 days on mainnet | 0.19 XLM | 0.006 XLM |
| 1 KB for 120 days on mainnet | 0.19 XLM | 0.10 XLM |

Nothing is stored for longer than 180 days at a time. That is a limit of the network.
Anybody can add time to a file before it ends, with `sfs renew` or "Add time" on the
website. SFS never suggests the temporary kind by itself, as it can lose files.

## What it costs

Mainnet settings of 31 December 2026, in XLM. 1 XLM was about $0.11.

| Stored size | On chain, up to 120 days | On chain, 1 year | 2+2 providers, 120 days | 2+2 providers, 1 year |
|---|---|---|---|---|
| 1 KB | 0.19 | 0.57 | 0.63 | 2.0 |
| 4 KB | 0.70 | 2.1 | 0.63 | 2.0 |
| 10 KB | 1.7 | 5.3 | 0.63 | 2.0 |
| 100 KB | 17 | 52 | 0.63 | 2.0 |
| 1 MB | 175 | 533 | 0.63 | 2.0 |

Formulas, in stroops (10,000,000 to the XLM):

- On chain: `bytes / 1024 × (1000 × ledgers / 1215 + 437 + 2232)`. The first part is
  rent, the rest is for writing. The network charges for at least 2,073,600 ledgers,
  about 120 days.
- Temporary, on chain: the same with 2430 instead of 1215, and at least 17,280 ledgers.
- Providers: `4 × (0.055 XLM to make the deal + 0.0012 XLM × days)`. That is what the
  proofs and the record of one deal cost the provider. Disk space comes on top and
  hardly matters below a gigabyte. Real prices are whatever providers ask.

The provider line and the temporary prices are worked out from the size of what is
stored, not from fees charged on mainnet. The first line was checked against fees that were really charged on a private
network, for 400 to 65,000 bytes.

## What the price does not show

| | On chain | Providers |
|---|---|---|
| Copies | every validator has one | any 2 of 4 pieces are enough |
| When the money runs out | the file goes to sleep. Paying rent wakes it | the file is gone |
| Who sees it | everyone sees noise, and its size to the byte, forever | four providers see noise, size within 128 KB |
| Can it be deleted | no, only the key can be thrown away | the piece goes when the deal ends |
| Work for you | renew it if it should stay awake | repair and renew, or let `sfs tend` do it |
| Can the price jump | yes: rent is at its floor today and climbs up to 10 times as the ledger fills from 2 to 3 GB | yes, at every renewal |

"Asleep, not lost" is how Stellar works today: validators keep archived entries. A
later protocol may move them off validators and ask for a proof to wake them.

**Many small files.** Two hundred files of 1 KB cost 200 times as much as one if they
are stored one by one with providers, because each deal needs its own daily proof.
`sfs put` therefore packs everything it is given into one object, wherever it goes.

## Inside a contract's code?

That is how EthFS does it on Ethereum. On Stellar it is never cheaper. Code gets a
third off its rent rate, but is charged for three times its size, on purpose, so
that nobody hides files in it. Simulated on a private network, the bytes cost the
same as contract data, plus a fixed 6 KB on every file, about 3 XLM a year. So the
files are contract data.

## How "on chain" works

`contracts/shelf` is a contract with `put`, `put_temp`, `keep` and `get`. It has no
owner, takes no money and asks for no signature. `put_listed` also saves the owner's
list of files in the deal contract, so that the website needs one approval, not two.

- A file is compressed, encrypted with a new key, and cut into parts of at most
  65,408 bytes, as many as fit into one ledger entry.
- Every part is filed under its own SHA-256. So nobody can replace a part, and a
  reader notices if a server sends something else.
- The names of the files are inside the encrypted part. Contract, file id and key
  are all it takes to open one.
- Readers take the entries straight from the ledger. That is free, needs no account,
  and works even while the contract itself is archived.

Files larger than one part work, but `sfs put` refuses to spend more than
`--max-cost` (5 XLM unless you say otherwise).

## How public providers work

**Joining.** Run `sfs-node run --endpoint https://... --price ... --capacity-mib ...`
and deposit collateral. The contract has always accepted anyone. Websites can only
read from nodes with `https`.

**Finding them.** `sfs providers` reads the list from the contract and asks each node
to identify itself.

**Different owners.** No two pieces of a file go to the same part of the internet (the
same /24 for IPv4, /48 for IPv6). This does not prove that the owners are different.
Nothing on chain can. It makes it more expensive to pretend.

**Dropping bad ones.** The contract now counts deals kept and deals failed, and a new
listing does not reset the count. Clients skip providers that failed more than one
deal in five. Providers without a record only get the pieces that could be lost
without harm, as long as there are others. A provider can still make deals with
itself to look good, or start over under a new address, so treat the record as a
hint.

**Repair without a person.** `sfs tend` repairs, renews, keeps the published index alive
and collects refunds every hour. Files stored with `--on mine` only ever move to
another provider you trust. If there is none, `tend` says so. Your machine has to be on for it. Pieces can be rebuilt
without the key, so in a later version somebody else could be paid to do it.

## Known gaps

- Nobody runs a public provider yet.
- The default asking price of a node, 0.001 XLM per deal and day, is a little less
  than the 0.0012 XLM that proofs and records cost it on mainnet.
- A contract has to be kept alive as well: roughly 10 XLM a year for the shelf and,
  by the project's own estimate, 0.2 XLM a day for the deals. With few users that is
  the largest cost there is. `scripts/deploy.sh` pays for about half a year in advance.
  Until five days before that ends, users pay for their own files only.
- Neither contract has been audited.
