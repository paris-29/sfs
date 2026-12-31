extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::StellarAssetClient,
    vec,
};
use std::vec::Vec as StdVec;

const EPOCH: u32 = 10;
const SAMPLES: u32 = 4;

/// Straightforward Merkle tree, written independently of the verifier.
struct Shard {
    data: StdVec<[u8; 128]>,
    levels: StdVec<StdVec<BytesN<32>>>,
}

impl Shard {
    fn new(env: &Env, leaves: usize, tag: u8) -> Self {
        let data: StdVec<[u8; 128]> = (0..leaves)
            .map(|i| {
                let mut d = [tag; 128];
                d[..8].copy_from_slice(&(i as u64).to_le_bytes());
                d
            })
            .collect();
        let mut levels = std::vec![data
            .iter()
            .map(|d| {
                let mut b = Bytes::from_array(env, &[0]);
                b.extend_from_array(d);
                env.crypto().sha256(&b).into()
            })
            .collect::<StdVec<BytesN<32>>>()];
        while levels.last().unwrap().len() > 1 {
            let next = levels
                .last()
                .unwrap()
                .chunks(2)
                .map(|p| match p {
                    [l, r] => {
                        let mut b = Bytes::from_array(env, &[1]);
                        b.append(&l.clone().into());
                        b.append(&r.clone().into());
                        env.crypto().sha256(&b).into()
                    }
                    _ => p[0].clone(),
                })
                .collect();
            levels.push(next);
        }
        Shard { data, levels }
    }

    fn root(&self) -> BytesN<32> {
        self.levels.last().unwrap()[0].clone()
    }

    fn proof(&self, env: &Env, index: u64) -> Bytes {
        let mut out = Bytes::from_array(env, &self.data[index as usize]);
        let mut i = index as usize;
        for level in &self.levels[..self.levels.len() - 1] {
            if let Some(s) = level.get(i ^ 1) {
                out.append(&s.clone().into());
            }
            i /= 2;
        }
        out
    }
}

struct T {
    env: Env,
    sfs: SfsClient<'static>,
    token: TokenClient<'static>,
    client: Address,
    provider: Address,
    shard: Shard,
    next_id: std::cell::Cell<u64>,
}

impl T {
    fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_sequence_number(100);
        let asset = env.register_stellar_asset_contract_v2(Address::generate(&env));
        let mint = StellarAssetClient::new(&env, &asset.address());
        let id = env.register(Sfs, (asset.address(), EPOCH, SAMPLES));
        let sfs = SfsClient::new(&env, &id);
        let client = Address::generate(&env);
        let provider = Address::generate(&env);
        mint.mint(&client, &1_000_000);
        mint.mint(&provider, &1_000_000);
        sfs.register(
            &provider,
            &String::from_str(&env, "http://node"),
            &2,
            &5,
            &1_000_000,
        );
        sfs.deposit(&provider, &10_000);
        let shard = Shard::new(&env, 13, 7);
        let token = TokenClient::new(&env, &asset.address());
        T {
            env,
            sfs,
            token,
            client,
            provider,
            shard,
            next_id: Default::default(),
        }
    }

    fn terms(&self) -> Terms {
        Terms {
            root: self.shard.root(),
            size: 13 * 128,
            epochs: 5,
            price: 100,
            collateral: 900,
            max_missed: 2,
            accept_by: self.sfs.epoch() + 3,
        }
    }

    fn offer(&self, terms: &Terms) -> u64 {
        self.try_offer(&self.provider, terms).unwrap()
    }

    fn try_offer(&self, provider: &Address, terms: &Terms) -> Result<u64, Error> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let offer = Offer {
            id,
            provider: provider.clone(),
            terms: terms.clone(),
        };
        match self
            .sfs
            .try_create_deals(&self.client, &vec![&self.env, offer])
        {
            Ok(_) => Ok(id),
            Err(e) => Err(e.unwrap()),
        }
    }

    fn active(&self) -> u64 {
        let id = self.offer(&self.terms());
        self.sfs.accept_deal(&id);
        id
    }

    fn next_epoch(&self) {
        let l = self.env.ledger().sequence();
        self.env.ledger().set_sequence_number(l + EPOCH);
    }

    fn proof(&self, id: u64) -> Bytes {
        let mut out = Bytes::new(&self.env);
        for i in self.sfs.challenge(&id).iter() {
            out.append(&self.shard.proof(&self.env, i));
        }
        out
    }

    fn proofs(&self, id: u64) -> Vec<Proof> {
        let data = self.proof(id);
        vec![&self.env, Proof { id, data }]
    }

    fn prove(&self, id: u64) {
        self.sfs.poke();
        self.sfs.prove(&self.proofs(id));
    }
}

