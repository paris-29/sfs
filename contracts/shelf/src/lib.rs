#![no_std]
// Macros repeat the arguments of `put_listed`, so this cannot be allowed there alone.
#![allow(clippy::too_many_arguments)]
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
//! `put_temp` is the cheap way: half the rent, and no minimum of 120 days. But when
//! that rent runs out, the part is deleted for good.
//!
//! Readers fetch the entries straight from the ledger and never run this code.
//!
//! Comments on contract items use `//`, not `///`: doc comments would become part
//! of the Wasm, and everyone would pay rent for them.

#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contracterror, contractimpl, symbol_short, vec, Address, Bytes, BytesN, Env, IntoVal,
    Vec,
};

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
        store(&env, data, ledgers, false)
    }

    // The same for less rent, but the part is deleted when the rent ends. A part can
    // be here both ways. They do not know of each other.
    pub fn put_temp(env: Env, data: Bytes, ledgers: u32) -> Result<BytesN<32>, Error> {
        store(&env, data, ledgers, true)
    }

    // Stores a part and has `book`, the deal contract, point `owner` at a new file
    // index, in a single transaction. Either both happen or nothing does.
    pub fn put_listed(
        env: Env,
        data: Bytes,
        ledgers: u32,
        temp: bool,
        owner: Address,
        book: Address,
        version: u32,
        index: Bytes,
    ) -> Result<BytesN<32>, Error> {
        // Without arguments: they would put the whole part into the transaction twice.
        // Storing needs no permission, and `book` asks for its own.
        owner.require_auth_for_args(Vec::new(&env));
        let args = vec![
            &env,
            owner.into_val(&env),
            version.into_val(&env),
            index.into_val(&env),
        ];
        env.invoke_contract::<u32>(&book, &symbol_short!("set_head"), args);
        store(&env, data, ledgers, temp)
    }

    // Pays rent for parts, so that they stay for at least `ledgers` more ledgers.
    // Brings archived ones back. Anyone may do this for any part.
    pub fn keep(env: Env, ids: Vec<BytesN<32>>, ledgers: u32) -> Result<(), Error> {
        for id in ids.iter() {
            if env.storage().persistent().has(&id) {
                extend(&env, &id, ledgers, false);
            } else if env.storage().temporary().has(&id) {
                extend(&env, &id, ledgers, true);
            } else {
                return Err(Error::NotFound);
            }
        }
        keep_contract(&env);
        Ok(())
    }

    // For other contracts. People read the ledger entry instead, which is free.
    pub fn get(env: Env, id: BytesN<32>) -> Option<Bytes> {
        let part = env.storage().persistent().get(&id);
        part.or_else(|| env.storage().temporary().get(&id))
    }
}

fn store(env: &Env, data: Bytes, ledgers: u32, temp: bool) -> Result<BytesN<32>, Error> {
    if data.is_empty() {
        return Err(Error::Empty);
    }
    if data.len() > MAX_PART {
        return Err(Error::TooLarge);
    }
    let id: BytesN<32> = env.crypto().sha256(&data).into();
    if temp {
        if !env.storage().temporary().has(&id) {
            env.storage().temporary().set(&id, &data);
        }
    } else if !env.storage().persistent().has(&id) {
        env.storage().persistent().set(&id, &data);
    }
    extend(env, &id, ledgers, temp);
    keep_contract(env);
    Ok(id)
}

fn extend(env: &Env, id: &BytesN<32>, ledgers: u32, temp: bool) {
    let ledgers = ledgers.min(env.storage().max_ttl());
    if ledgers == 0 {
        return;
    }
    if temp {
        env.storage().temporary().extend_ttl(id, ledgers, ledgers);
    } else {
        env.storage().persistent().extend_ttl(id, ledgers, ledgers);
    }
}

// Even a contract this small costs about 12 XLM a year to keep, and one day of that
// is more than most of the files in it. So whoever deploys it pays in advance, see
// scripts/deploy.sh. Only if that is about to run out does every call buy one more
// day. Files do not depend on this: they can be read while the contract sleeps.
fn keep_contract(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl_with_limits(5 * DAY, 1, DAY);
}
