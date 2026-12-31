//! What there is to know about ledger entries without a network connection.
//! Shared with the website, which talks to the RPC server by itself.

use crate::{Address, Error, Result, val};
use sha2::{Digest, Sha256};
use stellar_xdr::{
    AccountId, ContractDataDurability, ContractId, Hash, HostFunction, InvokeContractArgs,
    InvokeHostFunctionOp, LedgerEntryData, LedgerKey, LedgerKeyAccount, LedgerKeyContractData,
    Limits, Memo, MuxedAccount, Operation, OperationBody, Preconditions, PublicKey, ReadXdr,
    ScAddress, ScSymbol, ScVal, SequenceNumber, SorobanAuthorizationEntry,
    SorobanAuthorizedFunction, SorobanAuthorizedInvocation, SorobanCredentials,
    SorobanTransactionData, TimeBounds, TimePoint, Transaction, TransactionEnvelope,
    TransactionExt, TransactionV1Envelope, Uint256, VecM, WriteXdr,
};

/// Plenty for what this deals with, and stops nested nonsense.
const LIMITS: Limits = Limits {
    depth: 50,
    len: 1 << 20,
};

/// The ledger entry in which the shelf contract keeps a part. Temporary parts are
/// apart from the others.
pub fn part_key(contract: &[u8; 32], id: &[u8; 32], temporary: bool) -> Result<LedgerKey> {
    Ok(LedgerKey::ContractData(LedgerKeyContractData {
        contract: ScAddress::Contract(ContractId(Hash(*contract))),
        key: val::bytes(id.to_vec())?,
        durability: if temporary {
            ContractDataDurability::Temporary
        } else {
            ContractDataDurability::Persistent
        },
    }))
}

