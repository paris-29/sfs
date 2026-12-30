//! Objects to shards and back.
//!
//! The plaintext is cut into segments that each encrypt to exactly one
//! [`BLOCK`]. `k` blocks form a stripe, from which Reed-Solomon computes
//! `n - k` parity blocks. Shard `i` is block `i` of every stripe in order, so
//! any `k` of the `n` shards are enough to rebuild the object.
//!
//! The last segment and the last stripe are padded with encrypted zeros.
//! Providers learn an object's size only to within one stripe.
//!
//! Everything streams: memory use is one stripe, whatever the object's size.

use crate::{
    Error, Result,
    keys::ObjectKey,
    merkle::{Hash, Tree},
};
use chacha20poly1305::{AeadInPlace, KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Size of an encrypted block. Shard sizes are multiples of this.
pub const BLOCK: usize = 64 * 1024;
const TAG: usize = 16;
/// Plaintext bytes per block.
pub const SEGMENT: usize = BLOCK - TAG;

/// `k` shards out of `n` rebuild an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub k: u8,
    pub n: u8,
}

impl Layout {
    pub fn new(k: u8, n: u8) -> Result<Self> {
        let layout = Self { k, n };
        layout.check()?;
        Ok(layout)
    }

    fn check(self) -> Result<()> {
        if self.k == 0 {
            return Err(Error::Layout("at least one data shard is needed"));
        }
        if self.n < self.k {
            return Err(Error::Layout("n cannot be smaller than k"));
        }
        Ok(())
    }

    fn data(self) -> usize {
        self.k.into()
    }

    fn parity(self) -> usize {
        (self.n - self.k).into()
    }

    fn stripes(self, len: u64) -> u64 {
        len.div_ceil(SEGMENT as u64).div_ceil(self.k.into()).max(1)
    }

    /// Size of each shard of an object of `len` bytes.
    pub fn shard_size(self, len: u64) -> u64 {
        self.stripes(len) * BLOCK as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardInfo {
    pub root: Hash,
    pub size: u64,
}

#[derive(Debug)]
pub struct Encoded {
    /// Length of the plaintext.
    pub len: u64,
    pub shards: Vec<ShardInfo>,
}

struct Cipher(XChaCha20Poly1305);

impl Cipher {
    fn new(key: &ObjectKey) -> Self {
        Self(XChaCha20Poly1305::new(&key.0.into()))
    }

    /// The key is unique to the object, so the block number is a safe nonce. It
    /// also pins every block to its position.
    fn nonce(block: u64) -> XNonce {
        let mut nonce = [0; 24];
        nonce[..8].copy_from_slice(&block.to_le_bytes());
        nonce.into()
    }

    fn seal(&self, number: u64, block: &mut [u8]) {
        let (body, tag) = block.split_at_mut(SEGMENT);
        let t = self
            .0
            .encrypt_in_place_detached(&Self::nonce(number), b"", body)
            .expect("a block is far below the cipher's limit");
        tag.copy_from_slice(&t);
    }

    fn open<'a>(&self, number: u64, block: &'a mut [u8]) -> Result<&'a [u8]> {
        let (body, tag) = block.split_at_mut(SEGMENT);
        self.0
            .decrypt_in_place_detached(&Self::nonce(number), b"", body, (&*tag).into())
            .map_err(|_| Error::Decrypt)?;
        Ok(body)
    }
}

fn read_full(input: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(filled)
}

fn parity(layout: Layout, data: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    if layout.parity() == 0 {
        return Ok(Vec::new());
    }
    Ok(reed_solomon_simd::encode(
        layout.data(),
        layout.parity(),
        data,
    )?)
}

