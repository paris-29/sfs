#![no_std]
//! SFS: storage deals on Stellar.
//!
//! A client escrows payment for a shard, a provider locks collateral, and the
//! provider must then prove possession of randomly chosen parts of the shard in
//! every epoch. Proven epochs pay the provider. Missed epochs are refunded to
//! the client along with a cut of the collateral.
//!
//! The contract has no owner, no fee and no upgrade path.
//!
//! Comments on contract items use `//`, not `///`: doc comments would become part
//! of the Wasm, and everyone would pay rent for them.

mod merkle;
#[cfg(test)]
mod test;
mod types;

use soroban_sdk::{
    contract, contractevent, contractimpl, panic_with_error, token::TokenClient, Address, Bytes,
    BytesN, Env, IntoVal, String, Val, Vec,
};
pub use types::*;

const MAX_ENDPOINT: u32 = 256;
const MAX_HEAD: u32 = 1024;
const MAX_SAMPLES: u32 = 32;
const MAX_PAGE: u32 = 50;
const DAY: u32 = 17_280;

#[contractevent]
pub struct ProviderUpdated {
    #[topic]
    pub provider: Address,
    pub base: i128,
    pub price: i128,
    pub capacity: u64,
}

#[contractevent]
pub struct DealCreated {
    #[topic]
    pub provider: Address,
    #[topic]
    pub client: Address,
    pub id: u64,
}

#[contractevent]
pub struct DealAccepted {
    #[topic]
    pub provider: Address,
    pub id: u64,
    pub start: u32,
}

#[contractevent]
pub struct DealCancelled {
    #[topic]
    pub client: Address,
    pub id: u64,
}

#[contractevent]
pub struct Settled {
    #[topic]
    pub provider: Address,
    #[topic]
    pub client: Address,
    pub id: u64,
    pub earned: i128,
    pub refunded: i128,
    pub slashed: i128,
    pub status: Status,
}

#[contractevent]
pub struct BeaconSet {
    pub epoch: u32,
    pub seed: BytesN<32>,
}

#[contract]
pub struct Sfs;

#[contractimpl]
impl Sfs {
    pub fn __constructor(env: Env, token: Address, epoch_ledgers: u32, samples: u32) {
        if epoch_ledgers < 2 || samples == 0 || samples > MAX_SAMPLES {
            panic_with_error!(&env, Error::InvalidConfig);
        }
        env.storage().instance().set(
            &Key::Config,
            &Config {
                token,
                genesis: env.ledger().sequence(),
                epoch_ledgers,
                samples,
            },
        );
    }

    // --- balances ---------------------------------------------------------

    // Moves tokens from `who` into their free balance, usable as collateral.
    pub fn deposit(env: Env, who: Address, amount: i128) -> Result<i128, Error> {
        who.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        token(&env).transfer(&who, env.current_contract_address(), &amount);
        credit(&env, &who, amount)
    }

    // Pays out from `who`'s free balance: earnings, refunds or unused collateral.
    pub fn withdraw(env: Env, who: Address, amount: i128) -> Result<i128, Error> {
        who.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let left = debit(&env, &who, amount)?;
        token(&env).transfer(&env.current_contract_address(), &who, &amount);
        Ok(left)
    }

    pub fn balance(env: Env, who: Address) -> i128 {
        balance(&env, &who)
    }

    // --- providers --------------------------------------------------------

