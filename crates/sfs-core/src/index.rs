//! The file index: which object holds which file.
//!
//! Many small files are packed into one object, because every shard costs its
//! provider a transaction per epoch no matter how small it is.
//!
//! The index holds every object key. It is only ever stored encrypted, except
//! for the owner's local copy.

use crate::{Error, Result, codec::Layout, keys::ObjectKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const VERSION: u8 = 1;

/// Everything needed to fetch and decrypt an object. Shard roots, sizes and
/// providers are not repeated here: the deals on chain are the source of truth.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub key: ObjectKey,
    pub len: u64,
    pub layout: Layout,
    /// Deal of each shard, by position.
    pub deals: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// Key into [`Index::objects`].
    pub object: u64,
    pub offset: u64,
    pub len: u64,
    pub executable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    version: u8,
    next_object: u64,
    pub objects: BTreeMap<u64, Object>,
    /// Keys are relative paths with `/` separators.
    pub files: BTreeMap<String, File>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            version: VERSION,
            next_object: 0,
            objects: BTreeMap::new(),
            files: BTreeMap::new(),
        }
    }
}

impl Index {
    /// Adds an object and its files, replacing files at the same paths.
    pub fn insert(&mut self, object: Object, files: Vec<(String, File)>) -> Result<u64> {
        for (path, _) in &files {
            check_path(path)?;
        }
        let id = self.next_object;
        self.next_object += 1;
        self.objects.insert(id, object);
        for (path, mut file) in files {
            file.object = id;
            self.files.insert(path, file);
        }
        self.prune();
        Ok(id)
    }

