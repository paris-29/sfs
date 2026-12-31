//! The file index: which object holds which file.
//!
//! Many small files are packed into one object, because every shard costs its
//! provider a transaction per epoch no matter how small it is.
//!
//! The index holds every object key. It is only ever stored encrypted, except
//! for the owner's local copy.

use crate::{Error, Result, codec::Layout, keys::ObjectKey, merkle::Hash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const VERSION: u8 = 2;

/// Everything needed to fetch and decrypt an object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub key: ObjectKey,
    pub len: u64,
    pub home: Home,
}

/// Where an object is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Home {
    /// Shards on storage nodes. Shard roots, sizes and providers are not
    /// repeated here: the deals on chain are the source of truth.
    Nodes {
        layout: Layout,
        /// Deal of each shard, by position.
        deals: Vec<u64>,
    },
    /// The whole object on the ledger, see [`crate::capsule`].
    Ledger {
        /// The contract that holds it.
        contract: Hash,
        id: Hash,
    },
}

/// An object and the files in it that are shared.
pub type Shared = (Object, Vec<(String, File)>);

/// Objects as version 1 wrote them, when nodes were the only option.
#[derive(Deserialize)]
struct ObjectV1 {
    key: ObjectKey,
    len: u64,
    layout: Layout,
    deals: Vec<u64>,
}

impl From<ObjectV1> for Object {
    fn from(o: ObjectV1) -> Self {
        Self {
            key: o.key,
            len: o.len,
            home: Home::Nodes {
                layout: o.layout,
                deals: o.deals,
            },
        }
    }
}

#[derive(Deserialize)]
struct IndexV1 {
    next_object: u64,
    objects: BTreeMap<u64, ObjectV1>,
    files: BTreeMap<String, File>,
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
    /// Objects that may only be with providers the owner chose. Links do not say so.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub own: BTreeSet<u64>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            version: VERSION,
            next_object: 0,
            objects: BTreeMap::new(),
            files: BTreeMap::new(),
            own: BTreeSet::new(),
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

    /// The objects behind the files at or below `path`, for a link. Whoever has
    /// it can read them, and there is no way to take that back.
    pub fn share(&self, path: &str) -> Result<Vec<Shared>> {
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
            shared.push((self.objects[&id].clone(), files));
        }
        if shared.is_empty() {
            return Err(Error::Path(path.to_owned()));
        }
        Ok(shared)
    }

    /// The reverse of [`Index::share`].
    pub fn from_shared(shared: Vec<Shared>) -> Result<Self> {
        let mut index = Index::default();
        for (object, files) in shared {
            index.insert(object, files)?;
        }
        index.check()?;
        Ok(index)
    }

    /// Reads the payload of a link made by version 1.
    pub fn from_share_v1(bytes: &[u8]) -> Result<Self> {
        let shared: Vec<(ObjectV1, Vec<(String, File)>)> = match bytes.split_first() {
            Some((1, rest)) => {
                postcard::from_bytes(rest).map_err(|e| Error::Index(e.to_string()))?
            }
            _ => return Err(Error::Index("unknown link format".into())),
        };
        Self::from_shared(shared.into_iter().map(|(o, f)| (o.into(), f)).collect())
    }

    fn prune(&mut self) {
        let used: BTreeSet<u64> = self.files.values().map(|f| f.object).collect();
        self.objects.retain(|id, _| used.contains(id));
        self.own.retain(|id| used.contains(id));
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("the index is plain data")
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Version {
            version: u8,
        }
        let damaged = |e: serde_json::Error| Error::Index(e.to_string());
        let Version { version } = serde_json::from_slice(bytes).map_err(damaged)?;
        let index = match version {
            1 => {
                let old: IndexV1 = serde_json::from_slice(bytes).map_err(damaged)?;
                Index {
                    version: VERSION,
                    next_object: old.next_object,
                    objects: old
                        .objects
                        .into_iter()
                        .map(|(i, o)| (i, o.into()))
                        .collect(),
                    files: old.files,
                    own: BTreeSet::new(),
                }
            }
            VERSION => serde_json::from_slice(bytes).map_err(damaged)?,
            v => return Err(Error::Index(format!("version {v} is not supported"))),
        };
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
        let read = |e: postcard::Error| Error::Index(e.to_string());
        match bytes.split_first() {
            Some((&VERSION, rest)) => postcard::from_bytes(rest).map_err(read),
            Some((1, rest)) => postcard::from_bytes::<ObjectV1>(rest)
                .map(Object::from)
                .map_err(read),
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
            home: Home::Nodes {
                layout: Layout { k: 1, n },
                deals: (0..n as u64).map(|i| u64::MAX - i).collect(),
            },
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
        ix.own.extend([a, b]);
        assert_eq!(ix.remove("dd"), 1);
        assert!(!ix.objects.contains_key(&a), "unused objects are dropped");
        assert!(ix.own.iter().eq([&b]));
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
        let shared = Index::from_shared(ix.share("private/docs").unwrap()).unwrap();
        let names: Vec<_> = shared.files.keys().collect();
        assert_eq!(names, ["docs/a", "docs/b"]);
        // The key of a's object would also open b.
        assert!(matches!(
            ix.share("private/docs/a"),
            Err(Error::SharedObject)
        ));
        assert!(ix.share("nope").is_err());
        assert!(Index::from_share_v1(&[]).is_err());
        assert!(Index::from_share_v1(&[1, 9]).is_err());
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
        assert!(Object::from_head(&[9, 0]).is_err());
    }

    /// Accounts that published before there was a choice must still recover.
    #[test]
    fn version_1_is_still_read() {
        let key = serde_json::to_string(&ObjectKey([3; 32])).unwrap();
        let json = format!(
            r#"{{"version":1,"next_object":5,"objects":{{"4":{{"key":{key},"len":100,
            "layout":{{"k":1,"n":2}},"deals":[18446744073709551615,18446744073709551614]}}}},
            "files":{{"a":{{"object":4,"offset":10,"len":20,"executable":false}}}}}}"#
        );
        let index = Index::from_bytes(json.as_bytes()).unwrap();
        assert_eq!(index.objects[&4], object(2));
        assert_eq!(index.version, VERSION);
        assert_eq!(Index::from_bytes(&index.to_bytes()).unwrap(), index);

        #[derive(Serialize)]
        struct Old(ObjectKey, u64, Layout, Vec<u64>);
        let old = Old(
            ObjectKey([3; 32]),
            100,
            Layout { k: 1, n: 2 },
            vec![u64::MAX, u64::MAX - 1],
        );
        let head = [vec![1], postcard::to_stdvec(&old).unwrap()].concat();
        assert_eq!(Object::from_head(&head).unwrap(), object(2));
        let share = vec![(old, vec![("a".to_string(), file())])];
        let share = [vec![1], postcard::to_stdvec(&share).unwrap()].concat();
        let index = Index::from_share_v1(&share).unwrap();
        assert_eq!(index.objects[&0], object(2));
    }
}
