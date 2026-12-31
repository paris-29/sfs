extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{storage::Persistent as _, Ledger},
    vec, Address,
};

// Mainnet, December 2026.
const MIN_TTL: u32 = 2_073_600;
const MAX_TTL: u32 = 3_110_400;

fn setup() -> (Env, Address, ShelfClient<'static>) {
    let env = Env::default();
    env.ledger().with_mut(|l| {
        l.sequence_number = 1000;
        l.min_persistent_entry_ttl = MIN_TTL;
        l.max_entry_ttl = MAX_TTL;
    });
    let id = env.register(Shelf, ());
    let client = ShelfClient::new(&env, &id);
    (env, id, client)
}

fn blob(env: &Env, len: u32, fill: u8) -> Bytes {
    Bytes::from_slice(env, &std::vec![fill; len as usize])
}

fn ttl(env: &Env, contract: &Address, id: &BytesN<32>) -> u32 {
    env.as_contract(contract, || env.storage().persistent().get_ttl(id))
}

#[test]
fn a_part_is_filed_under_its_own_hash() {
    let (env, _, shelf) = setup();
    let data = blob(&env, 3000, 7);
    let id = shelf.put(&data, &0);
    let hash: BytesN<32> = env.crypto().sha256(&data).into();
    assert_eq!(id, hash);
    assert_eq!(shelf.get(&id), Some(data));
    assert_eq!(shelf.get(&BytesN::from_array(&env, &[0; 32])), None);
}

#[test]
fn nothing_can_be_replaced_and_repeats_are_harmless() {
    let (env, _, shelf) = setup();
    let a = shelf.put(&blob(&env, 10, 1), &0);
    let b = shelf.put(&blob(&env, 10, 2), &0);
    assert_ne!(a, b);
    assert_eq!(shelf.put(&blob(&env, 10, 1), &0), a);
    assert_eq!(shelf.get(&a), Some(blob(&env, 10, 1)));
}

#[test]
fn size_limits() {
    let (env, _, shelf) = setup();
    assert_eq!(shelf.try_put(&Bytes::new(&env), &0), Err(Ok(Error::Empty)));
    shelf.put(&blob(&env, MAX_PART, 1), &0);
    assert_eq!(
        shelf.try_put(&blob(&env, MAX_PART + 1, 1), &0),
        Err(Ok(Error::TooLarge))
    );
}

#[test]
fn rent_is_bought_only_where_it_is_missing() {
    let (env, contract, shelf) = setup();
    let id = shelf.put(&blob(&env, 10, 1), &100);
    // The network's own minimum is longer than what was asked for.
    assert_eq!(ttl(&env, &contract, &id), MIN_TTL - 1);
    shelf.keep(&vec![&env, id.clone()], &(MIN_TTL + 5));
    assert_eq!(ttl(&env, &contract, &id), MIN_TTL + 5);
    shelf.keep(&vec![&env, id.clone()], &100);
    assert_eq!(ttl(&env, &contract, &id), MIN_TTL + 5);
    // More than the network allows is not an error, just less than asked for.
    shelf.keep(&vec![&env, id.clone()], &u32::MAX);
    let longest = ttl(&env, &contract, &id);
    assert!(longest >= MAX_TTL - 1 && longest <= MAX_TTL, "{longest}");
}

#[test]
fn an_archived_part_comes_back() {
    let (env, contract, shelf) = setup();
    let data = blob(&env, 500, 9);
    let id = shelf.put(&data, &0);
    env.ledger().with_mut(|l| l.sequence_number += MAX_TTL);
    shelf.keep(&vec![&env, id.clone()], &0);
    assert!(ttl(&env, &contract, &id) >= MIN_TTL - 1);
    assert_eq!(shelf.get(&id), Some(data));
}

#[test]
fn unknown_parts_cannot_be_kept() {
    let (env, _, shelf) = setup();
    let id = BytesN::from_array(&env, &[3; 32]);
    assert_eq!(
        shelf.try_keep(&vec![&env, id], &10),
        Err(Ok(Error::NotFound))
    );
}
