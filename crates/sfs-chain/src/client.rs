//! The network connection: simulates, signs and submits transactions.

use crate::{
    Address, Beacon, Config, ContractError, Deal, Error, Head, Offer, Provider, ProviderInfo,
    Result, Status, contract_id, ledger,
    val::{self, FromVal},
};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest, Sha256};
use std::time::Duration;
use stellar_rpc_client::{Client as Rpc, SimulateTransactionResponse};
use stellar_xdr::{
    AccountId, ConfigSettingEntry, ConfigSettingId, DecoratedSignature, Hash, LedgerEntryData,
    LedgerKey, LedgerKeyConfigSetting, OperationBody, Preconditions, PublicKey, ScAddress, ScVal,
    Signature, SignatureHint, TimeBounds, TimePoint, Transaction, TransactionEnvelope,
    TransactionResultResult, TransactionV1Envelope, Uint256, VecM,
};

/// How long a submitted transaction may still be included. After this it has
/// either happened or never will, so the outcome is always known.
const VALIDITY: Duration = Duration::from_secs(60);
const ATTEMPTS: u32 = 8;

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
    contract: [u8; 32],
    account: Account,
    /// Upper bound for the inclusion fee, in stroops.
    inclusion_fee: u32,
    /// One transaction at a time, so sequence numbers stay in order.
    lock: tokio::sync::Mutex<()>,
}

/// A part of a file on the ledger.
#[derive(Debug)]
pub struct Part {
    pub data: Vec<u8>,
    /// Ledgers for which the rent is paid.
    pub left: u32,
    /// Deleted when the rent ends, instead of put to sleep.
    pub temporary: bool,
}

enum Outcome {
    Done(ScVal),
    /// Certain to have had no effect, and worth simulating again.
    Retry(Error),
}

