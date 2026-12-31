//! Typed client for the SFS contracts.
//!
//! Without the `client` feature, only the parts that need no network are built.
//! The website uses those.

mod amount;
#[cfg(feature = "client")]
mod client;
pub mod ledger;
mod types;
pub mod val;

pub use amount::{MIB, format_amount, parse_amount};
#[cfg(feature = "client")]
pub use client::{Account, Client, Part};
use std::str::FromStr;
use stellar_xdr::{ContractId, Hash, ScAddress, ScVal};
pub use types::*;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Contract(ContractError),
    #[error("the network rejected the call: {0}")]
    Rejected(String),
    #[error("transaction {0} was not included in time")]
    Expired(String),
    #[cfg(feature = "client")]
    #[error("cannot reach the Stellar RPC server: {0}")]
    Rpc(Box<stellar_rpc_client::Error>),
    #[error("unexpected data from the contract: {0}")]
    Decode(String),
    #[error("{0}")]
    Input(String),
}

#[cfg(feature = "client")]
impl From<stellar_rpc_client::Error> for Error {
    fn from(e: stellar_rpc_client::Error) -> Self {
        Error::Rpc(Box::new(e))
    }
}

impl From<stellar_xdr::Error> for Error {
    fn from(e: stellar_xdr::Error) -> Self {
        Error::Decode(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn is(&self, code: ContractError) -> bool {
        matches!(self, Error::Contract(c) if *c == code)
    }
}

/// An account or contract address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(pub(crate) ScAddress);

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Address {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        ScAddress::from_str(s)
            .map(Self)
            .map_err(|_| Error::Input(format!("{s:?} is not a Stellar address")))
    }
}

impl From<&Address> for ScVal {
    fn from(a: &Address) -> Self {
        ScVal::Address(a.0.clone())
    }
}

/// Reads a contract id (`C...`).
pub fn contract_id(text: &str) -> Result<[u8; 32]> {
    stellar_strkey::Contract::from_string(text.trim())
        .map(|c| c.0)
        .map_err(|_| Error::Input(format!("{text:?} is not a contract id (C...)")))
}

/// The `C...` form of a contract id.
pub fn contract_text(id: &[u8; 32]) -> String {
    ScAddress::Contract(ContractId(Hash(*id))).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_errors_are_recognised() {
        let text = "HostError: Error(Contract, #14)\n\nEvent log";
        assert_eq!(ContractError::find(text), Some(ContractError::InvalidProof));
        assert_eq!(ContractError::find("Error(Contract, #999)"), None);
        assert_eq!(ContractError::find("Error(WasmVm, InvalidAction)"), None);
    }

    #[test]
    fn contract_ids_round_trip() {
        let text = contract_text(&[5; 32]);
        assert!(text.starts_with('C'));
        assert_eq!(contract_id(&text).unwrap(), [5; 32]);
        assert!(contract_id("CABC").is_err());
    }
}