    // Registers a provider or updates its listing.
    pub fn register(
        env: Env,
        provider: Address,
        endpoint: String,
        base: i128,
        price: i128,
        capacity: u64,
    ) -> Result<(), Error> {
        provider.require_auth();
        if base < 0 || price < 0 {
            return Err(Error::InvalidAmount);
        }
        if endpoint.len() > MAX_ENDPOINT {
            return Err(Error::TooLarge);
        }
        let key = Key::Provider(provider.clone());
        let store = env.storage().persistent();
        // Whatever a provider changes about its listing, its record stays.
        let (used, kept, failed) = match store.get::<_, Provider>(&key) {
            Some(old) => (old.used, old.kept, old.failed),
            None => {
                let n: u32 = env
                    .storage()
                    .instance()
                    .get(&Key::ProviderCount)
                    .unwrap_or(0);
                put(&env, &Key::ProviderAt(n), &provider, u32::MAX);
                env.storage().instance().set(&Key::ProviderCount, &(n + 1));
                (0, 0, 0)
            }
        };
        put(
            &env,
            &key,
            &Provider {
                endpoint,
                base,
                price,
                capacity,
                used,
                kept,
                failed,
            },
            u32::MAX,
        );
        ProviderUpdated {
            provider,
            base,
            price,
            capacity,
        }
        .publish(&env);
        Ok(())
    }

    pub fn provider(env: Env, provider: Address) -> Result<Provider, Error> {
        get_provider(&env, &provider)
    }

    // Lists providers in registration order.
    pub fn providers(env: Env, start: u32, limit: u32) -> Vec<ProviderInfo> {
        let count: u32 = env
            .storage()
            .instance()
            .get(&Key::ProviderCount)
            .unwrap_or(0);
        let end = start.saturating_add(limit.min(MAX_PAGE)).min(count);
        let mut out = Vec::new(&env);
        for i in start..end {
            let address: Address = env.storage().persistent().get(&Key::ProviderAt(i)).unwrap();
            let provider = get_provider(&env, &address).unwrap();
            out.push_back(ProviderInfo { address, provider });
        }
        out
    }

    // --- deals ------------------------------------------------------------

    // Offers one or more deals in a single step: either all are created or
    // none. Escrows `price * epochs` of each from `client`.
    //
    // The client picks the ids, at random. A counter would be a storage key
    // that every client has to write, and transactions simulated at the same
    // time would then invalidate each other.
    pub fn create_deals(env: Env, client: Address, offers: Vec<Offer>) -> Result<(), Error> {
        client.require_auth();
        let mut escrow = 0i128;
        for Offer {
            id,
            provider,
            terms,
        } in offers.iter()
        {
            if env.storage().persistent().has(&id) {
                return Err(Error::IdTaken);
            }
            get_provider(&env, &provider)?;
            escrow = escrow
                .checked_add(check_terms(&env, &terms)?)
                .ok_or(Error::Overflow)?;
            let deal = Deal {
                client: client.clone(),
                provider: provider.clone(),
                terms,
                status: Status::Pending,
                start: 0,
                proven: 0,
                proven_through: 0,
                paid: 0,
                missed: 0,
            };
            put_deal(&env, id, deal.clone());
            DealCreated {
                provider,
                client: client.clone(),
                id,
            }
            .publish(&env);
        }
        if escrow > 0 {
            token(&env).transfer(&client, env.current_contract_address(), &escrow);
        }
        Ok(())
    }

    // Withdraws an offer that was not accepted. The escrow goes to the
    // client's free balance.
    pub fn cancel_deal(env: Env, id: u64) -> Result<(), Error> {
        let mut deal = get_deal(&env, id)?;
        deal.client.require_auth();
        if deal.status != Status::Pending {
            return Err(Error::WrongStatus);
        }
        deal.status = Status::Cancelled;
        put_deal(&env, id, deal.clone());
        credit(
            &env,
            &deal.client,
            deal.terms.price * deal.terms.epochs as i128,
        )?;
        DealCancelled {
            client: deal.client,
            id,
        }
        .publish(&env);
        Ok(())
    }

