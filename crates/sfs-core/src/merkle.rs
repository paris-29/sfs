//! Merkle commitment to a shard.
//!
//! Must stay byte-for-byte compatible with `contracts/sfs/src/merkle.rs`:
//!
//! * leaf = sha256(0x00 || 1024 bytes)
//! * node = sha256(0x01 || left || right)
//! * an unpaired node at the end of a level moves up unchanged

use sha2::{Digest, Sha256};

pub const LEAF_SIZE: usize = 1024;

pub type Hash = [u8; 32];

fn leaf(data: &[u8]) -> Hash {
    Sha256::new()
        .chain_update([0])
        .chain_update(data)
        .finalize()
        .into()
}

fn node(left: &Hash, right: &Hash) -> Hash {
    Sha256::new()
        .chain_update([1])
        .chain_update(left)
        .chain_update(right)
        .finalize()
        .into()
}

fn parents(level: &[Hash]) -> Vec<Hash> {
    level
        .chunks(2)
        .map(|pair| match pair {
            [l, r] => node(l, r),
            _ => pair[0],
        })
        .collect()
}

/// Leaf hashes of a shard: 32 bytes of memory per KiB of data.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Tree {
    leaves: Vec<Hash>,
}

impl Tree {
    /// Adds data. Its length must be a multiple of [`LEAF_SIZE`].
    pub fn push(&mut self, data: &[u8]) {
        assert!(data.len().is_multiple_of(LEAF_SIZE), "partial leaf");
        self.leaves.extend(data.chunks_exact(LEAF_SIZE).map(leaf));
    }

    pub fn len(&self) -> u64 {
        self.leaves.len() as u64
    }

    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    pub fn root(&self) -> Option<Hash> {
        let mut level = parents(&self.leaves);
        while level.len() > 1 {
            level = parents(&level);
        }
        level.first().copied()
    }

    /// Sibling hashes for each of `indices`, bottom to top, concatenated.
    pub fn paths(&self, indices: &[u64]) -> Vec<Vec<u8>> {
        let mut out = vec![Vec::new(); indices.len()];
        let mut add = |level: &[Hash], depth: u32| {
            for (path, index) in out.iter_mut().zip(indices) {
                if let Some(sibling) = level.get((index >> depth) as usize ^ 1) {
                    path.extend_from_slice(sibling);
                }
            }
        };
        if self.leaves.len() > 1 {
            add(&self.leaves, 0);
        }
        let mut level = parents(&self.leaves);
        let mut depth = 1;
        while level.len() > 1 {
            add(&level, depth);
            level = parents(&level);
            depth += 1;
        }
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.leaves.concat()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (leaves, rest) = bytes.as_chunks::<32>();
        rest.is_empty().then(|| Tree {
            leaves: leaves.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shard(leaves: u64) -> Vec<u8> {
        (0..leaves)
            .flat_map(|i| [&i.to_le_bytes()[..], &[7; LEAF_SIZE - 8]].concat())
            .collect()
    }

    fn tree(data: &[u8]) -> Tree {
        let mut t = Tree::default();
        t.push(data);
        t
    }

    /// Mirrors the contract's verifier.
    fn verify(root: Hash, leaves: u64, mut index: u64, data: &[u8], path: &[u8]) -> bool {
        let mut hash = leaf(data);
        let mut width = leaves;
        let mut path = path.chunks(32);
        while width > 1 {
            if index ^ 1 < width {
                let sibling: Hash = path.next().unwrap().try_into().unwrap();
                hash = if index & 1 == 0 {
                    node(&hash, &sibling)
                } else {
                    node(&sibling, &hash)
                };
            }
            index /= 2;
            width = width.div_ceil(2);
        }
        path.next().is_none() && hash == root
    }

    /// Same vector as the contract's tests.
    #[test]
    fn matches_the_contract() {
        let root = tree(&shard(13)).root().unwrap();
        let expected = include_str!("../../../testdata/merkle13.txt");
        assert_eq!(hex::encode(root), expected.trim());
    }

    #[test]
    fn proves_every_leaf() {
        for n in 1..70 {
            let data = shard(n);
            let t = tree(&data);
            let all: Vec<u64> = (0..n).collect();
            for (i, path) in all.iter().zip(t.paths(&all)) {
                let at = *i as usize * LEAF_SIZE;
                let leaf = &data[at..at + LEAF_SIZE];
                assert!(verify(t.root().unwrap(), n, *i, leaf, &path), "{i} of {n}");
            }
        }
    }

    #[test]
    fn serialises() {
        let t = tree(&shard(5));
        assert_eq!(Tree::from_bytes(&t.to_bytes()), Some(t));
        assert_eq!(Tree::from_bytes(&[0; 31]), None);
        assert_eq!(Tree::default().root(), None);
    }
}
