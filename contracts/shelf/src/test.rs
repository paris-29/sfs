extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{
        storage::{Persistent as _, Temporary as _},
        Address as _, Ledger,
    },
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
        l.min_temp_entry_ttl = 17_280;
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
    assert!((MAX_TTL - 1..=MAX_TTL).contains(&longest), "{longest}");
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

#[test]
fn a_temporary_part_pays_for_its_own_time_and_then_is_gone() {
    let (env, contract, shelf) = setup();
    let left =
        |id: &BytesN<32>| env.as_contract(&contract, || env.storage().temporary().get_ttl(id));
    let data = blob(&env, 500, 9);
    let id = shelf.put_temp(&data, &(7 * DAY));
    assert_eq!(left(&id), 7 * DAY);
    assert_eq!(shelf.get(&id), Some(data.clone()));
    shelf.keep(&vec![&env, id.clone()], &(9 * DAY));
    assert_eq!(left(&id), 9 * DAY);
    env.ledger().with_mut(|l| l.sequence_number += 9 * DAY + 1);
    assert_eq!(shelf.get(&id), None);
    assert_eq!(
        shelf.try_keep(&vec![&env, id.clone()], &DAY),
        Err(Ok(Error::NotFound))
    );
    assert_eq!(
        shelf.try_put_temp(&Bytes::new(&env), &0),
        Err(Ok(Error::Empty))
    );
    // It can be stored again, and next to that for longer.
    shelf.put_temp(&data, &DAY);
    assert_eq!(shelf.put(&data, &0), id);
    assert_eq!(ttl(&env, &contract, &id), MIN_TTL - 1);
}

mod book {
    use soroban_sdk::{contract, contractimpl, Address, Bytes, Env};
    #[contract]
    pub struct Book;
    #[contractimpl]
    impl Book {
        pub fn set_head(env: Env, owner: Address, version: u32, data: Bytes) -> u32 {
            owner.require_auth();
            assert!(version == 4);
            env.storage().persistent().set(&owner, &data);
            version + 1
        }
        pub fn read(env: Env, owner: Address) -> Option<Bytes> {
            env.storage().persistent().get(&owner)
        }
    }
}

#[test]
fn a_part_and_the_index_are_stored_together_or_not_at_all() {
    let (env, _, shelf) = setup();
    let book = env.register(book::Book, ());
    let reader = book::BookClient::new(&env, &book);
    let owner = Address::generate(&env);
    let (data, index) = (blob(&env, 100, 1), blob(&env, 10, 2));
    let id: BytesN<32> = env.crypto().sha256(&data).into();

    // Nobody else can change the index of `owner`.
    let put = |version| shelf.try_put_listed(&data, &0, &true, &owner, &book, &version, &index);
    assert!(put(4).is_err());
    env.mock_all_auths();
    assert!(put(3).is_err());
    assert_eq!((shelf.get(&id), reader.read(&owner)), (None, None));

    assert_eq!(put(4), Ok(Ok(id.clone())));
    let auths = env.auths();
    assert_eq!(auths.len(), 1);
    // What the owner signs names the index, and does not repeat the part.
    assert_eq!(auths[0].1.sub_invocations.len(), 1);
    assert_eq!(shelf.get(&id), Some(data));
    assert_eq!(reader.read(&owner), Some(index));
}