/// Encrypts `input` and writes one shard to each of the `n` outputs.
pub fn encode<W: Write>(
    mut input: impl Read,
    key: &ObjectKey,
    layout: Layout,
    outputs: &mut [W],
) -> Result<Encoded> {
    layout.check()?;
    if outputs.len() != layout.n as usize {
        return Err(Error::Layout("one output per shard is needed"));
    }
    let cipher = Cipher::new(key);
    let mut trees = vec![Tree::default(); outputs.len()];
    let mut data = vec![vec![0u8; BLOCK]; layout.data()];
    let mut len = 0u64;
    let mut number = 0u64;
    loop {
        let mut in_stripe = 0;
        for block in &mut data {
            let got = read_full(&mut input, &mut block[..SEGMENT])?;
            block[got..].fill(0);
            in_stripe += got;
        }
        if in_stripe == 0 && number > 0 {
            break;
        }
        len += in_stripe as u64;
        for block in &mut data {
            cipher.seal(number, block);
            number += 1;
        }
        let parity = parity(layout, &data)?;
        for ((block, out), tree) in data
            .iter()
            .chain(&parity)
            .zip(outputs.iter_mut())
            .zip(&mut trees)
        {
            out.write_all(block)?;
            tree.push(block);
        }
        if in_stripe < SEGMENT * layout.data() {
            break;
        }
    }
    for out in outputs {
        out.flush()?;
    }
    let shards = trees
        .iter()
        .map(|t| ShardInfo {
            root: t.root().expect("at least one stripe was written"),
            size: t.len() * crate::merkle::LEAF_SIZE as u64,
        })
        .collect();
    Ok(Encoded { len, shards })
}

/// Reads stripes from any `k` shards and restores the data blocks.
struct StripeReader<R> {
    layout: Layout,
    sources: Vec<(usize, R)>,
}

impl<R: Read> StripeReader<R> {
    fn new(layout: Layout, mut sources: Vec<(usize, R)>) -> Result<Self> {
        layout.check()?;
        // Data shards first: they need no decoding.
        sources.sort_by_key(|(i, _)| *i);
        sources.dedup_by_key(|(i, _)| *i);
        sources.retain(|(i, _)| *i < layout.n as usize);
        if sources.len() < layout.data() {
            return Err(Error::NotEnoughShards {
                need: layout.data(),
                have: sources.len(),
            });
        }
        sources.truncate(layout.data());
        Ok(Self { layout, sources })
    }

    fn next(&mut self) -> Result<Vec<Vec<u8>>> {
        let k = self.layout.data();
        let mut data: Vec<Option<Vec<u8>>> = vec![None; k];
        let mut extra = Vec::new();
        for (index, source) in &mut self.sources {
            let mut block = vec![0; BLOCK];
            source.read_exact(&mut block)?;
            if *index < k {
                data[*index] = Some(block);
            } else {
                extra.push((*index - k, block));
            }
        }
        if !extra.is_empty() {
            let have = data
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.as_ref().map(|b| (i, b)));
            let restored = reed_solomon_simd::decode(k, self.layout.parity(), have, extra)?;
            for (i, block) in restored {
                data[i] = Some(block);
            }
        }
        Ok(data
            .into_iter()
            .map(|b| b.expect("k distinct shards restore every data block"))
            .collect())
    }
}

/// Rebuilds the `len`-byte plaintext from any `k` shards, given with their
/// position in the object. Every block is authenticated before it is written.
pub fn decode<R: Read>(
    sources: Vec<(usize, R)>,
    key: &ObjectKey,
    layout: Layout,
    len: u64,
    mut output: impl Write,
) -> Result<()> {
    let mut stripes = StripeReader::new(layout, sources)?;
    let cipher = Cipher::new(key);
    let mut left = len;
    let mut number = 0;
    for _ in 0..layout.stripes(len) {
        for mut block in stripes.next()? {
            let plain = cipher.open(number, &mut block)?;
            let take = left.min(SEGMENT as u64);
            output.write_all(&plain[..take as usize])?;
            left -= take;
            number += 1;
        }
    }
    output.flush()?;
    Ok(())
}