    // Accepts a deal, locking collateral from the provider's free balance.
    // Proofs are due from the next epoch on. Only accept once the whole shard
    // has been received and its root checked.
    pub fn accept_deal(env: Env, id: u64) -> Result<u32, Error> {
        let mut deal = get_deal(&env, id)?;
        deal.provider.require_auth();
        if deal.status != Status::Pending {
            return Err(Error::WrongStatus);
        }
        let now = epoch(&env);
        if now > deal.terms.accept_by {
            return Err(Error::OfferExpired);
        }
        let mut provider = get_provider(&env, &deal.provider)?;
        provider.used = provider
            .used
            .checked_add(deal.terms.size)
            .ok_or(Error::Overflow)?;
        if provider.used > provider.capacity {
            return Err(Error::CapacityExceeded);
        }
        put(
            &env,
            &Key::Provider(deal.provider.clone()),
            &provider,
            u32::MAX,
        );
        debit(&env, &deal.provider, deal.terms.collateral)?;

        deal.status = Status::Active;
        deal.start = now + 1;
        put_deal(&env, id, deal.clone());
        DealAccepted {
            provider: deal.provider,
            id,
            start: deal.start,
        }
        .publish(&env);
        Ok(deal.start)
    }

    // --- proofs -----------------------------------------------------------

    // Fixes the random seed for the current epoch. Anyone may call this. The
    // first call in an epoch wins and later ones change nothing.
    pub fn poke(env: Env) -> Beacon {
        let now = epoch(&env);
        let store = env.storage().persistent();
        let old: Option<Beacon> = store.get(&Key::Beacon);
        let mut preimage = Bytes::new(&env);
        if let Some(old) = old {
            if old.epoch == now {
                return old;
            }
            preimage.append(&old.seed.into());
        }
        let random: BytesN<32> = env.prng().gen();
        preimage.append(&random.into());
        preimage.extend_from_array(&now.to_be_bytes());
        let beacon = Beacon {
            epoch: now,
            seed: env.crypto().sha256(&preimage).into(),
        };
        put(&env, &Key::Beacon, &beacon, config(&env).epoch_ledgers);
        // Rent for the contract itself is its largest running cost. It is paid in
        // advance when the contract is deployed. If that is about to run out, every
        // epoch buys two epochs, so no single caller ever gets a large bill.
        let step = config(&env).epoch_ledgers.saturating_mul(2);
        env.storage()
            .instance()
            .extend_ttl_with_limits((5 * DAY).max(step), 1, step);
        BeaconSet {
            epoch: now,
            seed: beacon.seed.clone(),
        }
        .publish(&env);
        beacon
    }

    // The leaf indices that must be revealed for `id` in the current epoch.
    pub fn challenge(env: Env, id: u64) -> Result<Vec<u64>, Error> {
        let deal = get_deal(&env, id)?;
        let seed = current_seed(&env)?;
        let mut out = Vec::new(&env);
        for i in 0..config(&env).samples {
            out.push_back(challenged_leaf(&env, &seed, id, i, leaves(&deal)));
        }
        Ok(out)
    }

    // Proves possession of any number of shards for the current epoch. If one
    // proof is wrong, none count. No authorisation is needed: a valid proof can
    // only help the provider. Emits no events, as the deals show the result.
    pub fn prove(env: Env, proofs: Vec<Proof>) -> Result<(), Error> {
        let samples = config(&env).samples;
        let seed = current_seed(&env)?;
        let now = epoch(&env);
        for Proof { id, data } in proofs.iter() {
            let mut deal = get_deal(&env, id)?;
            if deal.status != Status::Active {
                return Err(Error::WrongStatus);
            }
            if now < deal.start {
                return Err(Error::NotStarted);
            }
            if now >= deal.start + deal.terms.epochs {
                return Err(Error::DealEnded);
            }
            if deal.proven_through > now {
                return Err(Error::AlreadyProven);
            }
            if (now - deal.start) - deal.proven > deal.terms.max_missed {
                return Err(Error::DealFailed);
            }
            let leaves = leaves(&deal);
            let mut offset = 0;
            for i in 0..samples {
                let index = challenged_leaf(&env, &seed, id, i, leaves);
                offset = merkle::verify(&env, &deal.terms.root, leaves, index, &data, offset)
                    .ok_or(Error::InvalidProof)?;
            }
            if offset != data.len() {
                return Err(Error::InvalidProof);
            }
            deal.proven += 1;
            deal.proven_through = now + 1;
            put_deal(&env, id, deal);
        }
        Ok(())
    }

