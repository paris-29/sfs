//! The parts of SFS that need neither a network nor a chain.
//!
//! * [`capsule`] packs small files for the ledger itself
//! * [`codec`] turns a byte stream into encrypted, erasure-coded shards and back
//! * [`merkle`] commits to a shard and proves possession of parts of it
//! * [`index`] maps file paths to stored objects
//! * [`keys`] derives and uses the owner's secrets
//! * [`link`] is what one hands to others so that they can read files

pub mod capsule;
pub mod codec;
pub mod index;
pub mod keys;
pub mod link;
pub mod merkle;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("data is corrupt or the key is wrong")]
    Decrypt,
    #[error("need {need} shards to rebuild this object, have {have}")]
    NotEnoughShards { need: usize, have: usize },
    #[error("invalid layout: {0}")]
    Layout(&'static str),
    #[error("invalid path {0:?}")]
    Path(String),
    #[error(
        "these files were stored together with others, and a link would open all of them. Store them again on their own first"
    )]
    SharedObject,
    #[error("{0}")]
    Capsule(&'static str),
    #[error("this is not an SFS link")]
    Link,
    #[error("cannot read index: {0}")]
    Index(String),
    #[error("erasure coding failed: {0}")]
    Erasure(#[from] reed_solomon_simd::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