#[test]
fn full_term_pays_provider_and_returns_collateral() {
    let t = T::new();
    let id = t.active();
    assert_eq!(t.sfs.balance(&t.provider), 9_100);
    assert_eq!(t.token.balance(&t.client), 999_500);
    for _ in 0..5 {
        t.next_epoch();
        t.prove(id);
    }
    t.next_epoch();
    assert_eq!(t.sfs.settle(&id), Status::Completed);
    assert_eq!(t.sfs.balance(&t.provider), 10_500);
    assert_eq!(t.sfs.balance(&t.client), 0);
    assert_eq!(t.sfs.provider(&t.provider).used, 0);
    t.sfs.withdraw(&t.provider, &10_500);
    assert_eq!(t.token.balance(&t.provider), 1_000_500);
    assert_eq!(t.token.balance(&t.sfs.address), 0);
}

#[test]
fn tolerated_misses_are_refunded_and_slashed() {
    let t = T::new();
    let id = t.active();
    t.next_epoch();
    t.prove(id);
    t.next_epoch(); // missed
    t.next_epoch();
    t.prove(id);
    // Settling part-way must not change the final outcome.
    assert_eq!(t.sfs.settle(&id), Status::Active);
    assert_eq!(t.sfs.balance(&t.client), 100 + 300);
    assert_eq!(t.sfs.settle(&id), Status::Active);
    assert_eq!(t.sfs.balance(&t.client), 400);
    t.next_epoch();
    t.prove(id);
    t.next_epoch(); // missed
    t.next_epoch();
    assert_eq!(t.sfs.settle(&id), Status::Completed);
    assert_eq!(t.sfs.balance(&t.client), 2 * (100 + 300));
    assert_eq!(t.sfs.balance(&t.provider), 10_000 + 3 * 100 - 2 * 300);
}

#[test]
fn too_many_misses_fail_the_deal() {
    let t = T::new();
    let id = t.active();
    t.next_epoch();
    t.prove(id);
    for _ in 0..4 {
        t.next_epoch();
    }
    t.sfs.poke();
    assert_eq!(t.sfs.try_prove(&t.proofs(id)), Err(Ok(Error::DealFailed)));
    assert_eq!(t.sfs.settle(&id), Status::Failed);
    assert_eq!(t.sfs.balance(&t.client), 400 + 900);
    assert_eq!(t.sfs.balance(&t.provider), 9_100 + 100);
    assert_eq!(t.sfs.try_settle(&id), Err(Ok(Error::WrongStatus)));
    assert_eq!(t.sfs.provider(&t.provider).used, 0);
}

#[test]
fn the_record_of_a_provider_is_public_and_stays() {
    let t = T::new();
    let record = || {
        let p = t.sfs.provider(&t.provider);
        (p.kept, p.failed)
    };
    assert_eq!(record(), (0, 0));
    let good = t.active();
    let bad = t.active();
    for _ in 0..5 {
        t.next_epoch();
        t.prove(good);
    }
    t.next_epoch();
    t.sfs.settle(&good);
    assert_eq!(record(), (1, 0));
    t.sfs.settle(&bad);
    assert_eq!(record(), (1, 1));
    // A cancelled offer says nothing about the provider.
    let id = t.offer(&t.terms());
    t.sfs.cancel_deal(&id);
    // A new listing does not wipe the slate.
    let url = String::from_str(&t.env, "http://new");
    t.sfs.register(&t.provider, &url, &0, &1, &1);
    assert_eq!(record(), (1, 1));
}

#[test]
fn proof_timing_is_enforced() {
    let t = T::new();
    let id = t.active();
    t.sfs.poke();
    assert_eq!(t.sfs.try_prove(&t.proofs(id)), Err(Ok(Error::NotStarted)));
    let stale = t.proofs(id);
    t.next_epoch();
    assert_eq!(t.sfs.try_prove(&stale), Err(Ok(Error::NoBeacon)));
    t.prove(id);
    assert_eq!(
        t.sfs.try_prove(&t.proofs(id)),
        Err(Ok(Error::AlreadyProven))
    );
    for _ in 0..5 {
        t.next_epoch();
    }
    t.sfs.poke();
    assert_eq!(t.sfs.try_prove(&t.proofs(id)), Err(Ok(Error::DealEnded)));
}

