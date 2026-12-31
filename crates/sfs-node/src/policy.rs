//! Which offers this node accepts. The contract enforces the deal itself, this
//! only decides whether it is worth having.

use sfs_chain::{Deal, Provider};

pub struct Policy {
    pub max_epochs: u32,
    pub max_collateral_ratio: u32,
}

impl Policy {
    /// Returns the reason if `deal` should be refused.
    pub fn check(&self, deal: &Deal, listing: &Provider, epoch: u32) -> Result<(), String> {
        let t = &deal.terms;
        if epoch > t.accept_by {
            return Err("the offer has expired".into());
        }
        if t.epochs > self.max_epochs {
            return Err(format!("deals are limited to {} epochs", self.max_epochs));
        }
        let ask = listing.quote(t.size).ok_or("the size is out of range")?;
        if t.price < ask {
            return Err(format!("price {} is below the asking price {ask}", t.price));
        }
        let limit = t
            .price
            .checked_mul(t.epochs.into())
            .and_then(|total| total.checked_mul(self.max_collateral_ratio.into()));
        if limit.is_none_or(|limit| t.collateral > limit) {
            return Err("the collateral is too high for the payment".into());
        }
        if t.max_missed == 0 && t.epochs > 1 {
            return Err("at least one missed epoch must be tolerated".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sfs_chain::{Account, Status, Terms};

    #[test]
    fn only_acceptable_offers_pass() {
        let policy = Policy {
            max_epochs: 50,
            max_collateral_ratio: 2,
        };
        let listing = Provider {
            endpoint: String::new(),
            base: 50,
            price: 75,
            capacity: 0,
            used: 0,
            kept: 0,
            failed: 0,
        };
        let who = Account::from_seed([1; 32]).address();
        let good = Terms {
            root: [0; 32],
            size: 2 << 20,
            epochs: 10,
            price: 200,
            collateral: 4000,
            max_missed: 1,
            accept_by: 7,
        };
        let check = |terms: Terms, epoch| {
            let deal = Deal {
                client: who.clone(),
                provider: who.clone(),
                terms,
                status: Status::Pending,
                start: 0,
                proven: 0,
                proven_through: 0,
                paid: 0,
                missed: 0,
            };
            policy.check(&deal, &listing, epoch).is_ok()
        };
        assert!(check(good.clone(), 7));
        assert!(!check(good.clone(), 8));
        assert!(!check(
            Terms {
                price: 199,
                ..good.clone()
            },
            0
        ));
        assert!(!check(
            Terms {
                epochs: 51,
                ..good.clone()
            },
            0
        ));
        assert!(!check(
            Terms {
                collateral: 4001,
                ..good.clone()
            },
            0
        ));
        assert!(!check(
            Terms {
                max_missed: 0,
                ..good.clone()
            },
            0
        ));
        assert!(!check(
            Terms {
                price: i128::MAX,
                ..good
            },
            0
        ));
    }
}
