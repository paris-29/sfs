//! Shards on disk.
//!
//! ```text
//! shards/<root>        the data
//! shards/<root>.tree   hashes of its chunks, so proofs need not read all the data
//! deals/<id>           the root this deal is for
//! tmp/                 uploads in progress
//! ```
//!
//! The chain is the source of truth for everything about a deal except where
//! its data is.

use anyhow::{Context, Result, bail};
use sfs_core::merkle::{CHUNK, Hash, Prover, Tree};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;

pub struct Store {
    dir: PathBuf,
    /// Held while references to shards change, so that cleaning up never
    /// deletes a shard that another deal has just started to use.
    refs: Mutex<()>,
}

/// An upload in progress. Dropping it discards the data.
pub struct Incoming {
    file: NamedTempFile,
    tree: Tree,
    partial: Vec<u8>,
    left: u64,
}

impl Incoming {
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.left = self
            .left
            .checked_sub(data.len() as u64)
            .context("more data than the deal is for")?;
        self.file.write_all(data)?;
        self.partial.extend_from_slice(data);
        let whole = self.partial.len() / CHUNK * CHUNK;
        self.tree.push(&self.partial[..whole]);
        self.partial.drain(..whole);
        Ok(())
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let store = Self {
            dir: dir.to_owned(),
            refs: Mutex::new(()),
        };
        for sub in ["shards", "deals", "tmp"] {
            fs::create_dir_all(dir.join(sub))
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        // Left over from a crash.
        for entry in fs::read_dir(dir.join("tmp"))? {
            fs::remove_file(entry?.path())?;
        }
        Ok(store)
    }

    fn shard(&self, root: &Hash) -> PathBuf {
        self.dir.join("shards").join(hex::encode(root))
    }

    fn tree(&self, root: &Hash) -> PathBuf {
        self.shard(root).with_extension("tree")
    }

    fn deal(&self, id: u64) -> PathBuf {
        self.dir.join("deals").join(id.to_string())
    }

    pub fn has(&self, root: &Hash) -> bool {
        self.shard(root).exists() && self.tree(root).exists()
    }

    pub fn incoming(&self, size: u64) -> Result<Incoming> {
        Ok(Incoming {
            file: NamedTempFile::new_in(self.dir.join("tmp"))?,
            tree: Tree::default(),
            partial: Vec::new(),
            left: size,
        })
    }

    /// Verifies a finished upload and stores it for deal `id`.
    pub fn commit(&self, id: u64, root: &Hash, upload: Incoming) -> Result<()> {
        if upload.left > 0 {
            bail!("{} bytes are missing", upload.left);
        }
        if upload.tree.root().as_ref() != Some(root) {
            bail!("the data does not match the deal's Merkle root");
        }
        upload.file.as_file().sync_all()?;
        let mut tree = NamedTempFile::new_in(self.dir.join("tmp"))?;
        tree.write_all(&upload.tree.to_bytes())?;
        tree.as_file().sync_all()?;

        let _guard = self.refs.lock().unwrap();
        self.write_ref(id, root)?;
        tree.persist(self.tree(root))?;
        upload.file.persist(self.shard(root))?;
        File::open(self.dir.join("shards"))?.sync_all()?;
        Ok(())
    }

    /// Uses a shard that is already here for another deal. Returns false if it
    /// is not.
    pub fn link(&self, id: u64, root: &Hash) -> Result<bool> {
        let _guard = self.refs.lock().unwrap();
        if !self.has(root) {
            return Ok(false);
        }
        self.write_ref(id, root)?;
        Ok(true)
    }