/// Rebuilds lost shards from any `k` others, without needing the key. Returns
/// what was written, in the order of `targets`.
pub fn rebuild<R: Read, W: Write>(
    sources: Vec<(usize, R)>,
    layout: Layout,
    len: u64,
    targets: &mut [(usize, W)],
) -> Result<Vec<ShardInfo>> {
    let mut stripes = StripeReader::new(layout, sources)?;
    if targets.iter().any(|(i, _)| *i >= layout.n as usize) {
        return Err(Error::Layout("no such shard"));
    }
    let mut trees = vec![Tree::default(); targets.len()];
    for _ in 0..layout.stripes(len) {
        let mut blocks = stripes.next()?;
        blocks.extend(parity(layout, &blocks)?);
        for ((index, out), tree) in targets.iter_mut().zip(&mut trees) {
            out.write_all(&blocks[*index])?;
            tree.push(&blocks[*index]);
        }
    }
    for (_, out) in targets {
        out.flush()?;
    }
    Ok(trees
        .iter()
        .map(|t| ShardInfo {
            root: t.root().expect("at least one stripe was written"),
            size: t.len() * crate::merkle::LEAF_SIZE as u64,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 251) as u8).collect()
    }

    fn split(data: &[u8], key: &ObjectKey, layout: Layout) -> (Encoded, Vec<Vec<u8>>) {
        let mut out = vec![Vec::new(); layout.n as usize];
        let encoded = encode(data, key, layout, &mut out).unwrap();
        (encoded, out)
    }

    fn pick<'a>(shards: &'a [Vec<u8>], which: &[usize]) -> Vec<(usize, &'a [u8])> {
        which.iter().map(|i| (*i, &shards[*i][..])).collect()
    }

    #[test]
    fn any_k_shards_restore_any_size() {
        let key = ObjectKey::random();
        let layout = Layout::new(3, 5).unwrap();
        let stripe = SEGMENT * 3;
        for len in [
            0,
            1,
            SEGMENT,
            SEGMENT + 1,
            stripe - 1,
            stripe,
            stripe + 1,
            5 * stripe + 7,
        ] {
            let data = sample(len);
            let (encoded, shards) = split(&data, &key, layout);
            assert_eq!(encoded.len, len as u64);
            for (info, shard) in encoded.shards.iter().zip(&shards) {
                assert_eq!(info.size, shard.len() as u64);
                assert_eq!(info.size, layout.shard_size(len as u64));
            }
            for mask in 0u32..32 {
                let which: Vec<usize> = (0..5).filter(|i| mask >> i & 1 == 1).collect();
                let mut out = Vec::new();
                let result = decode(pick(&shards, &which), &key, layout, len as u64, &mut out);
                if which.len() >= 3 {
                    result.unwrap();
                    assert!(out == data, "{which:?} at {len}");
                } else {
                    assert!(matches!(result, Err(Error::NotEnoughShards { .. })));
                }
            }
        }
    }

    #[test]
    fn works_without_parity_and_as_replication() {
        let key = ObjectKey::random();
        let data = sample(200_000);
        for (k, n) in [(1, 1), (2, 2), (1, 4)] {
            let layout = Layout::new(k, n).unwrap();
            let (_, shards) = split(&data, &key, layout);
            let which: Vec<usize> = (0..n as usize).rev().take(k as usize).collect();
            let mut out = Vec::new();
            decode(pick(&shards, &which), &key, layout, 200_000, &mut out).unwrap();
            assert!(out == data);
        }
    }

    #[test]
    fn rebuilt_shards_are_identical() {
        let layout = Layout::new(2, 5).unwrap();
        let data = sample(300_000);
        let (encoded, shards) = split(&data, &ObjectKey::random(), layout);
        let mut targets = [(0, Vec::new()), (4, Vec::new())];
        let infos = rebuild(pick(&shards, &[1, 3]), layout, 300_000, &mut targets).unwrap();
        for ((i, bytes), info) in targets.iter().zip(infos) {
            assert!(*bytes == shards[*i]);
            assert_eq!(info, encoded.shards[*i]);
        }
    }

    #[test]
    fn tampering_and_wrong_keys_are_detected() {
        let key = ObjectKey::random();
        let layout = Layout::new(2, 3).unwrap();
        let data = sample(400_000);
        let (_, mut shards) = split(&data, &key, layout);
        let run = |shards: &[Vec<u8>], key: &ObjectKey| {
            decode(pick(shards, &[0, 1]), key, layout, 400_000, std::io::sink())
        };
        assert!(matches!(
            run(&shards, &ObjectKey::random()),
            Err(Error::Decrypt)
        ));
        // Swapping blocks inside a shard moves them out of position.
        let mut swapped = shards.clone();
        let (a, b) = swapped[0].split_at_mut(BLOCK);
        a.swap_with_slice(&mut b[..BLOCK]);
        assert!(matches!(run(&swapped, &key), Err(Error::Decrypt)));
        shards[1][5] ^= 1;
        assert!(matches!(run(&shards, &key), Err(Error::Decrypt)));
    }

    #[test]
    fn bad_layouts_are_rejected() {
        assert!(Layout::new(0, 3).is_err());
        assert!(Layout::new(4, 3).is_err());
    }
}
