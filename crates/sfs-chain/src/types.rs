//! Mirrors of the contract's types. See `contracts/sfs/src/types.rs`.

use crate::{
    Address, Result,
    val::{FromVal, field, has_field, unexpected},
};
use stellar_xdr::ScVal;

#[derive(Clone, Debug)]
pub struct Config {
    pub token: Address,
    pub genesis: u32,
    pub epoch_ledgers: u32,
    pub samples: u32,
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub endpoint: String,
    /// Per deal per epoch.
    pub base: i128,
    /// Per MiB per epoch, on top of `base`.
    pub price: i128,
    pub capacity: u64,
    pub used: u64,
    /// Deals kept to the end.
    pub kept: u32,
    /// Deals that failed.
    pub failed: u32,
}

#[derive(Clone, Debug)]
pub struct ProviderInfo {
    pub address: Address,
    pub provider: Provider,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Terms {
    pub root: [u8; 32],
    pub size: u64,
    pub epochs: u32,
    pub price: i128,
    pub collateral: i128,
    pub max_missed: u32,
    pub accept_by: u32,
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub id: u64,
    pub provider: Address,
    pub terms: Terms,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Active,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Deal {
    pub client: Address,
    pub provider: Address,
    pub terms: Terms,
    pub status: Status,
    pub start: u32,
    pub proven: u32,
    pub proven_through: u32,
    pub paid: u32,
    pub missed: u32,
}

impl Provider {
    /// Asking price per epoch for a shard of `size` bytes, rounded up. `None`
    /// if it is out of range.
    pub fn quote(&self, size: u64) -> Option<i128> {
        let mib = i128::from(crate::MIB);
        let total = self.price.checked_mul(size.into())?.checked_add(mib - 1)?;
        self.base.checked_add(total / mib)
    }
}

impl Deal {
    /// First epoch after the deal.
    pub fn end(&self) -> u32 {
        self.start + self.terms.epochs
    }
}

#[derive(Clone, Debug)]
pub struct Beacon {
    pub epoch: u32,
}

#[derive(Clone, Debug)]
pub struct Head {
    pub version: u32,
    pub data: Vec<u8>,
}

impl Offer {
    #[cfg(feature = "client")]
    pub(crate) fn to_val(&self) -> Result<ScVal> {
        use crate::val;
        let t = &self.terms;
        let terms = val::map(vec![
            ("root", val::bytes(t.root.to_vec())?),
            ("size", t.size.into()),
            ("epochs", t.epochs.into()),
            ("price", t.price.into()),
            ("collateral", t.collateral.into()),
            ("max_missed", t.max_missed.into()),
            ("accept_by", t.accept_by.into()),
        ])?;
        val::map(vec![
            ("id", self.id.into()),
            ("provider", (&self.provider).into()),
            ("terms", terms),
        ])
    }
}

macro_rules! from_struct {
    ($($t:ident { $($f:ident),* })*) => {$(
        impl FromVal for $t {
            fn from_val(v: &ScVal) -> Result<Self> {
                Ok($t { $($f: field(v, stringify!($f))?),* })
            }
        }
    )*};
}

from_struct! {
    Config { token, genesis, epoch_ledgers, samples }
    ProviderInfo { address, provider }
    Terms { root, size, epochs, price, collateral, max_missed, accept_by }
    Deal { client, provider, terms, status, start, proven, proven_through, paid, missed }
    Beacon { epoch }
    Head { version, data }
}

impl FromVal for Provider {
    fn from_val(v: &ScVal) -> Result<Self> {
        // The first deployment did not count.
        let count = |name| {
            if has_field(v, name) {
                field(v, name)
            } else {
                Ok(0)
            }
        };
        Ok(Provider {
            endpoint: field(v, "endpoint")?,
            base: field(v, "base")?,
            price: field(v, "price")?,
            capacity: field(v, "capacity")?,
            used: field(v, "used")?,
            kept: count("kept")?,
            failed: count("failed")?,
        })
    }
}

impl FromVal for Status {
    fn from_val(v: &ScVal) -> Result<Self> {
        Ok(match u32::from_val(v)? {
            0 => Status::Pending,
            1 => Status::Active,
            2 => Status::Completed,
            3 => Status::Failed,
            4 => Status::Cancelled,
            _ => return Err(unexpected("status", v)),
        })
    }
}

macro_rules! contract_errors {
    ($($code:literal $name:ident $text:literal)*) => {
        /// Errors returned by the contract.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
        pub enum ContractError {
            $(#[error($text)] $name = $code,)*
        }

        impl ContractError {
            /// Looks for a contract error code in the host's error text.
            #[cfg_attr(not(feature = "client"), allow(dead_code))]
            pub(crate) fn find(text: &str) -> Option<Self> {
                let (_, rest) = text.split_once("Error(Contract, #")?;
                match rest.split_once(')')?.0.parse::<u32>().ok()? {
                    $($code => Some(Self::$name),)*
                    _ => None,
                }
            }
        }
    };
}

contract_errors! {
    1 InvalidConfig "invalid contract configuration"
    2 InvalidAmount "the amount must be positive"
    3 InvalidTerms "the deal terms are invalid"
    4 InsufficientBalance "the free balance in the contract is too low"
    5 ProviderNotFound "no such provider"
    6 DealNotFound "no such deal"
    7 WrongStatus "the deal is not in the right state for this"
    8 OfferExpired "the offer has expired"
    9 CapacityExceeded "the provider has no capacity left"
    10 NoBeacon "this epoch has no challenge seed yet"
    11 NotStarted "the deal has not started yet"
    12 DealEnded "the deal has ended"
    13 AlreadyProven "this epoch is already proven"
    14 InvalidProof "the proof is invalid"
    15 DealFailed "the deal has missed too many epochs"
    16 VersionConflict "the index was changed by another device"
    17 TooLarge "the value is too large"
    18 Overflow "the terms are out of range"
    19 IdTaken "the deal id is already in use"
    101 EmptyPart "there is nothing to store"
    102 PartTooLarge "the part does not fit into a ledger entry"
    103 PartNotFound "this was never stored on the ledger"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_round_up() {
        let quote = |base, price, size| {
            Provider {
                endpoint: String::new(),
                base,
                price,
                capacity: 0,
                used: 0,
                kept: 0,
                failed: 0,
            }
            .quote(size)
        };
        assert_eq!(quote(0, 10, crate::MIB), Some(10));
        assert_eq!(quote(7, 10, 1024), Some(8));
        assert_eq!(quote(7, 0, 1024), Some(7));
        assert_eq!(quote(0, i128::MAX, 2), None);
        assert_eq!(quote(i128::MAX, 1, 1), None);
    }
}