    fn write_ref(&self, id: u64, root: &Hash) -> Result<()> {
        let mut file = NamedTempFile::new_in(self.dir.join("tmp"))?;
        file.write_all(hex::encode(root).as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(self.deal(id))?;
        File::open(self.dir.join("deals"))?.sync_all()?;
        Ok(())
    }

    /// Drops a deal, and its shard if no other deal needs it.
    pub fn forget(&self, id: u64) -> Result<()> {
        let _guard = self.refs.lock().unwrap();
        let deals = self.deals()?;
        let Some((_, root)) = deals.iter().find(|(i, _)| *i == id) else {
            return Ok(());
        };
        fs::remove_file(self.deal(id))?;
        if !deals.iter().any(|(i, r)| *i != id && r == root) {
            for path in [self.shard(root), self.tree(root)] {
                match fs::remove_file(path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// All deals with data here.
    pub fn deals(&self) -> Result<Vec<(u64, Hash)>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.dir.join("deals"))? {
            let entry = entry?;
            let id = entry.file_name().to_str().and_then(|n| n.parse().ok());
            let mut root = [0; 32];
            let text = fs::read_to_string(entry.path())?;
            match (id, hex::decode_to_slice(text.trim(), &mut root)) {
                (Some(id), Ok(())) => out.push((id, root)),
                _ => tracing::warn!("ignoring {}", entry.path().display()),
            }
        }
        Ok(out)
    }

    pub fn read(&self, root: &Hash) -> io::Result<File> {
        File::open(self.shard(root))
    }

    /// Answers a challenge.
    pub fn prove(&self, root: &Hash, indices: &[u64]) -> Result<Vec<u8>> {
        let tree = Tree::from_bytes(&fs::read(self.tree(root))?).context("damaged tree file")?;
        let prover = tree.prover();
        let data = self.read(root)?;
        let mut chunk = vec![0; CHUNK];
        let mut out = Vec::new();
        for index in indices {
            data.read_exact_at(&mut chunk, Prover::chunk_offset(*index))?;
            out.extend(prover.prove(*index, &chunk));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(store: &Store, id: u64, data: &[u8]) -> Hash {
        let mut tree = Tree::default();
        tree.push(data);
        let root = tree.root().unwrap();
        let mut up = store.incoming(data.len() as u64).unwrap();
        // Odd chunk sizes, as they come from the network.
        for chunk in data.chunks(700) {
            up.write(chunk).unwrap();
        }
        store.commit(id, &root, up).unwrap();
        root
    }

    #[test]
    fn shards_live_as_long_as_a_deal_needs_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let root = put(&store, 1, &[5; 8192]);
        assert!(store.link(2, &root).unwrap());
        assert!(!store.link(3, &[0; 32]).unwrap());
        store.forget(1).unwrap();
        assert!(store.has(&root));
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.deals().unwrap(), vec![(2, root)]);
        store.forget(2).unwrap();
        store.forget(2).unwrap();
        assert!(!store.has(&root));
        assert_eq!(fs::read_dir(dir.path().join("shards")).unwrap().count(), 0);
    }

    #[test]
    fn bad_uploads_leave_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut up = store.incoming(8192).unwrap();
        up.write(&[1; 8192]).unwrap();
        assert!(up.write(&[1]).is_err());
        drop(up);
        let mut up = store.incoming(8192).unwrap();
        up.write(&[1; 4096]).unwrap();
        assert!(store.commit(1, &[0; 32], up).is_err());
        let mut up = store.incoming(4096).unwrap();
        up.write(&[1; 4096]).unwrap();
        assert!(store.commit(1, &[0; 32], up).is_err());
        assert!(store.deals().unwrap().is_empty());
        assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn proofs_carry_the_right_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let data: Vec<u8> = (0..5u8).flat_map(|i| [i; CHUNK]).collect();
        let root = put(&store, 1, &data);
        let proof = store.prove(&root, &[4 * 32, 31]).unwrap();
        // Chunk 4 is unpaired on two levels: 5 siblings inside it, 1 above.
        let first = 128 + 6 * 32;
        assert_eq!(proof[..128], [4; 128]);
        assert_eq!(proof[first..first + 128], [0; 128]);
        assert_eq!(proof.len(), first + 128 + 8 * 32);
    }
}