pub fn part_key_xdr(contract: &[u8; 32], id: &[u8; 32], temporary: bool) -> Result<String> {
    Ok(part_key(contract, id, temporary)?.to_xdr_base64(LIMITS)?)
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

fn account_id(who: &Address) -> Result<AccountId> {
    match &who.0 {
        ScAddress::Account(id) => Ok(id.clone()),
        _ => Err(Error::Input(format!("{who} is not an account (G...)"))),
    }
}

/// The ledger entry with the balance and sequence number of an account.
pub fn account_key_xdr(who: &Address) -> Result<String> {
    let key = LedgerKey::Account(LedgerKeyAccount {
        account_id: account_id(who)?,
    });
    Ok(key.to_xdr_base64(LIMITS)?)
}

/// Sequence number and balance, in stroops, from an account's ledger entry.
pub fn read_account_xdr(xdr: &str) -> Result<(i64, i64)> {
    match LedgerEntryData::from_xdr_base64(xdr, LIMITS)? {
        LedgerEntryData::Account(a) => Ok((a.seq_num.0, a.balance)),
        _ => Err(Error::Decode("not an account".into())),
    }
}

/// A call for a wallet to sign, once it has been simulated and went through
/// [`prepare_xdr`].
pub fn call_xdr(
    who: &Address,
    contract: [u8; 32],
    function: &str,
    args: Vec<ScVal>,
    seq: i64,
) -> Result<String> {
    let AccountId(PublicKey::PublicKeyTypeEd25519(source)) = account_id(who)?;
    let tx = call(source, contract, function, args, seq, 100)?;
    envelope_xdr(tx)
}

/// What simulation found out about a transaction.
pub struct Simulated {
    /// Resources, in base64.
    pub data: String,
    pub min_fee: u64,
}

/// Fills in resources and fee. Returns the most that the transaction can cost.
///
/// Also adds the permission of the account that sends the transaction, where the call
/// needs one, for this very call and nothing else. The server suggests permissions
/// too, but it does not get to decide what somebody signs.
pub fn prepare_xdr(
    envelope: &str,
    simulated: &Simulated,
    inclusion_fee: u32,
    expires: u64,
) -> Result<(String, u32)> {
    let TransactionEnvelope::Tx(TransactionV1Envelope { mut tx, .. }) =
        TransactionEnvelope::from_xdr_base64(envelope, LIMITS)?
    else {
        return Err(Error::Decode("not a transaction".into()));
    };
    let data = SorobanTransactionData::from_xdr_base64(&simulated.data, LIMITS)?;
    fill(&mut tx, data, simulated.min_fee, inclusion_fee)?;
    tx.cond = Preconditions::Time(TimeBounds {
        min_time: TimePoint(0),
        max_time: TimePoint(expires),
    });
    let mut operations = tx.operations.to_vec();
    if let Some(OperationBody::InvokeHostFunction(op)) = operations.first_mut().map(|o| &mut o.body)
        && let HostFunction::InvokeContract(call) = &op.host_function
        && let Some(root_invocation) = permission(call)?
    {
        op.auth = vec![SorobanAuthorizationEntry {
            credentials: SorobanCredentials::SourceAccount,
            root_invocation,
        }]
        .try_into()?;
    }
    tx.operations = operations.try_into()?;
    let fee = tx.fee;
    Ok((envelope_xdr(tx)?, fee))
}

/// What the owner has to allow for a call, if anything.
fn permission(call: &InvokeContractArgs) -> Result<Option<SorobanAuthorizedInvocation>> {
    let invocation = |call, inner: Vec<_>| -> Result<_> {
        Ok(SorobanAuthorizedInvocation {
            function: SorobanAuthorizedFunction::ContractFn(call),
            sub_invocations: inner.try_into()?,
        })
    };
    match call.function_name.0.as_slice() {
        b"set_head" => invocation(call.clone(), vec![]).map(Some),
        b"put_listed" => {
            let [_, _, _, owner, ScVal::Address(book), version, index] = call.args.as_slice()
            else {
                return Err(Error::Decode("not a call to store a file".into()));
            };
            let list = InvokeContractArgs {
                contract_address: book.clone(),
                function_name: ScSymbol("set_head".try_into()?),
                args: vec![owner.clone(), version.clone(), index.clone()].try_into()?,
            };
            // The contract asks for this one without arguments.
            let outer = InvokeContractArgs {
                args: VecM::default(),
                ..call.clone()
            };
            invocation(outer, vec![invocation(list, vec![])?]).map(Some)
        }
        _ => Ok(None),
    }
}

/// State can move between simulation and inclusion. Some unused budget is cheap
/// next to a failed transaction.
pub(crate) fn fill(
    tx: &mut Transaction,
    mut data: SorobanTransactionData,
    min_fee: u64,
    inclusion_fee: u32,
) -> Result<()> {
    let range = || Error::Rejected("the fee is out of range".into());
    let resource_fee = with_margin(min_fee);
    data.resources.instructions = data
        .resources
        .instructions
        .saturating_add(data.resources.instructions / 20 + 200_000);
    data.resource_fee = i64::try_from(resource_fee).map_err(|_| range())?;
    tx.fee =
        u32::try_from(resource_fee.saturating_add(inclusion_fee.into())).map_err(|_| range())?;
    tx.ext = TransactionExt::V1(data);
    Ok(())
}

pub(crate) fn with_margin(min_fee: u64) -> u64 {
    min_fee.saturating_add(min_fee / 10)
}

fn envelope_xdr(tx: Transaction) -> Result<String> {
    Ok(TransactionEnvelope::Tx(TransactionV1Envelope {
        tx,
        signatures: VecM::default(),
    })
    .to_xdr_base64(LIMITS)?)
}

/// A transaction that is only ever simulated, to read from a contract. It has no
/// signature and could not be submitted.
pub fn view_xdr(contract: [u8; 32], function: &str, args: Vec<ScVal>) -> Result<String> {
    envelope_xdr(call(Uint256([0; 32]), contract, function, args, 0, 100)?)
}

/// Reads the return value of a simulated call.
pub fn read_result<T: val::FromVal>(xdr: &str) -> Result<T> {
    T::from_val(&ScVal::from_xdr_base64(xdr, LIMITS)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract_text;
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
    fn a_wallet_is_only_asked_to_allow_the_call_itself() {
        let who: Address = "GAAZI4TCR3TY5OJHCTJC2A4QSY6CJWJH5IAJTGKIN2ER7LBNVKOCCWN7"
            .parse()
            .unwrap();
        let book: Address = contract_text(&[2; 32]).parse().unwrap();
        let listed: Vec<ScVal> = vec![
            val::bytes(vec![1; 500]).unwrap(),
            1u32.into(),
            ScVal::Bool(true),
            (&who).into(),
            (&book).into(),
            4u32.into(),
            val::bytes(vec![2; 5]).unwrap(),
        ];
        let sim = Simulated {
            data: SorobanTransactionData::default()
                .to_xdr_base64(LIMITS)
                .unwrap(),
            min_fee: 1000,
        };
        // Function, arguments, permissions, permissions within those.
        let calls = [
            ("put", vec![], 0, 0),
            ("set_head", vec![5u64.into()], 1, 0),
            ("put_listed", listed, 1, 1),
        ];
        for (name, args, outer, inner) in calls {
            let plain = call_xdr(&who, [1; 32], name, args, 7).unwrap();
            let (xdr, fee) = prepare_xdr(&plain, &sim, 100, 99).unwrap();
            assert_eq!(fee, 1200);
            let TransactionEnvelope::Tx(e) =
                TransactionEnvelope::from_xdr_base64(xdr, LIMITS).unwrap()
            else {
                panic!("wrong kind")
            };
            assert_eq!(e.tx.seq_num.0, 7);
            let OperationBody::InvokeHostFunction(op) = &e.tx.operations[0].body else {
                panic!("wrong kind")
            };
            assert_eq!(op.auth.len(), outer);
            if let Some(auth) = op.auth.first() {
                assert_eq!(auth.root_invocation.sub_invocations.len(), inner);
            }
        }
        let plain = call_xdr(&who, [1; 32], "put", vec![], 7).unwrap();
        let too_much = Simulated {
            min_fee: u64::MAX,
            ..sim
        };
        assert!(prepare_xdr(&plain, &too_much, 100, 99).is_err());
        assert!(account_key_xdr(&contract_text(&[1; 32]).parse().unwrap()).is_err());
    }

    #[test]
    fn views_can_be_built_offline() {
        assert!(view_xdr([1; 32], "deal", vec![5u64.into()]).is_ok());
        assert!(part_key_xdr(&[1; 32], &[2; 32], false).is_ok());
    }
}
