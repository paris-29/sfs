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

/// Seals the pointer that an account publishes on chain.
pub struct HeadKey(XChaCha20Poly1305);

impl HeadKey {
    /// `seed` is the 32-byte Stellar secret seed.
    pub fn derive(seed: &[u8; 32]) -> Self {
        let mut key = [0; 32];
        Hkdf::<Sha256>::new(None, seed)
            .expand(CONTEXT, &mut key)
            .expect("32 bytes is a valid length");
        Self(XChaCha20Poly1305::new(&key.into()))
    }

    #[cfg(feature = "random")]
    pub fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let nonce: [u8; NONCE] = random();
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
    fn debug_hides_the_key() {
        assert_eq!(format!("{:?}", ObjectKey([9; 32])), "ObjectKey(..)");
    }
}