    // Accounts for all finished epochs. Anyone may call this at any time. It
    // closes the deal once it has run its course or failed.
    pub fn settle(env: Env, id: u64) -> Result<Status, Error> {
        let mut deal = get_deal(&env, id)?;
        if deal.status != Status::Active {
            return Err(Error::WrongStatus);
        }
        let terms = deal.terms.clone();
        let now = epoch(&env);
        let end = deal.start + terms.epochs;
        // The current epoch can still be proven, so it does not count yet.
        let through = now.clamp(deal.start, end);
        let proven = if deal.proven_through > through {
            deal.proven - 1
        } else {
            deal.proven
        };
        let missed = (through - deal.start) - proven;

        let newly_proven = proven - deal.paid;
        let newly_missed = missed - deal.missed;
        let penalty = terms.collateral / (terms.max_missed as i128 + 1);

        let earned = terms.price * newly_proven as i128;
        let mut refunded = terms.price * newly_missed as i128;
        let mut slashed = penalty * newly_missed as i128;
        let mut released = 0;

        if missed > terms.max_missed {
            deal.status = Status::Failed;
            // `prove` refuses failed deals, so nothing is pending for this epoch.
            refunded = terms.price * (terms.epochs - deal.proven - deal.missed) as i128;
            slashed = terms.collateral - penalty * deal.missed as i128;
        } else if through == end {
            deal.status = Status::Completed;
            released = terms.collateral - penalty * missed as i128;
        }
        deal.paid += newly_proven;
        deal.missed = missed;

        if deal.status != Status::Active {
            let mut provider = get_provider(&env, &deal.provider)?;
            provider.used -= terms.size;
            if deal.status == Status::Completed {
                provider.kept = provider.kept.saturating_add(1);
            } else {
                provider.failed = provider.failed.saturating_add(1);
            }
            put(
                &env,
                &Key::Provider(deal.provider.clone()),
                &provider,
                u32::MAX,
            );
        }
        put_deal(&env, id, deal.clone());
        credit(&env, &deal.provider, earned + released)?;
        credit(&env, &deal.client, refunded + slashed)?;
        Settled {
            provider: deal.provider,
            client: deal.client,
            id,
            earned,
            refunded,
            slashed,
            status: deal.status,
        }
        .publish(&env);
        Ok(deal.status)
    }

    // --- index pointer ----------------------------------------------------

    // Points `owner`'s account at a new file index. `version` must be the
    // current version, so two devices cannot silently overwrite each other.
    pub fn set_head(env: Env, owner: Address, version: u32, data: Bytes) -> Result<u32, Error> {
        owner.require_auth();
        if data.len() > MAX_HEAD {
            return Err(Error::TooLarge);
        }
        let key = Key::Head(owner);
        let current = env
            .storage()
            .persistent()
            .get::<_, Head>(&key)
            .map_or(0, |h| h.version);
        if current != version {
            return Err(Error::VersionConflict);
        }
        let version = version + 1;
        put(&env, &key, &Head { version, data }, u32::MAX);
        Ok(version)
    }

    pub fn head(env: Env, owner: Address) -> Option<Head> {
        env.storage().persistent().get(&Key::Head(owner))
    }

    // --- views ------------------------------------------------------------

    pub fn config(env: Env) -> Config {
        config(&env)
    }

    pub fn epoch(env: Env) -> u32 {
        epoch(&env)
    }

    pub fn beacon(env: Env) -> Option<Beacon> {
        env.storage().persistent().get(&Key::Beacon)
    }

    pub fn deal(env: Env, id: u64) -> Result<Deal, Error> {
        get_deal(&env, id)
    }
}

fn config(env: &Env) -> Config {
    env.storage().instance().get(&Key::Config).unwrap()
}

fn token(env: &Env) -> TokenClient<'_> {
    TokenClient::new(env, &config(env).token)
}

fn epoch(env: &Env) -> u32 {
    let c = config(env);
    (env.ledger().sequence() - c.genesis) / c.epoch_ledgers
}