impl Client {
    pub fn new(rpc: &str, passphrase: &str, contract: &str, account: Account) -> Result<Self> {
        let contract = contract_id(contract)?;
        Ok(Self {
            rpc: Rpc::new(rpc)?,
            network_id: Sha256::digest(passphrase).into(),
            contract,
            account,
            inclusion_fee: 10_000,
            lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn address(&self) -> Address {
        self.account.address()
    }

    /// Id of the contract that has the deals.
    pub fn contract(&self) -> [u8; 32] {
        self.contract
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

    /// Proves any number of deals. If one proof is refused, none count.
    pub async fn prove(&self, proofs: Vec<(u64, Vec<u8>)>) -> Result<()> {
        let proofs = proofs
            .into_iter()
            .map(|(id, data)| val::map(vec![("id", id.into()), ("data", val::bytes(data)?)]))
            .collect::<Result<_>>()?;
        self.invoke("prove", vec![val::vec(proofs)?]).await
    }

    pub async fn settle(&self, id: u64) -> Result<Status> {
        self.invoke("settle", vec![id.into()]).await
    }

    pub async fn set_head(&self, version: u32, data: Vec<u8>) -> Result<u32> {
        let args = vec![(&self.address()).into(), version.into(), val::bytes(data)?];
        self.invoke("set_head", args).await
    }

    // --- files on the ledger ----------------------------------------------
    //
    // These live in a contract of their own, which anyone may use.

    /// Stores a part for at least `ledgers` more ledgers and returns its id.
    pub async fn shelf_put(
        &self,
        shelf: [u8; 32],
        part: Vec<u8>,
        ledgers: u32,
        temporary: bool,
    ) -> Result<[u8; 32]> {
        let args = vec![val::bytes(part)?, ledgers.into()];
        self.invoke_on(shelf, put_function(temporary), args).await
    }

    /// Network fee of storing `part`, in stroops, most of which is rent.
    pub async fn shelf_quote(
        &self,
        shelf: [u8; 32],
        part: Vec<u8>,
        ledgers: u32,
        temporary: bool,
    ) -> Result<i128> {
        let args = vec![val::bytes(part)?, ledgers.into()];
        self.quote(shelf, put_function(temporary), args).await
    }

    /// Pays rent for parts, waking up those that were archived.
    pub async fn shelf_keep(&self, shelf: [u8; 32], ids: &[[u8; 32]], ledgers: u32) -> Result<()> {
        let ids = ids
            .iter()
            .map(|id| val::bytes(id.to_vec()))
            .collect::<Result<_>>()?;
        self.invoke_on(shelf, "keep", vec![val::vec(ids)?, ledgers.into()])
            .await
    }

    /// Reads a part from the ledger. Costs nothing and runs no contract.
    /// `None` if it is not there, or archived so long ago that the server no
    /// longer shows it.
    pub async fn shelf_read(&self, shelf: [u8; 32], id: &[u8; 32]) -> Result<Option<Part>> {
        let temporary = ledger::part_key(&shelf, id, true)?;
        let keys = [ledger::part_key(&shelf, id, false)?, temporary.clone()];
        let found = self.rpc.get_full_ledger_entries(&keys).await?;
        let now = u32::try_from(found.latest_ledger).unwrap_or(0);
        // It can be there both ways. The one that stays longer counts.
        let entry = found
            .entries
            .into_iter()
            .max_by_key(|e| e.live_until_ledger_seq);
        let Some(entry) = entry else {
            return Ok(None);
        };
        Ok(Some(Part {
            data: ledger::read_part(entry.val, id)?,
            left: entry.live_until_ledger_seq.unwrap_or(0).saturating_sub(now),
            temporary: entry.key == temporary,
        }))
    }

    /// Longest time an entry can be paid for in advance, in ledgers.
    pub async fn max_ledgers(&self) -> Result<u32> {
        let key = LedgerKey::ConfigSetting(LedgerKeyConfigSetting {
            config_setting_id: ConfigSettingId::StateArchival,
        });
        let found = self.rpc.get_full_ledger_entries(&[key]).await?;
        match found.entries.into_iter().next().map(|e| e.val) {
            Some(LedgerEntryData::ConfigSetting(ConfigSettingEntry::StateArchival(s))) => {
                Ok(s.max_entry_ttl.saturating_sub(1))
            }
            _ => Err(Error::Decode("no rent settings from the server".into())),
        }
    }

    /// Fee of offering `offers`, without making the offers.
    pub async fn quote_deals(&self, offers: &[Offer]) -> Result<i128> {
        let offers = offers.iter().map(Offer::to_val).collect::<Result<_>>()?;
        let args = vec![(&self.address()).into(), val::vec(offers)?];
        self.quote(self.contract, "create_deals", args).await
    }

    // --- plumbing ---------------------------------------------------------

    async fn view<T: FromVal>(&self, function: &str, args: Vec<ScVal>) -> Result<T> {
        let tx = self.transaction(self.contract, function, args, 0)?;
        let sim = self.simulate(&tx).await?;
        T::from_val(&result_of(&sim)?)
    }

    /// The network fee of a call, without making it.
    async fn quote(&self, contract: [u8; 32], function: &str, args: Vec<ScVal>) -> Result<i128> {
        let tx = self.transaction(contract, function, args, 0)?;
        let sim = self.simulate(&tx).await?;
        Ok(resource_fee(&sim).into())
    }

    async fn invoke<T: FromVal>(&self, function: &str, args: Vec<ScVal>) -> Result<T> {
        self.invoke_on(self.contract, function, args).await
    }

    async fn invoke_on<T: FromVal>(
        &self,
        contract: [u8; 32],
        function: &str,
        args: Vec<ScVal>,
    ) -> Result<T> {
        let _guard = self.lock.lock().await;
        let mut attempt = 1;
        loop {
            match self.try_invoke(contract, function, args.clone()).await? {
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

    async fn try_invoke(
        &self,
        contract: [u8; 32],
        function: &str,
        args: Vec<ScVal>,
    ) -> Result<Outcome> {
        let address = self.address().to_string();
        let entry = self.rpc.get_account(&address).await.map_err(|e| match e {
            stellar_rpc_client::Error::NotFound(..) => Error::Input(format!(
                "account {address} does not exist on this network yet; send it some XLM first"
            )),
            e => e.into(),
        })?;
        let mut tx = self.transaction(contract, function, args, entry.seq_num.0 + 1)?;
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

    fn transaction(
        &self,
        contract: [u8; 32],
        function: &str,
        args: Vec<ScVal>,
        seq: i64,
    ) -> Result<Transaction> {
        let source = self.account.public();
        ledger::call(source, contract, function, args, seq, self.inclusion_fee)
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

fn put_function(temporary: bool) -> &'static str {
    if temporary { "put_temp" } else { "put" }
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

fn resource_fee(sim: &SimulateTransactionResponse) -> u64 {
    ledger::with_margin(sim.min_resource_fee)
}

/// Fills in the resources, fee and authorisations that simulation worked out.
fn apply_simulation(
    tx: &mut Transaction,
    sim: &SimulateTransactionResponse,
    inclusion_fee: u32,
) -> Result<()> {
    ledger::fill(
        tx,
        sim.transaction_data()?,
        sim.min_resource_fee,
        inclusion_fee,
    )?;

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
}
