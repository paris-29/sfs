//! Typed client for the SFS contract.

mod amount;
mod types;
mod val;

pub use amount::{MIB, format_amount, parse_amount};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest, Sha256};
use std::{str::FromStr, time::Duration};
use stellar_rpc_client::{Client as Rpc, SimulateTransactionResponse};
use stellar_xdr::{
    AccountId, ContractId, DecoratedSignature, Hash, HostFunction, InvokeContractArgs,
    InvokeHostFunctionOp, Memo, MuxedAccount, Operation, OperationBody, Preconditions, PublicKey,
    ScAddress, ScSymbol, ScVal, SequenceNumber, Signature, SignatureHint, TimeBounds, TimePoint,
    Transaction, TransactionEnvelope, TransactionExt, TransactionResultResult,
    TransactionV1Envelope, Uint256, VecM,
};
pub use types::*;
use val::FromVal;

/// How long a submitted transaction may still be included. After this it has
/// either happened or never will, so the outcome is always known.
const VALIDITY: Duration = Duration::from_secs(60);
const ATTEMPTS: u32 = 8;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Contract(ContractError),
    #[error("the network rejected the call: {0}")]
    Rejected(String),
    #[error("transaction {0} was not included in time")]
    Expired(String),
    #[error("cannot reach the Stellar RPC server: {0}")]
    Rpc(Box<stellar_rpc_client::Error>),
    #[error("unexpected data from the contract: {0}")]
    Decode(String),
    #[error("{0}")]
    Input(String),
}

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

/// An account's secret key.
#[derive(Clone)]
pub struct Account(SigningKey);

