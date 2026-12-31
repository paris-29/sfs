#![no_std]
//! SFS shelf: small files kept on Stellar itself.
//!
//! A part is stored under the SHA-256 of its bytes. That one rule does most of
//! the work: nobody can replace or squat a part, storing the same part twice
//! costs no rent, and a reader can check what it got without trusting anyone.
//!
//! So there are no owners here, no signatures and no money. Whoever wants a part
//! to stay pays its rent. When the rent runs out, the network archives the part,
//! and the next `keep` or `put` brings it back.
//!
//! Readers fetch the entries straight from the ledger and never run this code.
//!
//! Comments on contract items use `//`, not `///`: doc comments would become part
//! of the Wasm, and everyone would pay rent for them.

#[cfg(test)]
mod test;

use soroban_sdk::{contract, contracterror, contractimpl, Bytes, BytesN, Env, Vec};

// The network allows 65,536 bytes for the whole ledger entry. The rest of it,
// contract address, key and framing, takes 104.
pub const MAX_PART: u32 = 65_408;
const DAY: u32 = 17_280;

// Numbered apart from the errors of the deal contract, so that a client can tell
// them from each other.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    Empty = 101,
    TooLarge = 102,
    NotFound = 103,
}

#[contract]
pub struct Shelf;

#[contractimpl]
impl Shelf {
    // Stores `data` and keeps it for at least `ledgers` more ledgers, or for as
    // long as the network allows. Returns its id. Storing a part that is already
    // here only extends it.
    pub fn put(env: Env, data: Bytes, ledgers: u32) -> Result<BytesN<32>, Error> {
        if data.is_empty() {
            return Err(Error::Empty);
        }
        if data.len() > MAX_PART {
            return Err(Error::TooLarge);
        }
        let id: BytesN<32> = env.crypto().sha256(&data).into();
        let store = env.storage().persistent();
        if !store.has(&id) {
            store.set(&id, &data);
        }
        extend(&env, &id, ledgers);
        keep_contract(&env);
        Ok(id)
    }

    // Pays rent for parts, so that they stay for at least `ledgers` more ledgers.
    // Brings archived ones back. Anyone may do this for any part.
    pub fn keep(env: Env, ids: Vec<BytesN<32>>, ledgers: u32) -> Result<(), Error> {
        for id in ids.iter() {
            if !env.storage().persistent().has(&id) {
                return Err(Error::NotFound);
            }
            extend(&env, &id, ledgers);
        }
        keep_contract(&env);
        Ok(())
    }

    // For other contracts. People read the ledger entry instead, which is free.
    pub fn get(env: Env, id: BytesN<32>) -> Option<Bytes> {
        env.storage().persistent().get(&id)
    }
}

fn extend(env: &Env, id: &BytesN<32>, ledgers: u32) {
    let ledgers = ledgers.min(env.storage().max_ttl());
    if ledgers > 0 {
        env.storage().persistent().extend_ttl(id, ledgers, ledgers);
    }
}

// Even a contract this small costs about 10 XLM a year to keep, far more than most
// of the files in it. So when less than a month is left, every call buys one more
// day, and no single caller gets a large bill. Files do not depend on this: they
// can be read while the contract sleeps.
fn keep_contract(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl_with_limits(30 * DAY, 1, DAY);
}