    /// Files at `path` or below it. An empty path matches everything.
    pub fn under<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, &'a File)> {
        let path = path.trim_matches('/');
        self.files
            .iter()
            .filter(move |(p, _)| {
                path.is_empty()
                    || p.strip_prefix(path)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .map(|(p, f)| (p.as_str(), f))
    }

    /// Removes files at or below `path`, and objects no file uses any more.
    pub fn remove(&mut self, path: &str) -> usize {
        let gone: Vec<String> = self.under(path).map(|(p, _)| p.to_owned()).collect();
        for path in &gone {
            self.files.remove(path);
        }
        self.prune();
        gone.len()
    }

    /// Packs the files at or below `path` into a self-contained link. Whoever
    /// has it can read them, and there is no way to take that back.
    pub fn share(&self, path: &str) -> Result<Vec<u8>> {
        let path = path.trim_matches('/');
        // Do not give away where the owner keeps the files.
        let strip = path.rfind('/').map_or(0, |i| i + 1);
        let mut objects: BTreeMap<u64, Vec<(String, File)>> = BTreeMap::new();
        for (name, file) in self.under(path) {
            objects
                .entry(file.object)
                .or_default()
                .push((name[strip..].to_owned(), file.clone()));
        }
        let mut shared = Vec::new();
        for (id, files) in objects {
            // The key opens the whole object.
            if self.files.values().filter(|f| f.object == id).count() != files.len() {
                return Err(Error::SharedObject);
            }
            shared.push((&self.objects[&id], files));
        }
        if shared.is_empty() {
            return Err(Error::Path(path.to_owned()));
        }
        let mut out = vec![VERSION];
        out.extend(postcard::to_stdvec(&shared).expect("this is plain data"));
        Ok(out)
    }

    /// Opens a link made by [`Index::share`].
    pub fn from_share(bytes: &[u8]) -> Result<Self> {
        let shared: Vec<(Object, Vec<(String, File)>)> = match bytes.split_first() {
            Some((&VERSION, rest)) => {
                postcard::from_bytes(rest).map_err(|e| Error::Index(e.to_string()))?
            }
            _ => return Err(Error::Index("unknown link format".into())),
        };
        let mut index = Index::default();
        for (object, files) in shared {
            index.insert(object, files)?;
        }
        index.check()?;
        Ok(index)
    }

    fn prune(&mut self) {
        let used: std::collections::BTreeSet<u64> = self.files.values().map(|f| f.object).collect();
        self.objects.retain(|id, _| used.contains(id));
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("the index is plain data")
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let index: Index =
            serde_json::from_slice(bytes).map_err(|e| Error::Index(e.to_string()))?;
        if index.version != VERSION {
            return Err(Error::Index(format!(
                "version {} is not supported",
                index.version
            )));
        }
        index.check()?;
        Ok(index)
    }

    fn check(&self) -> Result<()> {
        for (path, file) in &self.files {
            check_path(path)?;
            let end = file.offset.checked_add(file.len);
            let limit = self.objects.get(&file.object).map(|o| o.len);
            if end.is_none() || limit.is_none() || end > limit {
                return Err(Error::Index(format!("{path} points outside its object")));
            }
        }
        Ok(())
    }
}

/// Paths are joined onto a local directory when restoring, so nothing that could
/// step out of it is allowed in.
pub fn check_path(path: &str) -> Result<()> {
    let bad = path.contains(['\\', '\0', ':'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."));
    if bad {
        return Err(Error::Path(path.to_owned()));
    }
    Ok(())
}

impl Object {
    /// Compact form for the on-chain pointer.
    pub fn to_head(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        out.extend(postcard::to_stdvec(self).expect("an object is plain data"));
        out
    }

    pub fn from_head(bytes: &[u8]) -> Result<Self> {
        match bytes.split_first() {
            Some((&VERSION, rest)) => {
                postcard::from_bytes(rest).map_err(|e| Error::Index(e.to_string()))
            }
            _ => Err(Error::Index("unknown pointer format".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(n: u8) -> Object {
        Object {
            key: ObjectKey([3; 32]),
            len: 100,
            layout: Layout { k: 1, n },
            deals: (0..n as u64).map(|i| u64::MAX - i).collect(),
        }
    }

    fn file() -> File {
        File {
            object: 0,
            offset: 10,
            len: 20,
            executable: false,
        }
    }

    #[test]
    fn insert_replace_remove() {
        let mut ix = Index::default();
        let a = ix
            .insert(
                object(1),
                vec![("d/x".into(), file()), ("dd".into(), file())],
            )
            .unwrap();
        assert_eq!(ix.under("d").count(), 1);
        assert_eq!(ix.under("d/").count(), 1);
        assert_eq!(ix.under("").count(), 2);
        let b = ix.insert(object(1), vec![("d/x".into(), file())]).unwrap();
        assert_ne!(a, b);
        assert_eq!(ix.files["d/x"].object, b);
        assert_eq!(ix.objects.len(), 2);
        assert_eq!(ix.remove("dd"), 1);
        assert!(!ix.objects.contains_key(&a), "unused objects are dropped");
        assert_eq!(Index::from_bytes(&ix.to_bytes()).unwrap(), ix);
    }

    #[test]
    fn links_carry_only_what_was_shared() {
        let mut ix = Index::default();
        let put = |ix: &mut Index, names: &[&str]| {
            let files = names.iter().map(|n| (n.to_string(), file())).collect();
            ix.insert(object(2), files).unwrap();
        };
        put(&mut ix, &["private/docs/a", "private/docs/b"]);
        put(&mut ix, &["private/c"]);
        let shared = Index::from_share(&ix.share("private/docs").unwrap()).unwrap();
        let names: Vec<_> = shared.files.keys().collect();
        assert_eq!(names, ["docs/a", "docs/b"]);
        // The key of a's object would also open b.
        assert!(matches!(
            ix.share("private/docs/a"),
            Err(Error::SharedObject)
        ));
        assert!(ix.share("nope").is_err());
        assert!(Index::from_share(&[]).is_err());
        assert!(Index::from_share(&[VERSION, 9]).is_err());
    }

    #[test]
    fn hostile_paths_are_rejected() {
        for bad in [
            "", "/a", "a/", "a//b", "..", "a/../b", "./a", "a\\b", "c:x", "a\0",
        ] {
            assert!(check_path(bad).is_err(), "{bad:?}");
            let mut ix = Index::default();
            assert!(ix.insert(object(1), vec![(bad.into(), file())]).is_err());
        }
        check_path("a/b..c/.hidden").unwrap();
    }

    #[test]
    fn inconsistent_indexes_are_rejected() {
        let mut ix = Index::default();
        ix.insert(object(1), vec![("a".into(), file())]).unwrap();
        ix.files.get_mut("a").unwrap().len = 91;
        assert!(Index::from_bytes(&ix.to_bytes()).is_err());
        ix.files.get_mut("a").unwrap().len = 1;
        ix.version = 9;
        assert!(Index::from_bytes(&ix.to_bytes()).is_err());
    }

    /// The contract caps the pointer at 1024 bytes, including the 40 that
    /// sealing adds.
    #[test]
    fn head_fits_on_chain() {
        let o = object(80);
        let head = o.to_head();
        assert!(head.len() + 40 <= 1024, "{}", head.len());
        assert_eq!(Object::from_head(&head).unwrap(), o);
        assert!(Object::from_head(&[]).is_err());
        assert!(Object::from_head(&[2, 0]).is_err());
    }
}