impl Account {
    /// Parses an `S...` secret.
    pub fn from_secret(secret: &str) -> Result<Self> {
        let key = stellar_strkey::ed25519::PrivateKey::from_string(secret.trim())
            .map_err(|_| Error::Input("not a valid Stellar secret key (S...)".into()))?;
        Ok(Self::from_seed(key.0))
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn secret(&self) -> String {
        let key = stellar_strkey::ed25519::PrivateKey(self.seed());
        stellar_strkey::Unredacted(&key).to_string().to_string()
    }

    /// The `G...` address.
    pub fn address(&self) -> Address {
        Address(ScAddress::Account(AccountId(
            PublicKey::PublicKeyTypeEd25519(self.public()),
        )))
    }

    fn public(&self) -> Uint256 {
        Uint256(self.0.verifying_key().to_bytes())
    }
}

pub struct Client {
    rpc: Rpc,
    network_id: [u8; 32],
    contract: ContractId,
    account: Account,
    /// Upper bound for the inclusion fee, in stroops.
    inclusion_fee: u32,
    /// One transaction at a time, so sequence numbers stay in order.
    lock: tokio::sync::Mutex<()>,
}

enum Outcome {
    Done(ScVal),
    /// Certain to have had no effect, and worth simulating again.
    Retry(Error),
}

impl Client {
    pub fn new(rpc: &str, passphrase: &str, contract: &str, account: Account) -> Result<Self> {
        let contract = stellar_strkey::Contract::from_string(contract)
            .map_err(|_| Error::Input(format!("{contract:?} is not a contract id (C...)")))?;
        Ok(Self {
            rpc: Rpc::new(rpc)?,
            network_id: Sha256::digest(passphrase).into(),
            contract: ContractId(Hash(contract.0)),
            account,
            inclusion_fee: 10_000,
            lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn address(&self) -> Address {
        self.account.address()
    }

    // --- views ------------------------------------------------------------

    pub async fn config(&self) -> Result<Config> {
        self.view("config", vec![]).await
    }

    pub async fn epoch(&self) -> Result<u32> {
        self.view("epoch", vec![]).await
    }

    pub async fn beacon_epoch(&self) -> Result<Option<u32>> {
        let beacon: Option<Beacon> = self.view("beacon", vec![]).await?;
        Ok(beacon.map(|b| b.epoch))
    }

    pub async fn deal(&self, id: u64) -> Result<Deal> {
        self.view("deal", vec![id.into()]).await
    }

    pub async fn challenge(&self, id: u64) -> Result<Vec<u64>> {
        self.view("challenge", vec![id.into()]).await
    }

    pub async fn balance(&self, who: &Address) -> Result<i128> {
        self.view("balance", vec![who.into()]).await
    }

    pub async fn provider(&self, who: &Address) -> Result<Provider> {
        self.view("provider", vec![who.into()]).await
    }

    pub async fn providers(&self) -> Result<Vec<ProviderInfo>> {
        const PAGE: u32 = 50;
        let mut all = Vec::new();
        loop {
            let start = all.len() as u32;
            let page: Vec<ProviderInfo> = self
                .view("providers", vec![start.into(), PAGE.into()])
                .await?;
            let last = page.len() < PAGE as usize;
            all.extend(page);
            if last {
                return Ok(all);
            }
        }
    }

    pub async fn head(&self, who: &Address) -> Result<Option<Head>> {
        self.view("head", vec![who.into()]).await
    }

    // --- transactions -----------------------------------------------------

    pub async fn deposit(&self, amount: i128) -> Result<i128> {
        self.invoke("deposit", vec![(&self.address()).into(), amount.into()])
            .await
    }

    pub async fn withdraw(&self, amount: i128) -> Result<i128> {
        self.invoke("withdraw", vec![(&self.address()).into(), amount.into()])
            .await
    }

    pub async fn register(
        &self,
        endpoint: &str,
        base: i128,
        price: i128,
        capacity: u64,
    ) -> Result<()> {
        let args = vec![
            (&self.address()).into(),
            val::string(endpoint)?,
            base.into(),
            price.into(),
            capacity.into(),
        ];
        self.invoke("register", args).await
    }

    pub async fn create_deals(&self, offers: &[Offer]) -> Result<()> {
        let offers = offers.iter().map(Offer::to_val).collect::<Result<_>>()?;
        self.invoke(
            "create_deals",
            vec![(&self.address()).into(), val::vec(offers)?],
        )
        .await
    }

    pub async fn cancel_deal(&self, id: u64) -> Result<()> {
        self.invoke("cancel_deal", vec![id.into()]).await
    }

    pub async fn accept_deal(&self, id: u64) -> Result<u32> {
        self.invoke("accept_deal", vec![id.into()]).await
    }

    /// Makes sure the current epoch has a seed.
    pub async fn poke(&self) -> Result<()> {
        let _: Beacon = self.invoke("poke", vec![]).await?;
        Ok(())
    }

    /// Each proof is a leaf and its Merkle path.
    pub async fn prove(&self, id: u64, proofs: Vec<(Vec<u8>, Vec<u8>)>) -> Result<()> {
        let proofs = proofs
            .into_iter()
            .map(|(data, path)| {
                val::map(vec![
                    ("data", val::bytes(data)?),
                    ("path", val::bytes(path)?),
                ])
            })
            .collect::<Result<_>>()?;
        self.invoke("prove", vec![id.into(), val::vec(proofs)?])
            .await
    }

    pub async fn settle(&self, id: u64) -> Result<Status> {
        self.invoke("settle", vec![id.into()]).await
    }

    pub async fn set_head(&self, version: u32, data: Vec<u8>) -> Result<u32> {
        let args = vec![(&self.address()).into(), version.into(), val::bytes(data)?];
        self.invoke("set_head", args).await
    }

    // --- plumbing ---------------------------------------------------------

    async fn view<T: FromVal>(&self, function: &str, args: Vec<ScVal>) -> Result<T> {
        let tx = self.transaction(function, args, 0)?;
        let sim = self.simulate(&tx).await?;
        T::from_val(&result_of(&sim)?)
    }

    async fn invoke<T: FromVal>(&self, function: &str, args: Vec<ScVal>) -> Result<T> {
        let _guard = self.lock.lock().await;
        let mut attempt = 1;
        loop {
            match self.try_invoke(function, args.clone()).await? {
                Outcome::Done(value) => return T::from_val(&value),
                Outcome::Retry(e) if attempt == ATTEMPTS => return Err(e),
                Outcome::Retry(e) => {
                    tracing::debug!(function, attempt, "retrying: {e}");
                    tokio::time::sleep(backoff(attempt)).await;
                    attempt += 1;
                }
            }
        }
    }

    async fn try_invoke(&self, function: &str, args: Vec<ScVal>) -> Result<Outcome> {
        let address = self.address().to_string();
        let entry = self.rpc.get_account(&address).await.map_err(|e| match e {
            stellar_rpc_client::Error::NotFound(..) => Error::Input(format!(
                "account {address} does not exist on this network yet; send it some XLM first"
            )),
            e => e.into(),
        })?;
        let mut tx = self.transaction(function, args, entry.seq_num.0 + 1)?;
        let sim = self.simulate(&tx).await?;
        apply_simulation(&mut tx, &sim, self.inclusion_fee)?;

        let expires = std::time::SystemTime::now() + VALIDITY;
        let unix = expires
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Input("the system clock is wrong".into()))?;
        tx.cond = Preconditions::Time(TimeBounds {
            min_time: TimePoint(0),
            max_time: TimePoint(unix.as_secs()),
        });
        let envelope = self.sign(tx)?;
        let hash = Hash(envelope.hash(self.network_id)?);
        let id = hash.to_string();

        use stellar_rpc_client::Error as RpcError;
        match self.rpc.send_transaction(&envelope).await {
            Ok(_) => {}
            // Refused before entering the queue, for example because another
            // process used the same sequence number.
            Err(RpcError::TransactionSubmissionFailed(e)) if !e.starts_with("No status") => {
                return Ok(Outcome::Retry(Error::Rejected(e)));
            }
            // It may or may not have arrived. Keep looking for it.
            Err(e) => tracing::debug!("unclear submission of {id}: {e}"),
        }

        // Ledger time can trail the clock a little.
        let deadline = tokio::time::Instant::now() + VALIDITY + Duration::from_secs(20);
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(response) = self.rpc.get_transaction(&hash).await else {
                continue;
            };
            match response.status.as_str() {
                "SUCCESS" => {
                    let fee = response.result.as_ref().map_or(0, |r| r.fee_charged);
                    tracing::debug!(function, fee, "confirmed {id}");
                    return Ok(Outcome::Done(response.return_value()?));
                }
                "FAILED" => {
                    let detail = format!("{:?}", response.events.diagnostic_events);
                    if let Some(code) = ContractError::find(&detail) {
                        return Err(Error::Contract(code));
                    }
                    let why = match response.result.map(|r| r.result) {
                        Some(TransactionResultResult::TxFailed(ops)) => format!("{ops:?}"),
                        other => format!("{other:?}"),
                    };
                    return Ok(Outcome::Retry(Error::Rejected(why)));
                }
                _ => {}
            }
        }
        Err(Error::Expired(id))
    }

    fn transaction(&self, function: &str, args: Vec<ScVal>, seq: i64) -> Result<Transaction> {
        let call = InvokeContractArgs {
            contract_address: ScAddress::Contract(self.contract.clone()),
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
            source_account: MuxedAccount::Ed25519(self.account.public()),
            fee: self.inclusion_fee,
            seq_num: SequenceNumber(seq),
            cond: Preconditions::None,
            memo: Memo::None,
            operations: vec![operation].try_into()?,
            ext: TransactionExt::V0,
        })
    }

