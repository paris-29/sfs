//! Local configuration, secret key and working copy of the index.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sfs_chain::{Account, Client};
use sfs_core::index::Index;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
pub struct Config {
    pub rpc: String,
    pub passphrase: String,
    pub contract: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    index: Option<serde_json::Value>,
    head_version: u32,
    dirty: bool,
    #[serde(default)]
    deals: BTreeSet<u64>,
}

pub struct State {
    dir: PathBuf,
    pub account: Account,
    pub chain: Client,
    pub index: Index,
    /// Version of the on-chain pointer that `index` is based on.
    pub head_version: u32,
    /// Whether `index` has changes that are not published.
    pub dirty: bool,
    /// Every deal this machine made and has not seen closed, whether or not the
    /// index still uses it. There may be money left in them.
    pub deals: BTreeSet<u64>,
    /// The index holds the only copy of the object keys. Two commands writing
    /// it at once would lose data, so only one may run at a time.
    _lock: File,
}

pub fn home(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = given {
        return Ok(dir);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("HOME is not set, use --home")?;
    Ok(base.join("sfs"))
}

/// Replaces a file in one step, readable only by its owner.
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent directory")?;
    // Temporary files are created with mode 0600.
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub fn init(dir: &Path, config: &Config, secret: Option<&str>) -> Result<Account> {
    if dir.join("secret").exists() {
        bail!("{} is already set up", dir.display());
    }
    let account = match secret {
        Some(s) => Account::from_secret(s)?,
        None => {
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
            Account::from_seed(seed)
        }
    };
    // Catches a mistyped contract id before anything is written.
    Client::new(
        &config.rpc,
        &config.passphrase,
        &config.contract,
        account.clone(),
    )?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    write_private(
        &dir.join("config.toml"),
        toml::to_string(config)?.as_bytes(),
    )?;
    write_private(&dir.join("secret"), account.secret().as_bytes())?;
    Ok(account)
}

impl State {
    pub fn open(dir: PathBuf) -> Result<Self> {
        let read = |name: &str| {
            fs::read_to_string(dir.join(name))
                .with_context(|| format!("{} is not set up, run `sfs init`", dir.display()))
        };
        let config: Config = toml::from_str(&read("config.toml")?)?;
        let secret = dir.join("secret");
        let account = Account::from_secret(&read("secret")?)?;
        if fs::metadata(&secret)?.permissions().mode() & 0o077 != 0 {
            bail!(
                "{} can be read by other users, fix that first",
                secret.display()
            );
        }
        let lock = File::create(dir.join("lock"))?;
        lock.try_lock()
            .map_err(|_| anyhow::anyhow!("another sfs command is running"))?;
        let saved: Saved = match fs::read(dir.join("state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("state.json is damaged")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(e.into()),
        };
        let index = match saved.index {
            Some(v) => Index::from_bytes(&serde_json::to_vec(&v)?)?,
            None => Index::default(),
        };
        let chain = Client::new(
            &config.rpc,
            &config.passphrase,
            &config.contract,
            account.clone(),
        )?;
        Ok(Self {
            dir,
            account,
            chain,
            index,
            head_version: saved.head_version,
            dirty: saved.dirty,
            deals: saved.deals,
            _lock: lock,
        })
    }

    pub fn save(&self) -> Result<()> {
        let saved = Saved {
            index: Some(serde_json::from_slice(&self.index.to_bytes())?),
            head_version: self.head_version,
            dirty: self.dirty,
            deals: self.deals.clone(),
        };
        write_private(&self.dir.join("state.json"), &serde_json::to_vec(&saved)?)
    }

    /// Space for shards. Not under /tmp, which is often in memory.
    pub fn workdir(&self) -> Result<tempfile::TempDir> {
        Ok(tempfile::TempDir::with_prefix_in("work-", &self.dir)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_survives_and_is_private() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("home");
        let config = Config {
            rpc: "http://localhost:1".into(),
            passphrase: "x".into(),
            contract: "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM".into(),
        };
        let account = init(&dir, &config, None).unwrap();
        assert!(init(&dir, &config, None).is_err(), "never replaces a key");
        let mut s = State::open(dir.clone()).unwrap();
        assert!(State::open(dir.clone()).is_err(), "locked");
        s.head_version = 3;
        s.deals = [u64::MAX].into();
        s.save().unwrap();
        drop(s);
        let s = State::open(dir.clone()).unwrap();
        assert_eq!((s.head_version, s.deals.clone()), (3, [u64::MAX].into()));
        assert_eq!(s.account.address(), account.address());
        for name in ["secret", "state.json"] {
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(s);
        fs::set_permissions(dir.join("secret"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(State::open(dir).is_err());
    }
}
