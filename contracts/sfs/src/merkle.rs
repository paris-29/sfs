//! Merkle proof verification.
//!
//! Must stay byte-for-byte compatible with `sfs-core/src/merkle.rs`. The shared
//! test vector in both crates guards that.
//!
//! * leaf = sha256(0x00 || 128 bytes of data)
//! * node = sha256(0x01 || left || right)
//! * an unpaired node at the end of a level moves up unchanged
//!
//! Most of a proof's fee pays for its bytes. Leaves are small because halving
//! one saves far more than the extra 32-byte sibling costs.

use soroban_sdk::{Bytes, BytesN, Env};

pub const LEAF_SIZE: usize = 128;

/// Reads the proof for leaf `index` from `proof` at `offset`: the leaf, then
/// its sibling hashes from bottom to top. Returns the offset behind it, or
/// `None` if it does not lead to `root`.
pub fn verify(
    env: &Env,
    root: &BytesN<32>,
    leaves: u64,
    index: u64,
    proof: &Bytes,
    offset: u32,
) -> Option<u32> {
    let mut at = offset;
    let mut take = |out: &mut [u8]| {
        let end = at + out.len() as u32;
        if end > proof.len() {
            return false;
        }
        proof.slice(at..end).copy_into_slice(out);
        at = end;
        true
    };

    let mut leaf = [0u8; 1 + LEAF_SIZE];
    if !take(&mut leaf[1..]) {
        return None;
    }
    let sha256 = |data: Bytes| env.crypto().sha256(&data).to_array();
    let mut hash = sha256(Bytes::from_slice(env, &leaf));

    let mut index = index;
    let mut width = leaves;
    while width > 1 {
        if index ^ 1 < width {
            let mut node = [1u8; 65];
            let (ours, theirs) = if index & 1 == 0 { (1, 33) } else { (33, 1) };
            node[ours..ours + 32].copy_from_slice(&hash);
            if !take(&mut node[theirs..theirs + 32]) {
                return None;
            }
            hash = sha256(Bytes::from_slice(env, &node));
        }
        index /= 2;
        width = width.div_ceil(2);
    }
    (hash == root.to_array()).then_some(at)
}
