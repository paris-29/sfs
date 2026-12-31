use soroban_sdk::{contracterror, contracttype, Address, Bytes, BytesN, String};

// Fixed at deployment. There is no admin and no way to change these.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    // Token used for payment and collateral.
    pub token: Address,
    // Ledger sequence at which epoch 0 begins.
    pub genesis: u32,
    // Length of an epoch in ledgers.
    pub epoch_ledgers: u32,
    // Number of leaves each proof must reveal.
    pub samples: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    // Base URL of the provider's node.
    pub endpoint: String,
    // Asking price per deal per epoch, whatever its size. Covers the fee of
    // the proof transaction. In the token's smallest unit.
    pub base: i128,
    // Asking price per MiB per epoch, on top of `base`.
    pub price: i128,
    // Bytes the provider is willing to hold. 0 means "not accepting deals".
    pub capacity: u64,
    // Bytes committed to active deals.
    pub used: u64,
    // Deals kept to the end, and deals that failed. Clients use this to choose.
    pub kept: u32,
    pub failed: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderInfo {
    pub address: Address,
    pub provider: Provider,
}

// What a client offers and a provider agrees to.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Terms {
    // Merkle root of the shard.
    pub root: BytesN<32>,
    // Shard size in bytes, a non-zero multiple of 128.
    pub size: u64,
    // Number of epochs the shard must be stored for.
    pub epochs: u32,
    // Payment per proven epoch.
    pub price: i128,
    // Amount the provider locks when accepting.
    pub collateral: i128,
    // Missed epochs tolerated. One more and the deal fails.
    pub max_missed: u32,
    // Last epoch in which the provider may accept.
    pub accept_by: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    // Chosen at random by the client. Must be unused.
    pub id: u64,
    pub provider: Address,
    pub terms: Terms,
}

#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
pub enum Status {
    Pending = 0,
    Active = 1,
    Completed = 2,
    Failed = 3,
    Cancelled = 4,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Deal {
    pub client: Address,
    pub provider: Address,
    pub terms: Terms,
    pub status: Status,
    // First epoch that needs a proof. Meaningless while pending.
    pub start: u32,
    // Epochs proven so far.
    pub proven: u32,
    // Last epoch proven, plus one. 0 means none.
    pub proven_through: u32,
    // Proven epochs already paid out.
    pub paid: u32,
    // Missed epochs already refunded and slashed.
    pub missed: u32,
}

// A deal as it is stored. Rent is paid by the byte, and the ledger spends eight on
// every small number. So the small ones share larger ones: four counters fit into
// one `u128`, and the status into the low bits of the size, which is a multiple of
// 128 and never uses them.
#[contracttype]
#[derive(Clone)]
pub struct Record(
    pub Address,
    pub Address,
    pub BytesN<32>,
    pub u64,
    pub i128,
    pub i128,
    pub u128,
    pub u128,
);

const STATUS: u64 = 127;

fn join(n: [u32; 4]) -> u128 {
    (n[0] as u128) << 96 | (n[1] as u128) << 64 | (n[2] as u128) << 32 | n[3] as u128
}

fn split(n: u128) -> [u32; 4] {
    [
        (n >> 96) as u32,
        (n >> 64) as u32,
        (n >> 32) as u32,
        n as u32,
    ]
}

impl From<Deal> for Record {
    fn from(d: Deal) -> Self {
        let t = d.terms;
        Record(
            d.client,
            d.provider,
            t.root,
            t.size | d.status as u64,
            t.price,
            t.collateral,
            join([t.epochs, t.max_missed, t.accept_by, d.start]),
            join([d.proven, d.proven_through, d.paid, d.missed]),
        )
    }
}

impl From<Record> for Deal {
    fn from(r: Record) -> Self {
        let [epochs, max_missed, accept_by, start] = split(r.6);
        let [proven, proven_through, paid, missed] = split(r.7);
        Deal {
            client: r.0,
            provider: r.1,
            terms: Terms {
                root: r.2,
                size: r.3 & !STATUS,
                epochs,
                price: r.4,
                collateral: r.5,
                max_missed,
                accept_by,
            },
            status: match r.3 & STATUS {
                0 => Status::Pending,
                1 => Status::Active,
                2 => Status::Completed,
                3 => Status::Failed,
                _ => Status::Cancelled,
            },
            start,
            proven,
            proven_through,
            paid,
            missed,
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Beacon {
    pub epoch: u32,
    pub seed: BytesN<32>,
}

// Proof of possession for one deal.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Proof {
    pub id: u64,
    // For each challenged leaf in order: its 128 bytes, then its sibling
    // hashes from bottom to top. Nothing in between.
    pub data: Bytes,
}

// An account's pointer to its (encrypted) file index.
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    pub version: u32,
    pub data: Bytes,
}

// Deals are not in here. They are filed under their bare id, which is shorter.
#[contracttype]
#[derive(Clone)]
pub enum Key {
    Config,
    Beacon,
    ProviderCount,
    ProviderAt(u32),
    Provider(Address),
    Balance(Address),
    Head(Address),
}

#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    InvalidConfig = 1,
    InvalidAmount = 2,
    InvalidTerms = 3,
    InsufficientBalance = 4,
    ProviderNotFound = 5,
    DealNotFound = 6,
    WrongStatus = 7,
    OfferExpired = 8,
    CapacityExceeded = 9,
    NoBeacon = 10,
    NotStarted = 11,
    DealEnded = 12,
    AlreadyProven = 13,
    InvalidProof = 14,
    DealFailed = 15,
    VersionConflict = 16,
    TooLarge = 17,
    Overflow = 18,
    IdTaken = 19,
}