// Validates `terms` and returns the amount to escrow. Everything computed from
// the terms later on is bounded by the products checked here.
fn check_terms(env: &Env, terms: &Terms) -> Result<i128, Error> {
    if terms.size == 0
        || !terms.size.is_multiple_of(merkle::LEAF_SIZE as u64)
        || terms.epochs == 0
        || terms.max_missed >= terms.epochs
        || terms.price < 0
        || terms.collateral < 0
        || terms.accept_by < epoch(env)
    {
        return Err(Error::InvalidTerms);
    }
    terms
        .accept_by
        .checked_add(terms.epochs)
        .and_then(|e| e.checked_add(2))
        .and_then(|e| e.checked_mul(config(env).epoch_ledgers))
        .ok_or(Error::Overflow)?;
    terms
        .price
        .checked_mul(terms.epochs as i128)
        .ok_or(Error::Overflow)
}

fn current_seed(env: &Env) -> Result<BytesN<32>, Error> {
    match env.storage().persistent().get::<_, Beacon>(&Key::Beacon) {
        Some(b) if b.epoch == epoch(env) => Ok(b.seed),
        _ => Err(Error::NoBeacon),
    }
}

fn leaves(deal: &Deal) -> u64 {
    deal.terms.size / merkle::LEAF_SIZE as u64
}

// The deal id is part of the hash, so two providers holding the same shard get
// different challenges and cannot copy each other's proofs.
fn challenged_leaf(env: &Env, seed: &BytesN<32>, id: u64, i: u32, leaves: u64) -> u64 {
    let mut preimage: Bytes = seed.clone().into();
    preimage.extend_from_array(&id.to_be_bytes());
    preimage.extend_from_array(&i.to_be_bytes());
    let hash = env.crypto().sha256(&preimage).to_array();
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash[..8]);
    u64::from_be_bytes(first) % leaves
}

fn get_provider(env: &Env, address: &Address) -> Result<Provider, Error> {
    env.storage()
        .persistent()
        .get(&Key::Provider(address.clone()))
        .ok_or(Error::ProviderNotFound)
}

fn get_deal(env: &Env, id: u64) -> Result<Deal, Error> {
    env.storage()
        .persistent()
        .get::<_, Record>(&id)
        .map(Deal::from)
        .ok_or(Error::DealNotFound)
}

fn put_deal(env: &Env, id: u64, deal: Deal) {
    let last = match deal.status {
        Status::Pending => deal.terms.accept_by + deal.terms.epochs + 1,
        Status::Active => deal.start + deal.terms.epochs,
        // Closed. Nobody needs to pay for keeping it around.
        _ => 0,
    };
    let left = last.saturating_sub(epoch(env)) * config(env).epoch_ledgers;
    put(env, &id, &Record::from(deal), left);
}

// Stores `value` and keeps it live for up to `ttl` more ledgers, at most 30
// days at a time. Rent is only topped up when less than half is left. Entries
// that do run out are archived by the network, not lost, and are restored on
// their next use.
fn put<K, V>(env: &Env, key: &K, value: &V, ttl: u32)
where
    K: IntoVal<Env, Val>,
    V: IntoVal<Env, Val>,
{
    let store = env.storage().persistent();
    store.set(key, value);
    let ttl = ttl.min(30 * DAY).min(env.storage().max_ttl());
    if ttl > 0 {
        store.extend_ttl(key, ttl / 2, ttl);
    }
}

fn balance(env: &Env, who: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&Key::Balance(who.clone()))
        .unwrap_or(0)
}

fn credit(env: &Env, who: &Address, amount: i128) -> Result<i128, Error> {
    let new = balance(env, who)
        .checked_add(amount)
        .ok_or(Error::Overflow)?;
    if amount != 0 {
        put(env, &Key::Balance(who.clone()), &new, u32::MAX);
    }
    Ok(new)
}

fn debit(env: &Env, who: &Address, amount: i128) -> Result<i128, Error> {
    let new = balance(env, who) - amount;
    if new < 0 {
        return Err(Error::InsufficientBalance);
    }
    if amount != 0 {
        put(env, &Key::Balance(who.clone()), &new, u32::MAX);
    }
    Ok(new)
}