    async fn simulate(&self, tx: &Transaction) -> Result<SimulateTransactionResponse> {
        let envelope = TransactionEnvelope::Tx(TransactionV1Envelope {
            tx: tx.clone(),
            signatures: VecM::default(),
        });
        let sim = self
            .rpc
            .simulate_transaction_envelope(&envelope, None)
            .await?;
        match &sim.error {
            None => Ok(sim),
            Some(e) => Err(match ContractError::find(e) {
                Some(code) => Error::Contract(code),
                None if e.contains("balance") => {
                    Error::Rejected("the account does not hold enough of the token".into())
                }
                None => Error::Rejected(e.lines().next().unwrap_or_default().into()),
            }),
        }
    }

    fn sign(&self, tx: Transaction) -> Result<TransactionEnvelope> {
        let hash = tx.hash(self.network_id)?;
        let public = self.account.public().0;
        let signature = DecoratedSignature {
            hint: SignatureHint(public[28..].try_into().expect("four bytes")),
            signature: Signature(self.account.0.sign(&hash).to_bytes().try_into()?),
        };
        Ok(TransactionEnvelope::Tx(TransactionV1Envelope {
            tx,
            signatures: vec![signature].try_into()?,
        }))
    }
}

/// Transactions that write the same entry in the same ledger fail, all but one.
/// The wait is random so that they do not all come back together.
fn backoff(attempt: u32) -> Duration {
    let random = getrandom::u32().unwrap_or(0) % 1000;
    Duration::from_millis(u64::from(attempt.min(4) * 2 * random))
}

fn result_of(sim: &SimulateTransactionResponse) -> Result<ScVal> {
    let result = sim.results()?.into_iter().next();
    result
        .map(|r| r.xdr)
        .ok_or_else(|| Error::Decode("empty simulation result".into()))
}

/// Fills in the resources, fee and authorisations that simulation worked out.
fn apply_simulation(
    tx: &mut Transaction,
    sim: &SimulateTransactionResponse,
    inclusion_fee: u32,
) -> Result<()> {
    let mut data = sim.transaction_data()?;
    // State can move between simulation and inclusion. Unused budget in these
    // two is cheap next to a failed transaction.
    data.resources.instructions += data.resources.instructions / 20 + 200_000;
    let resource_fee = sim.min_resource_fee + sim.min_resource_fee / 10;
    data.resource_fee = resource_fee as i64;
    tx.fee = u32::try_from(resource_fee + u64::from(inclusion_fee))
        .map_err(|_| Error::Rejected("the fee is out of range".into()))?;
    tx.ext = TransactionExt::V1(data);

    let auth = sim
        .results()?
        .into_iter()
        .next()
        .map(|r| r.auth)
        .unwrap_or_default();
    let mut operations = tx.operations.to_vec();
    if let Some(OperationBody::InvokeHostFunction(op)) = operations.first_mut().map(|o| &mut o.body)
    {
        op.auth = auth.try_into()?;
    }
    tx.operations = operations.try_into()?;
    Ok(())
}

/// An account or contract address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(ScAddress);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_round_trip() {
        let a = Account::from_seed([7; 32]);
        let b = Account::from_secret(&a.secret()).unwrap();
        assert_eq!(a.address(), b.address());
        let text = a.address().to_string();
        assert!(text.starts_with('G'));
        assert_eq!(text.parse::<Address>().unwrap(), a.address());
        assert!(Account::from_secret(&text).is_err());
        assert!("nope".parse::<Address>().is_err());
    }

    #[test]
    fn contract_errors_are_recognised() {
        let text = "HostError: Error(Contract, #14)\n\nEvent log";
        assert_eq!(ContractError::find(text), Some(ContractError::InvalidProof));
        assert_eq!(ContractError::find("Error(Contract, #999)"), None);
        assert_eq!(ContractError::find("Error(WasmVm, InvalidAction)"), None);
    }
}