#[test]
fn bad_proofs_are_rejected() {
    let t = T::new();
    let id = t.active();
    t.next_epoch();
    t.sfs.poke();
    let good = t.proof(id);
    let submit = |data: Bytes| t.sfs.try_prove(&vec![&t.env, Proof { id, data }]);
    let reject = |data| assert_eq!(submit(data), Err(Ok(Error::InvalidProof)));

    reject(Bytes::new(&t.env));
    // Every part matters: leaves and hashes, first and last.
    for at in [0, 127, 128, good.len() / 2, good.len() - 1] {
        let mut bad = good.clone();
        bad.set(at, bad.get(at).unwrap() ^ 1);
        reject(bad);
    }
    let mut long = good.clone();
    long.push_back(0);
    reject(long);
    let mut short = good.clone();
    short.pop_back();
    reject(short);

    // Right data, wrong positions.
    let mut wrong = Bytes::new(&t.env);
    for i in t.sfs.challenge(&id).iter() {
        wrong.append(&t.shard.proof(&t.env, (i + 1) % 13));
    }
    reject(wrong);

    submit(good).unwrap().unwrap();
}

#[test]
fn proofs_can_be_batched() {
    let t = T::new();
    let (a, b) = (t.active(), t.active());
    t.next_epoch();
    t.sfs.poke();
    let proof = |id| Proof {
        id,
        data: t.proof(id),
    };
    // One bad proof undoes the rest, and a deal counts once.
    let mut bad = proof(b);
    bad.data.set(0, bad.data.get(0).unwrap() ^ 1);
    assert_eq!(
        t.sfs.try_prove(&vec![&t.env, proof(a), bad]),
        Err(Ok(Error::InvalidProof))
    );
    assert_eq!(
        t.sfs.try_prove(&vec![&t.env, proof(a), proof(a)]),
        Err(Ok(Error::AlreadyProven))
    );
    assert_eq!(t.sfs.deal(&a).proven, 0);
    t.sfs.prove(&vec![&t.env, proof(a), proof(b)]);
    assert_eq!((t.sfs.deal(&a).proven, t.sfs.deal(&b).proven), (1, 1));
}

#[test]
fn poke_is_fixed_within_an_epoch() {
    let t = T::new();
    let a = t.sfs.poke();
    assert_eq!(t.sfs.poke(), a);
    t.next_epoch();
    let b = t.sfs.poke();
    assert_ne!(a.seed, b.seed);
    assert_eq!(b.epoch, a.epoch + 1);
}

#[test]
fn same_shard_gets_different_challenges_per_deal() {
    let t = T::new();
    let (a, b) = (t.active(), t.active());
    t.next_epoch();
    t.sfs.poke();
    assert_ne!(t.sfs.challenge(&a), t.sfs.challenge(&b));
}

#[test]
fn offers_can_be_cancelled_until_accepted() {
    let t = T::new();
    let id = t.offer(&t.terms());
    t.sfs.cancel_deal(&id);
    assert_eq!(t.sfs.balance(&t.client), 500);
    assert_eq!(t.sfs.try_accept_deal(&id), Err(Ok(Error::WrongStatus)));
    assert_eq!(t.sfs.try_cancel_deal(&id), Err(Ok(Error::WrongStatus)));
    let id = t.active();
    assert_eq!(t.sfs.try_cancel_deal(&id), Err(Ok(Error::WrongStatus)));
}

#[test]
fn accepting_needs_time_capacity_and_collateral() {
    let t = T::new();
    let id = t.offer(&Terms {
        collateral: 10_001,
        ..t.terms()
    });
    assert_eq!(
        t.sfs.try_accept_deal(&id),
        Err(Ok(Error::InsufficientBalance))
    );
    let id = t.offer(&Terms {
        size: 1024 * 1024,
        ..t.terms()
    });
    assert_eq!(t.sfs.try_accept_deal(&id), Err(Ok(Error::CapacityExceeded)));
    // The failed attempts must not have reserved anything.
    assert_eq!(t.sfs.provider(&t.provider).used, 0);

    let id = t.offer(&t.terms());
    for _ in 0..4 {
        t.next_epoch();
    }
    assert_eq!(t.sfs.try_accept_deal(&id), Err(Ok(Error::OfferExpired)));
}

#[test]
fn bad_terms_are_rejected() {
    let t = T::new();
    let good = t.terms();
    for bad in [
        Terms {
            size: 0,
            ..good.clone()
        },
        Terms {
            size: 1000,
            ..good.clone()
        },
        Terms {
            epochs: 0,
            ..good.clone()
        },
        Terms {
            max_missed: 5,
            ..good.clone()
        },
        Terms {
            price: -1,
            ..good.clone()
        },
        Terms {
            collateral: -1,
            ..good.clone()
        },
    ] {
        assert_eq!(t.try_offer(&t.provider, &bad), Err(Error::InvalidTerms));
    }
    for bad in [
        Terms {
            price: i128::MAX,
            ..good.clone()
        },
        Terms {
            accept_by: u32::MAX,
            ..good.clone()
        },
        Terms {
            epochs: u32::MAX / EPOCH,
            ..good.clone()
        },
    ] {
        assert_eq!(t.try_offer(&t.provider, &bad), Err(Error::Overflow));
    }
    assert_eq!(t.try_offer(&t.client, &good), Err(Error::ProviderNotFound));
}

