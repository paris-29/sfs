//! What there is to know about ledger entries without a network connection.
//! Shared with the website, which talks to the RPC server by itself.

use crate::{Error, Result, val};
use sha2::{Digest, Sha256};
use stellar_xdr::{
    ContractDataDurability, ContractId, Hash, HostFunction, InvokeContractArgs,
    InvokeHostFunctionOp, LedgerEntryData, LedgerKey, LedgerKeyContractData, Limits, Memo,
    MuxedAccount, Operation, OperationBody, Preconditions, ReadXdr, ScAddress, ScSymbol, ScVal,
    SequenceNumber, Transaction, TransactionEnvelope, TransactionExt, TransactionV1Envelope,
    Uint256, VecM, WriteXdr,
};

/// Plenty for what this deals with, and stops nested nonsense.
const LIMITS: Limits = Limits {
    depth: 50,
    len: 1 << 20,
};

/// The ledger entry in which the shelf contract keeps a part.
pub fn part_key(contract: &[u8; 32], id: &[u8; 32]) -> Result<LedgerKey> {
    Ok(LedgerKey::ContractData(LedgerKeyContractData {
        contract: ScAddress::Contract(ContractId(Hash(*contract))),
        key: val::bytes(id.to_vec())?,
        durability: ContractDataDurability::Persistent,
    }))
}

pub fn part_key_xdr(contract: &[u8; 32], id: &[u8; 32]) -> Result<String> {
    Ok(part_key(contract, id)?.to_xdr_base64(LIMITS)?)
}

/// Takes a part out of its ledger entry. The RPC server is not trusted: the part
/// must have the hash it was asked for by.
pub fn read_part(entry: LedgerEntryData, id: &[u8; 32]) -> Result<Vec<u8>> {
    match entry {
        LedgerEntryData::ContractData(entry) => match entry.val {
            ScVal::Bytes(data) if <[u8; 32]>::from(Sha256::digest(data.as_slice())) == *id => {
                Ok(data.0.into())
            }
            _ => Err(Error::Decode("the server sent a different file".into())),
        },
        _ => Err(Error::Decode("not contract data".into())),
    }
}

pub fn read_part_xdr(xdr: &str, id: &[u8; 32]) -> Result<Vec<u8>> {
    read_part(LedgerEntryData::from_xdr_base64(xdr, LIMITS)?, id)
}

pub(crate) fn call(
    source: Uint256,
    contract: [u8; 32],
    function: &str,
    args: Vec<ScVal>,
    seq: i64,
    fee: u32,
) -> Result<Transaction> {
    let call = InvokeContractArgs {
        contract_address: ScAddress::Contract(ContractId(Hash(contract))),
        function_name: ScSymbol(function.try_into()?),
        args: args.try_into()?,
    };
    let operation = Operation {
        source_account: None,
        body: OperationBody::InvokeHostFunction(InvokeHostFunctionOp {
            host_function: HostFunction::InvokeContract(call),
            auth: VecM::default(),
        }),
    };
    Ok(Transaction {
        source_account: MuxedAccount::Ed25519(source),
        fee,
        seq_num: SequenceNumber(seq),
        cond: Preconditions::None,
        memo: Memo::None,
        operations: vec![operation].try_into()?,
        ext: TransactionExt::V0,
    })
}

/// A transaction that is only ever simulated, to read from a contract. It has no
/// signature and could not be submitted.
pub fn view_xdr(contract: [u8; 32], function: &str, args: Vec<ScVal>) -> Result<String> {
    let tx = call(Uint256([0; 32]), contract, function, args, 0, 100)?;
    Ok(TransactionEnvelope::Tx(TransactionV1Envelope {
        tx,
        signatures: VecM::default(),
    })
    .to_xdr_base64(LIMITS)?)
}

/// Reads the return value of a simulated call.
pub fn read_result<T: val::FromVal>(xdr: &str) -> Result<T> {
    T::from_val(&ScVal::from_xdr_base64(xdr, LIMITS)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_xdr::{ContractDataEntry, ExtensionPoint};

    #[test]
    fn a_lying_server_is_noticed() {
        let data = b"hello".to_vec();
        let id = <[u8; 32]>::from(Sha256::digest(&data));
        let entry = |val| {
            LedgerEntryData::ContractData(ContractDataEntry {
                ext: ExtensionPoint::V0,
                contract: ScAddress::Contract(ContractId(Hash([1; 32]))),
                key: ScVal::Void,
                durability: ContractDataDurability::Persistent,
                val,
            })
        };
        let good = entry(val::bytes(data.clone()).unwrap());
        assert_eq!(read_part(good.clone(), &id).unwrap(), data);
        assert!(read_part(good, &[0; 32]).is_err());
        assert!(read_part(entry(ScVal::Void), &id).is_err());
    }

    #[test]
    fn views_can_be_built_offline() {
        assert!(view_xdr([1; 32], "deal", vec![5u64.into()]).is_ok());
        assert!(part_key_xdr(&[1; 32], &[2; 32]).is_ok());
    }
}
