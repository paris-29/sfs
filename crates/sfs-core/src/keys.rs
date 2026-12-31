//! Secrets.
//!
//! Every object is encrypted under its own random key. Those keys live in the
//! index, the index is itself an object, and the pointer to it is sealed under
//! a key derived from the owner's Stellar secret. So the Stellar secret alone
//! is enough to recover everything.

use crate::{Error, Result};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const NONCE: usize = 24;
const CONTEXT: &[u8] = b"sfs/v1/head";
const WEB_LIST: &[u8] = b"sfs/v1/web/list";
const WEB_FILE: &[u8] = b"sfs/v1/web/file";

/// Key of a single object. Never reused for another object.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectKey(pub [u8; 32]);

#[cfg(feature = "random")]
impl ObjectKey {
    pub fn random() -> Self {
        Self(random())
    }
}

impl std::fmt::Debug for ObjectKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObjectKey(..)")
    }
}

fn derive(secret: &[u8], context: &[&[u8]]) -> [u8; 32] {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(None, secret)
        .expand_multi_info(context, &mut key)
        .expect("32 bytes is a valid length");
    key
}

/// What the website derives its keys from: a wallet's signature of a fixed message.
/// Wallets do not hand out the secret key, but always sign the same way.
pub struct WebKey(Vec<u8>);

impl WebKey {
    pub fn new(signature: &[u8]) -> Self {
        Self(signature.to_vec())
    }

    /// Key of the file that was given this salt. Salts are random, never counted:
    /// two browsers that do not know of each other must not pick the same one.
    pub fn file(&self, salt: &[u8; 8]) -> ObjectKey {
        ObjectKey(derive(&self.0, &[WEB_FILE, salt]))
    }

    /// Key for the list of files.
    pub fn list(&self) -> HeadKey {
        HeadKey(XChaCha20Poly1305::new(&derive(&self.0, &[WEB_LIST]).into()))
    }
}

/// Seals the pointer that an account publishes on chain.
pub struct HeadKey(XChaCha20Poly1305);

impl HeadKey {
    /// `seed` is the 32-byte Stellar secret seed.
    pub fn derive(seed: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(&derive(seed, &[CONTEXT]).into()))
    }

    #[cfg(feature = "random")]
    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        self.seal_with(random(), plain)
    }

    /// `nonce` has to be random.
    pub fn seal_with(&self, nonce: [u8; NONCE], plain: &[u8]) -> Vec<u8> {
        let payload = Payload {
            msg: plain,
            aad: CONTEXT,
        };
        let sealed = self
            .0
            .encrypt(XNonce::from_slice(&nonce), payload)
            .expect("message is short");
        [&nonce[..], &sealed].concat()
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        let (nonce, msg) = sealed.split_at_checked(NONCE).ok_or(Error::Decrypt)?;
        self.0
            .decrypt(XNonce::from_slice(nonce), Payload { msg, aad: CONTEXT })
            .map_err(|_| Error::Decrypt)
    }
}

#[cfg(feature = "random")]
fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    getrandom::fill(&mut out).expect("the operating system provides randomness");
    out
}

#[cfg(all(test, feature = "random"))]
mod tests {
    use super::*;

    #[test]
    fn head_round_trip() {
        let key = HeadKey::derive(&[1; 32]);
        let mut sealed = key.seal(b"hello");
        assert_eq!(key.open(&sealed).unwrap(), b"hello");
        assert!(HeadKey::derive(&[2; 32]).open(&sealed).is_err());
        sealed[30] ^= 1;
        assert!(key.open(&sealed).is_err());
        assert!(key.open(&[0; 3]).is_err());
    }

    #[test]
    fn website_keys_differ_from_each_other() {
        let web = WebKey::new(&[1; 64]);
        assert!(web.file(&[0; 8]) != web.file(&[1; 8]));
        assert!(web.file(&[0; 8]) == WebKey::new(&[1; 64]).file(&[0; 8]));
        let sealed = web.list().seal(b"list");
        assert_eq!(web.list().open(&sealed).unwrap(), b"list");
        assert!(WebKey::new(&[2; 64]).list().open(&sealed).is_err());
        assert!(HeadKey::derive(&[1; 32]).open(&sealed).is_err());
    }

    #[test]
    fn debug_hides_the_key() {
        assert_eq!(format!("{:?}", ObjectKey([9; 32])), "ObjectKey(..)");
    }
}