#[test]
fn batches_are_all_or_nothing() {
    let t = T::new();
    let offer = |id, terms| Offer {
        id,
        provider: t.provider.clone(),
        terms,
    };
    let mut bad = t.terms();
    bad.size = 1;
    let before = t.token.balance(&t.client);
    let try_create = |offers| t.sfs.try_create_deals(&t.client, &offers);
    assert_eq!(
        try_create(vec![&t.env, offer(1, t.terms()), offer(2, bad)]),
        Err(Ok(Error::InvalidTerms))
    );
    assert_eq!(t.sfs.try_deal(&1), Err(Ok(Error::DealNotFound)));
    assert_eq!(
        try_create(vec![&t.env, offer(3, t.terms()), offer(3, t.terms())]),
        Err(Ok(Error::IdTaken))
    );
    assert_eq!(t.token.balance(&t.client), before);

    try_create(vec![&t.env, offer(1, t.terms()), offer(2, t.terms())])
        .unwrap()
        .unwrap();
    assert_eq!(t.token.balance(&t.client), before - 1000);
    assert_eq!(
        try_create(vec![&t.env, offer(2, t.terms())]),
        Err(Ok(Error::IdTaken))
    );
}

#[test]
fn head_updates_are_compare_and_swap() {
    let t = T::new();
    assert_eq!(t.sfs.head(&t.client), None);
    let data = Bytes::from_array(&t.env, &[1, 2, 3]);
    assert_eq!(t.sfs.set_head(&t.client, &0, &data), 1);
    assert_eq!(
        t.sfs.try_set_head(&t.client, &0, &data),
        Err(Ok(Error::VersionConflict))
    );
    assert_eq!(t.sfs.set_head(&t.client, &1, &data), 2);
    assert_eq!(t.sfs.head(&t.client).unwrap().version, 2);
    assert_eq!(
        t.sfs
            .try_set_head(&t.client, &2, &Bytes::from_array(&t.env, &[0; 1025])),
        Err(Ok(Error::TooLarge))
    );
}

#[test]
fn balances_cannot_go_negative() {
    let t = T::new();
    assert_eq!(
        t.sfs.try_withdraw(&t.provider, &10_001),
        Err(Ok(Error::InsufficientBalance))
    );
    for n in [0, -1] {
        assert_eq!(
            t.sfs.try_withdraw(&t.provider, &n),
            Err(Ok(Error::InvalidAmount))
        );
        assert_eq!(
            t.sfs.try_deposit(&t.provider, &n),
            Err(Ok(Error::InvalidAmount))
        );
    }
}

#[test]
fn privileged_calls_need_the_right_signature() {
    let t = T::new();
    let id = t.offer(&t.terms());
    let e = &t.env;
    e.set_auths(&[]);
    assert!(t.sfs.try_accept_deal(&id).is_err());
    assert!(t.sfs.try_cancel_deal(&id).is_err());
    assert!(t.sfs.try_deposit(&t.client, &1).is_err());
    assert!(t.sfs.try_withdraw(&t.provider, &1).is_err());
    assert!(t.sfs.try_set_head(&t.client, &0, &Bytes::new(e)).is_err());
    assert!(t
        .sfs
        .try_register(&t.provider, &String::from_str(e, "x"), &1, &1, &1)
        .is_err());
    assert!(t.sfs.try_create_deals(&t.client, &vec![e]).is_err());
}

#[test]
fn providers_are_listed_once() {
    let t = T::new();
    let ep = String::from_str(&t.env, "http://new");
    t.sfs.register(&t.provider, &ep, &2, &9, &5);
    let other = Address::generate(&t.env);
    t.sfs.register(&other, &ep, &1, &1, &1);
    let all = t.sfs.providers(&0, &50);
    assert_eq!(all.len(), 2);
    assert_eq!(all.get(0).unwrap().provider.price, 9);
    assert_eq!(t.sfs.providers(&1, &50).get(0).unwrap().address, other);
    assert_eq!(t.sfs.providers(&7, &50).len(), 0);
}

