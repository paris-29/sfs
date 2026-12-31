//! Small files as a few parts that fit into ledger entries.
//!
//! Shards are made for disks: at least 64 KiB each, padded, several of them. On
//! the ledger every byte is paid for, so a capsule is the opposite: compressed,
//! not padded, one copy. The ledger does the replication.
//!
//! ```text
//! files ─► table + contents ─► deflate ─► encrypt ─► parts of at most 65,408 bytes
//! ```
//!
//! Parts are stored under their SHA-256. The capsule's id is the hash of its
//! first part, the root:
//!
//! | first byte | rest of the root |
//! |---|---|
//! | 0 | the sealed capsule |
//! | 1 | hashes of the pieces that make up the sealed capsule, in order |
//!
//! The file table is inside, so contract, id and key are all a reader needs.
//! Unlike with shards, the ledger shows the compressed size to the byte.

use crate::{
    Error, Result,
    index::{File, check_path},
    keys::ObjectKey,
    merkle::Hash,
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use sha2::{Digest, Sha256};

/// Most that fits into one ledger entry. Same as `MAX_PART` in the contract.
pub const PART: usize = 65_408;
const CONTEXT: &[u8] = b"sfs/v1/capsule";
const WHOLE: u8 = 0;
const LIST: u8 = 1;
const PLAIN: u8 = 0;
const DEFLATE: u8 = 1;
/// Nobody should be able to make a reader fill its memory with a tiny file.
const MAX_CONTENT: usize = 64 << 20;

pub fn hash(part: &[u8]) -> Hash {
    Sha256::digest(part).into()
}

/// What has to be stored. The id is the hash of the root.
#[derive(Debug)]
pub struct Capsule {
    /// The root is last: once it can be found, everything else is there.
    pub parts: Vec<Vec<u8>>,
}

impl Capsule {
    pub fn id(&self) -> Hash {
        hash(self.parts.last().expect("there is always a root"))
    }

    pub fn size(&self) -> usize {
        self.parts.iter().map(Vec::len).sum()
    }
}

/// Sizes of the parts for a sealed capsule of `len` bytes, root last.
pub fn part_sizes(len: usize) -> Vec<usize> {
    if len < PART {
        return vec![len + 1];
    }
    let mut sizes = vec![PART; len / PART];
    if !len.is_multiple_of(PART) {
        sizes.push(len % PART);
    }
    sizes.push(1 + sizes.len() * 32);
    sizes
}

/// The contents of a capsule. Offsets in `files` are positions in `data`.
#[derive(Debug, PartialEq)]
pub struct Contents {
    pub files: Vec<(String, File)>,
    pub data: Vec<u8>,
}

/// Packs `data` and the table that says which file is where in it. `key` must be
/// new, as with every object.
pub fn seal(files: &[(String, File)], data: &[u8], key: &ObjectKey) -> Result<Capsule> {
    let table: Vec<(&str, u64, bool)> = files
        .iter()
        .map(|(path, f)| (path.as_str(), f.len, f.executable))
        .collect();
    let mut content = postcard::to_stdvec(&table).expect("this is plain data");
    content.extend_from_slice(data);
    if content.len() > MAX_CONTENT {
        return Err(Error::Capsule("too large for the ledger"));
    }

    let packed = miniz_oxide::deflate::compress_to_vec(&content, 9);
    let (method, packed) = if packed.len() < content.len() {
        (DEFLATE, packed)
    } else {
        (PLAIN, content)
    };
    let msg = [&[method][..], &packed].concat();
    // The key is used once, so there is no nonce to pick.
    let sealed = XChaCha20Poly1305::new(&key.0.into())
        .encrypt(
            &XNonce::default(),
            Payload {
                msg: &msg,
                aad: CONTEXT,
            },
        )
        .expect("far below the cipher's limit");

    if sealed.len() < PART {
        return Ok(Capsule {
            parts: vec![[&[WHOLE][..], &sealed].concat()],
        });
    }
    let mut parts: Vec<Vec<u8>> = sealed.chunks(PART).map(<[u8]>::to_vec).collect();
    let mut root = vec![LIST];
    for part in &parts {
        root.extend(hash(part));
    }
    parts.push(root);
    Ok(Capsule { parts })
}

/// What a root says about where the sealed capsule is.
#[derive(Debug, PartialEq)]
pub enum Root {
    /// Right here.
    Sealed(Vec<u8>),
    /// In these pieces, in this order.
    Pieces(Vec<Hash>),
}

pub fn read_root(part: &[u8]) -> Result<Root> {
    match part.split_first() {
        Some((&WHOLE, sealed)) => Ok(Root::Sealed(sealed.to_vec())),
        Some((&LIST, hashes)) if !hashes.is_empty() && hashes.len().is_multiple_of(32) => {
            Ok(Root::Pieces(
                hashes
                    .chunks_exact(32)
                    .map(|h| h.try_into().expect("32 bytes"))
                    .collect(),
            ))
        }
        _ => Err(Error::Capsule("this is not the start of a stored file")),
    }
}

/// Opens a sealed capsule.
pub fn open(sealed: &[u8], key: &ObjectKey) -> Result<Contents> {
    let msg = XChaCha20Poly1305::new(&key.0.into())
        .decrypt(
            &XNonce::default(),
            Payload {
                msg: sealed,
                aad: CONTEXT,
            },
        )
        .map_err(|_| Error::Decrypt)?;
    let content = match msg.split_first() {
        Some((&PLAIN, rest)) => rest.to_vec(),
        Some((&DEFLATE, rest)) => {
            miniz_oxide::inflate::decompress_to_vec_with_limit(rest, MAX_CONTENT)
                .map_err(|_| Error::Capsule("cannot unpack the contents"))?
        }
        _ => return Err(Error::Capsule("made by a newer version")),
    };
    let (table, data): (Vec<(String, u64, bool)>, _) =
        postcard::take_from_bytes(&content).map_err(|e| Error::Index(e.to_string()))?;
    let mut offset = 0u64;
    let mut files = Vec::with_capacity(table.len());
    for (path, len, executable) in table {
        check_path(&path)?;
        let file = File {
            object: 0,
            offset,
            len,
            executable,
        };
        offset = offset
            .checked_add(len)
            .filter(|end| *end <= data.len() as u64)
            .ok_or(Error::Capsule("the file table does not fit the contents"))?;
        files.push((path, file));
    }
    Ok(Contents {
        files,
        data: data.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn files(list: &[(&str, &[u8])]) -> (Vec<(String, File)>, Vec<u8>) {
        let mut data = Vec::new();
        let mut table = Vec::new();
        for (name, content) in list {
            let file = File {
                object: 0,
                offset: data.len() as u64,
                len: content.len() as u64,
                executable: name.ends_with(".sh"),
            };
            table.push((name.to_string(), file));
            data.extend_from_slice(content);
        }
        (table, data)
    }

    /// Does not compress.
    fn noise(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut h = [7; 32];
        while out.len() < len {
            h = hash(&h);
            out.extend(h);
        }
        out.truncate(len);
        out
    }

    /// Stores and reads back the way a client does, knowing only the id.
    fn round_trip(capsule: &Capsule, key: &ObjectKey) -> Result<Contents> {
        let ledger: HashMap<Hash, &Vec<u8>> = capsule.parts.iter().map(|p| (hash(p), p)).collect();
        let sealed = match read_root(ledger[&capsule.id()])? {
            Root::Sealed(s) => s,
            Root::Pieces(ids) => ids.iter().flat_map(|id| ledger[id].clone()).collect(),
        };
        open(&sealed, key)
    }

    #[test]
    fn a_website_survives() {
        let key = ObjectKey::random();
        let page = "<!doctype html><p>hello</p>".repeat(40);
        let (table, data) = files(&[
            ("site/index.html", page.as_bytes()),
            ("site/empty", b""),
            ("site/run.sh", b"echo hi"),
        ]);
        let capsule = seal(&table, &data, &key).unwrap();
        assert_eq!(capsule.parts.len(), 1);
        assert!(capsule.size() < data.len() / 4, "text should shrink");
        let back = round_trip(&capsule, &key).unwrap();
        assert_eq!(back, Contents { files: table, data });
        assert!(back.files[2].1.executable);
    }

    #[test]
    fn sizes_around_the_part_limit() {
        for len in [0, 1, PART - 60, PART - 1, PART, PART + 1, 3 * PART + 5] {
            let key = ObjectKey::random();
            let content = noise(len);
            let (table, data) = files(&[("a.png", &content)]);
            let capsule = seal(&table, &data, &key).unwrap();
            assert!(capsule.parts.iter().all(|p| p.len() <= PART), "{len}");
            let sealed: usize = if capsule.parts.len() == 1 {
                capsule.parts[0].len() - 1
            } else {
                capsule.parts[..capsule.parts.len() - 1]
                    .iter()
                    .map(Vec::len)
                    .sum()
            };
            let sizes: Vec<usize> = capsule.parts.iter().map(Vec::len).collect();
            assert_eq!(part_sizes(sealed), sizes, "{len}");
            assert_eq!(round_trip(&capsule, &key).unwrap().data, content);
        }
    }

    #[test]
    fn overhead_is_small() {
        let (table, data) = files(&[("a", &noise(1000))]);
        let capsule = seal(&table, &data, &ObjectKey::random()).unwrap();
        assert!(capsule.size() - 1000 < 30, "{}", capsule.size());
    }

    #[test]
    fn wrong_keys_and_changed_bytes_are_detected() {
        let key = ObjectKey::random();
        let (table, data) = files(&[("a", b"secret")]);
        let mut capsule = seal(&table, &data, &key).unwrap();
        assert!(matches!(
            round_trip(&capsule, &ObjectKey::random()),
            Err(Error::Decrypt)
        ));
        *capsule.parts[0].last_mut().unwrap() ^= 1;
        assert!(matches!(round_trip(&capsule, &key), Err(Error::Decrypt)));
    }

    #[test]
    fn hostile_capsules_are_rejected() {
        assert!(read_root(&[]).is_err());
        assert!(read_root(&[LIST]).is_err());
        assert!(read_root(&[LIST, 1, 2]).is_err());
        assert!(read_root(&[9; 33]).is_err());
        let key = ObjectKey::random();
        let forge = |content: &[u8], method| {
            let msg = [&[method][..], content].concat();
            XChaCha20Poly1305::new(&key.0.into())
                .encrypt(
                    &XNonce::default(),
                    Payload {
                        msg: &msg,
                        aad: CONTEXT,
                    },
                )
                .unwrap()
        };
        let table = |path: &str, len: u64| postcard::to_stdvec(&vec![(path, len, false)]).unwrap();
        assert!(open(&forge(&table("ok", 0), PLAIN), &key).is_ok());
        assert!(open(&forge(&table("../up", 0), PLAIN), &key).is_err());
        assert!(open(&forge(&table("ok", 5), PLAIN), &key).is_err());
        assert!(open(&forge(&table("ok", u64::MAX), PLAIN), &key).is_err());
        assert!(open(&forge(&[], 7), &key).is_err());
        let bomb = miniz_oxide::deflate::compress_to_vec(&vec![0; MAX_CONTENT + 1], 1);
        assert!(open(&forge(&bomb, DEFLATE), &key).is_err());
    }
}
