//! Links.
//!
//! A link says on which network and in which contract something is, and holds
//! the key to it. `sfs fetch` and the website both take one. Whoever has it can
//! read the files, and there is no way to take that back.

use crate::{
    Error, Result,
    index::{File, Home, Index, Object},
    keys::ObjectKey,
    merkle::Hash,
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PREFIX: &str = "sfs2:";
const PREFIX_V1: &str = "sfs1:";

/// First bytes of a network's id. Enough to notice a mix-up.
pub type Network = [u8; 4];

pub fn network(passphrase: &str) -> Network {
    Sha256::digest(passphrase)[..4]
        .try_into()
        .expect("four bytes")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub network: Network,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Item {
    /// On the ledger. The names of the files are inside, so this is short.
    Ledger {
        contract: Hash,
        id: Hash,
        key: ObjectKey,
    },
    /// On storage nodes.
    Nodes {
        /// The contract that has the deals.
        contract: Hash,
        object: Object,
        files: Vec<(String, File)>,
    },
}

/// A link that was read back.
#[derive(Debug, PartialEq)]
pub enum Parsed {
    Link(Link),
    /// From before links said where they lead. The reader has to know.
    V1(Index),
}

impl Link {
    /// `deals` is the contract that has the deals of objects on nodes.
    pub fn new(network: Network, deals: Hash, shared: Vec<(Object, Vec<(String, File)>)>) -> Self {
        let items = shared
            .into_iter()
            .map(|(object, files)| match object.home {
                Home::Ledger { contract, id } => Item::Ledger {
                    contract,
                    id,
                    key: object.key,
                },
                Home::Nodes { .. } => Item::Nodes {
                    contract: deals,
                    object,
                    files,
                },
            })
            .collect();
        Self { network, items }
    }

    pub fn parse(text: &str) -> Result<Parsed> {
        let text = text.trim();
        // The website puts links behind its own address.
        let text = text.rsplit_once('#').map_or(text, |(_, link)| link);
        if let Some(v1) = text.strip_prefix(PREFIX_V1) {
            return Index::from_share_v1(&unhex(v1).ok_or_else(not_a_link)?).map(Parsed::V1);
        }
        let bytes = text
            .strip_prefix(PREFIX)
            .and_then(|t| BASE64.decode(t).ok())
            .ok_or_else(not_a_link)?;
        let link: Link = postcard::from_bytes(&bytes).map_err(|_| not_a_link())?;
        for item in &link.items {
            if let Item::Nodes { object, files, .. } = item {
                Index::from_shared(vec![(object.clone(), files.clone())])?;
                if !matches!(object.home, Home::Nodes { .. }) {
                    return Err(not_a_link());
                }
            }
        }
        Ok(Parsed::Link(link))
    }
}

impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bytes = postcard::to_stdvec(self).expect("this is plain data");
        write!(f, "{PREFIX}{}", BASE64.encode(bytes))
    }
}

fn not_a_link() -> Error {
    Error::Link
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Layout;

    fn shared() -> Vec<(Object, Vec<(String, File)>)> {
        let file = |len| File {
            object: 0,
            offset: 0,
            len,
            executable: false,
        };
        vec![
            (
                Object {
                    key: ObjectKey([1; 32]),
                    len: 9,
                    home: Home::Ledger {
                        contract: [2; 32],
                        id: [3; 32],
                    },
                },
                vec![("page/index.html".into(), file(9))],
            ),
            (
                Object {
                    key: ObjectKey([4; 32]),
                    len: 5,
                    home: Home::Nodes {
                        layout: Layout { k: 1, n: 2 },
                        deals: vec![7, 8],
                    },
                },
                vec![("page/big.png".into(), file(5))],
            ),
        ]
    }

    #[test]
    fn round_trip() {
        let link = Link::new(network("test"), [9; 32], shared());
        let text = link.to_string();
        assert_eq!(Link::parse(&text).unwrap(), Parsed::Link(link.clone()));
        let on_site = format!(" https://example.org/open/#{text}\n");
        assert_eq!(Link::parse(&on_site).unwrap(), Parsed::Link(link));
    }

    #[test]
    fn links_to_the_ledger_are_short_and_name_no_files() {
        let link = Link::new(network("test"), [9; 32], shared()[..1].to_vec());
        assert!(link.to_string().len() <= 145, "{}", link.to_string().len());
        assert!(matches!(link.items[..], [Item::Ledger { .. }]));
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [
            "", "sfs2:", "sfs2:!!", "sfs1:0", "sfs1:zz", "sfs3:AA", "sfs1:é",
        ] {
            assert!(Link::parse(bad).is_err(), "{bad:?}");
        }
        let mut wrong = shared();
        wrong[1].1[0].1.len = 6;
        let link = Link::new(network("test"), [9; 32], wrong);
        assert!(
            Link::parse(&link.to_string()).is_err(),
            "outside its object"
        );
    }
}