/// Proofs verify for every leaf of trees of every small size.
#[test]
fn merkle_verifies_all_shapes() {
    let env = Env::default();
    env.cost_estimate().budget().reset_unlimited();
    for n in 1..=20usize {
        let s = Shard::new(&env, n, 3);
        for i in 0..n as u64 {
            let p = s.proof(&env, i);
            let check = |j| merkle::verify(&env, &s.root(), n as u64, j, &p, 0);
            assert_eq!(check(i), Some(p.len()));
            assert!((0..n as u64).all(|j| j == i || check(j).is_none()));
        }
    }
}

/// Same vector as `sfs-core/src/merkle.rs`. If one side changes, a test fails.
#[test]
fn merkle_matches_the_client() {
    let env = Env::default();
    env.cost_estimate().budget().reset_unlimited();
    let root = Shard::new(&env, 96, 7).root().to_array();
    let hex: std::string::String = root.iter().map(|b| std::format!("{b:02x}")).collect();
    assert_eq!(hex, include_str!("../../../testdata/merkle96.txt").trim());
}

/// Random deals, proofs, misses and settlements. After every step the contract
/// must hold exactly what it owes, and settling often must equal settling once.
#[test]
fn money_is_conserved() {
    // Small xorshift, so failures reproduce.
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    for _ in 0..12 {
        let t = T::new();
        t.env.cost_estimate().budget().reset_unlimited();
        let mut ids = StdVec::new();
        for _ in 0..4 {
            let epochs = 1 + rnd(6) as u32;
            let terms = Terms {
                epochs,
                price: rnd(50) as i128,
                collateral: rnd(1000) as i128,
                max_missed: rnd(epochs as u64) as u32,
                ..t.terms()
            };
            ids.push(t.offer(&terms));
        }
        for _ in 0..12 {
            for id in &ids {
                match rnd(6) {
                    0 => drop(t.sfs.try_accept_deal(id)),
                    1 => drop(t.sfs.try_settle(id)),
                    2 if rnd(4) == 0 => drop(t.sfs.try_cancel_deal(id)),
                    3..=5 => {
                        t.sfs.poke();
                        drop(t.sfs.try_prove(&t.proofs(*id)));
                    }
                    _ => {}
                }
            }
            check(&t, &ids);
            t.next_epoch();
        }
        for _ in 0..8 {
            t.next_epoch();
        }
        for id in &ids {
            let _ = t.sfs.try_settle(id);
            let _ = t.sfs.try_cancel_deal(id);
            let d = t.sfs.deal(id);
            assert!(!matches!(d.status, Status::Active | Status::Pending));
        }
        check(&t, &ids);
        let owed = t.sfs.balance(&t.client) + t.sfs.balance(&t.provider);
        assert_eq!(t.token.balance(&t.sfs.address), owed);
        assert_eq!(t.sfs.provider(&t.provider).used, 0);
    }

    fn check(t: &T, ids: &[u64]) {
        let mut owed = t.sfs.balance(&t.client) + t.sfs.balance(&t.provider);
        for id in ids {
            let d = t.sfs.deal(id);
            let penalty = d.terms.collateral / (d.terms.max_missed as i128 + 1);
            owed += match d.status {
                Status::Pending => d.terms.price * d.terms.epochs as i128,
                Status::Active => {
                    d.terms.price * (d.terms.epochs - d.paid - d.missed) as i128
                        + d.terms.collateral
                        - penalty * d.missed as i128
                }
                _ => 0,
            };
        }
        assert_eq!(t.token.balance(&t.sfs.address), owed);
    }
}

#[test]
fn a_packed_deal_is_the_same_deal() {
    let env = Env::default();
    let mut status = [
        Status::Pending,
        Status::Active,
        Status::Completed,
        Status::Failed,
        Status::Cancelled,
    ]
    .into_iter()
    .cycle();
    // Extremes, and a different value in every field so that none can swap places.
    for (n, size, amount) in [(1, 128, 5), (u32::MAX - 20, u64::MAX - 127, i128::MAX - 1)] {
        for _ in 0..5 {
            let deal = Deal {
                client: Address::generate(&env),
                provider: Address::generate(&env),
                terms: Terms {
                    root: BytesN::from_array(&env, &[7; 32]),
                    size,
                    epochs: n,
                    price: amount,
                    collateral: amount + 1,
                    max_missed: n + 1,
                    accept_by: n + 2,
                },
                status: status.next().unwrap(),
                start: n + 3,
                proven: n + 4,
                proven_through: n + 5,
                paid: n + 6,
                missed: n + 7,
            };
            assert_eq!(Deal::from(Record::from(deal.clone())), deal);
        }
    }
}
