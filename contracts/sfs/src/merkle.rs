//! Merkle proof verification.
//!
//! Must stay byte-for-byte compatible with `sfs-core/src/merkle.rs`. The shared
//! test vector in both crates guards that.
//!
//! * leaf = sha256(0x00 || data), where data is exactly [`LEAF_SIZE`] bytes
//! * node = sha256(0x01 || left || right)
//! * an unpaired node at the end of a level moves up unchanged

use soroban_sdk::{Bytes, BytesN, Env};

pub const LEAF_SIZE: u32 = 1024;

/// Checks that `data` is leaf `index` of the `leaves`-leaf tree under `root`.
/// `path` holds the sibling hashes, bottom to top, 32 bytes each.
pub fn verify(
    env: &Env,
    root: &BytesN<32>,
    leaves: u64,
    index: u64,
    data: &Bytes,
    path: &Bytes,
) -> bool {
    if data.len() != LEAF_SIZE || index >= leaves {
        return false;
    }
    let mut preimage = Bytes::from_array(env, &[0u8]);
    preimage.append(data);
    let mut hash = env.crypto().sha256(&preimage).to_array();

    let mut index = index;
    let mut width = leaves;
    let mut offset = 0u32;
    while width > 1 {
        let sibling = index ^ 1;
        if sibling < width {
            if path.len() < offset + 32 {
                return false;
            }
            let mut node = [0u8; 65];
            node[0] = 1;
            let mut other = [0u8; 32];
            path.slice(offset..offset + 32).copy_into_slice(&mut other);
            offset += 32;
            let (left, right) = if index & 1 == 0 {
                (&hash, &other)
            } else {
                (&other, &hash)
            };
            node[1..33].copy_from_slice(left);
            node[33..].copy_from_slice(right);
            hash = env
                .crypto()
                .sha256(&Bytes::from_array(env, &node))
                .to_array();
        }
        index /= 2;
        width = width.div_ceil(2);
    }
    // No trailing bytes: every proof has exactly one encoding.
    offset == path.len() && hash == root.to_array()
}
