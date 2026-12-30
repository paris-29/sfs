//! Merkle commitment to a shard.
//!
//! Must stay byte-for-byte compatible with `contracts/sfs/src/merkle.rs`:
//!
//! * leaf = sha256(0x00 || 128 bytes of data)
//! * node = sha256(0x01 || left || right)
//! * an unpaired node at the end of a level moves up unchanged
//!
//! Small leaves make small proofs, but storing all their hashes would take a
//! quarter of the shard's size. So [`Tree`] keeps one hash per [`CHUNK`], which
//! is under 1%, and the levels below are recomputed from the data when needed.

use sha2::{Digest, Sha256};

pub const LEAF_SIZE: usize = 128;
/// Shard sizes must be multiples of this.
pub const CHUNK: usize = 4096;
const LEAVES_PER_CHUNK: u64 = (CHUNK / LEAF_SIZE) as u64;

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

/// All levels from `bottom` up to the root.
fn levels(bottom: Vec<Hash>) -> Vec<Vec<Hash>> {
    let mut all = vec![bottom];
    while let Some(level) = all.last().filter(|l| l.len() > 1) {
        let parents = level
            .chunks(2)
            .map(|pair| match pair {
                [l, r] => node(l, r),
                _ => pair[0],
            })
            .collect();
        all.push(parents);
    }
    all
}

fn siblings(levels: &[Vec<Hash>], mut index: usize, out: &mut Vec<u8>) {
    for level in levels {
        if level.len() > 1
            && let Some(sibling) = level.get(index ^ 1)
        {
            out.extend_from_slice(sibling);
        }
        index /= 2;
    }
}

fn chunk_levels(chunk: &[u8]) -> Vec<Vec<Hash>> {
    levels(chunk.chunks_exact(LEAF_SIZE).map(leaf).collect())
}

/// Hashes of a shard's chunks: 32 bytes for every 4 KiB of data.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Tree {
    chunks: Vec<Hash>,
}

impl Tree {
    /// Adds data. Its length must be a multiple of [`CHUNK`].
    pub fn push(&mut self, data: &[u8]) {
        assert!(data.len().is_multiple_of(CHUNK), "partial chunk");
        self.chunks.extend(
            data.chunks_exact(CHUNK)
                .map(|c| chunk_levels(c).last().expect("chunks are not empty")[0]),
        );
    }

    /// Bytes covered so far.
    pub fn size(&self) -> u64 {
        self.chunks.len() as u64 * CHUNK as u64
    }

    pub fn root(&self) -> Option<Hash> {
        levels(self.chunks.clone()).last()?.first().copied()
    }

    /// Prepares for making proofs.
    pub fn prover(self) -> Prover {
        Prover(levels(self.chunks))
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.chunks.concat()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (chunks, rest) = bytes.as_chunks::<32>();
        rest.is_empty().then(|| Tree {
            chunks: chunks.to_vec(),
        })
    }
}

pub struct Prover(Vec<Vec<Hash>>);

impl Prover {
    /// Offset of the chunk that is needed to prove leaf `index`.
    pub fn chunk_offset(index: u64) -> u64 {
        index / LEAVES_PER_CHUNK * CHUNK as u64
    }

    /// Proof for leaf `index`: the leaf, then its siblings from bottom to top.
    /// `chunk` is the data at [`Prover::chunk_offset`].
    pub fn prove(&self, index: u64, chunk: &[u8]) -> Vec<u8> {
        let inside = (index % LEAVES_PER_CHUNK) as usize;
        let mut out = chunk[inside * LEAF_SIZE..][..LEAF_SIZE].to_vec();
        siblings(&chunk_levels(chunk), inside, &mut out);
        siblings(&self.0, (index / LEAVES_PER_CHUNK) as usize, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shard(chunks: u64) -> Vec<u8> {
        (0..chunks * LEAVES_PER_CHUNK)
            .flat_map(|i| [&i.to_le_bytes()[..], &[7; LEAF_SIZE - 8]].concat())
            .collect()
    }

    fn tree(data: &[u8]) -> Tree {
        let mut t = Tree::default();
        t.push(data);
        t
    }

    /// Mirrors the contract's verifier.
    fn verify(root: Hash, leaves: u64, mut index: u64, proof: &[u8]) -> bool {
        let (data, path) = proof.split_at(LEAF_SIZE);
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
        let root = tree(&shard(3)).root().unwrap();
        let expected = include_str!("../../../testdata/merkle96.txt");
        assert_eq!(hex::encode(root), expected.trim());
    }

    #[test]
    fn proves_every_leaf() {
        for chunks in 1..12 {
            let data = shard(chunks);
            let t = tree(&data);
            let root = t.root().unwrap();
            let prover = t.prover();
            for i in 0..chunks * LEAVES_PER_CHUNK {
                let chunk = &data[Prover::chunk_offset(i) as usize..][..CHUNK];
                let proof = prover.prove(i, chunk);
                assert_eq!(proof[..8], i.to_le_bytes());
                assert!(verify(root, chunks * LEAVES_PER_CHUNK, i, &proof));
            }
        }
    }

    #[test]
    fn serialises() {
        let t = tree(&shard(5));
        assert_eq!(t.size(), 5 * CHUNK as u64);
        assert_eq!(Tree::from_bytes(&t.to_bytes()), Some(t));
        assert_eq!(Tree::from_bytes(&[0; 31]), None);
        assert_eq!(Tree::default().root(), None);
    }
}
