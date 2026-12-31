//! Conversions between Rust types and contract values.

use crate::{Address, Error, Result};
use stellar_xdr::{ScBytes, ScMap, ScMapEntry, ScString, ScSymbol, ScVal, ScVec};

pub fn bytes(b: Vec<u8>) -> Result<ScVal> {
    Ok(ScVal::Bytes(ScBytes(b.try_into()?)))
}

pub fn string(s: &str) -> Result<ScVal> {
    Ok(ScVal::String(ScString(s.try_into()?)))
}

pub fn vec(items: Vec<ScVal>) -> Result<ScVal> {
    Ok(ScVal::Vec(Some(ScVec(items.try_into()?))))
}

/// A contract struct. The host requires the fields sorted by name.
pub fn map(mut fields: Vec<(&str, ScVal)>) -> Result<ScVal> {
    fields.sort_by_key(|(name, _)| *name);
    let entries = fields
        .into_iter()
        .map(|(name, val)| {
            Ok(ScMapEntry {
                key: ScVal::Symbol(ScSymbol(name.try_into()?)),
                val,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ScVal::Map(Some(ScMap(entries.try_into()?))))
}

pub fn field<T: FromVal>(v: &ScVal, name: &str) -> Result<T> {
    let ScVal::Map(Some(map)) = v else {
        return Err(unexpected("struct", v));
    };
    let entry = map
        .iter()
        .find(|e| matches!(&e.key, ScVal::Symbol(s) if s.0.as_slice() == name.as_bytes()));
    match entry {
        Some(e) => T::from_val(&e.val),
        None => Err(Error::Decode(format!("missing field {name}"))),
    }
}

pub fn has_field(v: &ScVal, name: &str) -> bool {
    matches!(v, ScVal::Map(Some(map)) if map
        .iter()
        .any(|e| matches!(&e.key, ScVal::Symbol(s) if s.0.as_slice() == name.as_bytes())))
}

pub fn unexpected(wanted: &str, got: &ScVal) -> Error {
    Error::Decode(format!("expected {wanted}, got {}", got.name()))
}

pub trait FromVal: Sized {
    fn from_val(v: &ScVal) -> Result<Self>;
}

macro_rules! scalar {
    ($($t:ty, $name:literal, $pat:pat => $out:expr;)*) => {$(
        impl FromVal for $t {
            fn from_val(v: &ScVal) -> Result<Self> {
                match v {
                    $pat => Ok($out),
                    _ => Err(unexpected($name, v)),
                }
            }
        }
    )*};
}

scalar! {
    u32, "u32", ScVal::U32(n) => *n;
    u64, "u64", ScVal::U64(n) => *n;
    i128, "i128", ScVal::I128(n) => (i128::from(n.hi) << 64) | i128::from(n.lo);
    (), "nothing", ScVal::Void => ();
    Address, "address", ScVal::Address(a) => Address(a.clone());
    // Anyone can put anything on chain, and these get printed to terminals.
    String, "string", ScVal::String(s) => s.0.to_utf8_string_lossy().replace(char::is_control, "?");
    Vec<u8>, "bytes", ScVal::Bytes(b) => b.0.to_vec();
}

impl FromVal for [u8; 32] {
    fn from_val(v: &ScVal) -> Result<Self> {
        Vec::<u8>::from_val(v)?
            .try_into()
            .map_err(|_| unexpected("32 bytes", v))
    }
}

impl<T: FromVal> FromVal for Option<T> {
    fn from_val(v: &ScVal) -> Result<Self> {
        match v {
            ScVal::Void => Ok(None),
            v => T::from_val(v).map(Some),
        }
    }
}

/// Lists. A blanket `Vec<T>` would clash with `Vec<u8>` for bytes.
macro_rules! list {
    ($($t:ty),*) => {$(
        impl FromVal for Vec<$t> {
            fn from_val(v: &ScVal) -> Result<Self> {
                match v {
                    ScVal::Vec(Some(items)) => items.iter().map(<$t>::from_val).collect(),
                    _ => Err(unexpected("list", v)),
                }
            }
        }
    )*};
}

list!(u64, crate::ProviderInfo);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i128_round_trip() {
        for n in [0, 1, -1, i128::MAX, i128::MIN, 1 << 64, -(1 << 64) - 5] {
            assert_eq!(i128::from_val(&ScVal::from(n)).unwrap(), n);
        }
    }

    #[test]
    fn strings_cannot_control_the_terminal() {
        let v = string("http://x/\x1b[2J\n").unwrap();
        assert_eq!(String::from_val(&v).unwrap(), "http://x/?[2J?");
    }

    #[test]
    fn structs_are_sorted_and_checked() {
        let v = map(vec![("b", 2u32.into()), ("a", 1u32.into())]).unwrap();
        let ScVal::Map(Some(m)) = &v else { panic!() };
        assert_eq!(m[0].val, 1u32.into());
        assert_eq!(field::<u32>(&v, "b").unwrap(), 2);
        assert!(field::<u64>(&v, "b").is_err());
        assert!(field::<u32>(&v, "c").is_err());
    }
}
