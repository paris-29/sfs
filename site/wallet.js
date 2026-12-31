// The visitor's wallet, and what it has stored.
//
// The wallet signs one fixed message to log in. Everything secret is derived from
// that signature, in crates/sfs-core/src/keys.rs: the key of each file, and the key
// of the list of files. The signature never leaves this page, and neither does any
// key. What is stored is encrypted before it goes anywhere.

/** Freighter, a browser extension. Speaks its messages directly: its own library is a
 * wrapper around exactly this. */
const Freighter = {
  ask(type, fields = {}, patience = 0) {
    const messageId = crypto.getRandomValues(new Uint32Array(1))[0] + Math.random();
    return new Promise((resolve, reject) => {
      const done = (act, value) => {
        removeEventListener("message", hear);
        clearTimeout(timer);
        act(value);
      };
      const hear = ({ source, data }) => {
        if (source !== window || data?.source !== "FREIGHTER_EXTERNAL_MSG_RESPONSE") return;
        // The extension really spells it like this.
        if (data.messagedId !== messageId) return;
        const problem = data.apiError ?? data.error;
        if (problem) done(reject, new Error(problem.message ?? String(problem)));
        else done(resolve, data);
      };
      const timer = patience && setTimeout(() => done(resolve, null), patience);
      addEventListener("message", hear);
      // Opened from disk, a page has no origin that could be named.
      const target = location.origin === "null" || location.protocol === "file:" ? "*" : location.origin;
      postMessage({ source: "FREIGHTER_EXTERNAL_MSG_REQUEST", messageId, type, ...fields }, target);
    });
  },

  async present() {
    if (window.freighter) return true;
    return Boolean((await this.ask("REQUEST_CONNECTION_STATUS", {}, 2000))?.isConnected);
  },

  async address() {
    const { publicKey } = await this.ask("REQUEST_ACCESS");
    if (!publicKey) throw new Error("the wallet did not share an address");
    return publicKey;
  },

  async network() {
    return (await this.ask("REQUEST_NETWORK_DETAILS")).networkDetails.networkPassphrase;
  },

  /** 64 bytes, as hex. */
  async signMessage(text, address, networkPassphrase) {
    const answer = await this.ask("SUBMIT_BLOB", {
      blob: text,
      accountToSign: address,
      apiVersion: "6.0.2",
      networkPassphrase,
    });
    if (answer.signerAddress && answer.signerAddress !== address) {
      throw new Error("the wallet used another account. Connect again");
    }
    // Text since version 4 of its interface, bytes before.
    const signed = answer.signedBlob;
    const bytes =
      typeof signed === "string"
        ? Uint8Array.from(atob(signed), (c) => c.charCodeAt(0))
        : new Uint8Array(signed?.data ?? signed ?? []);
    if (bytes.length !== 64) throw new Error("the wallet did not sign");
    return hexOf(bytes);
  },

  async signTransaction(transactionXdr, address, networkPassphrase) {
    const answer = await this.ask("SUBMIT_TRANSACTION", {
      transactionXdr,
      accountToSign: address,
      networkPassphrase,
    });
    if (!answer.signedTransaction) throw new Error("the wallet did not sign");
    return answer.signedTransaction;
  },
};

// Changing a single character locks everybody out of their files.
const LOGIN =
  "Unlock my SFS files.\n\nSigning this costs nothing. It opens every file you stored with this wallet, so only sign it on a site you trust.";

const DAYS = 90;
const SALT = 8;
const ENTRY = SALT + 32;
/** The contract keeps 1,024 bytes per account, 41 of which are encryption and version. */
const SAVED = 24;

const random = (n) => crypto.getRandomValues(new Uint8Array(n));
const unhex = (text) => Uint8Array.from(text.match(/../g) ?? [], (b) => parseInt(b, 16));
const pause = (ms) => new Promise((go) => setTimeout(go, ms));

/** What one wallet has stored on one network. */
class Locker {
  constructor(core, network, address, secret) {
    Object.assign(this, { core, network, address, secret });
    this.reader = new Reader(core, network.rpc);
    this.entries = []; // { salt, id }, oldest first
    this.version = 0;
    /** Whether the list on chain is missing something. */
    this.unsaved = false;
    /** The account's list on chain was not made here, so it is left alone. */
    this.foreign = false;
  }

  static async open(core, network) {
    if (!(await Freighter.present())) {
      throw Object.assign(new Error("no wallet found"), { missing: true });
    }
    const address = await Freighter.address();
    const passphrase = await Freighter.network();
    if (passphrase !== network.passphrase) {
      throw new Error(`your wallet is on another network. Switch it to ${network.name} and try again`);
    }
    const secret = await Freighter.signMessage(LOGIN, address, passphrase);
    const locker = new Locker(core, network, address, secret);
    await locker.load();
    return locker;
  }

  get cache() {
    return `sfs:${this.network.shelf}:${this.address}`;
  }

  // --- the list ------------------------------------------------------------

  read(sealed) {
    const { data } = this.core.ask({ op: "open_list", secret: this.secret }, sealed);
    if (data[0] !== 1 || (data.length - 1) % ENTRY) throw new Error("made by a newer version");
    const entries = [];
    for (let at = 1; at < data.length; at += ENTRY) {
      entries.push({
        salt: hexOf(data.subarray(at, at + SALT)),
        id: hexOf(data.subarray(at + SALT, at + ENTRY)),
      });
    }
    return entries;
  }

  seal(entries) {
    const plain = join([new Uint8Array([1]), ...entries.map((e) => unhex(e.salt + e.id))]);
    const nonce = hexOf(random(24));
    return this.core.ask({ op: "seal_list", secret: this.secret, nonce }, plain).data;
  }

  add(entries) {
    const known = new Set(this.entries.map((e) => e.id));
    this.entries.push(...entries.filter((e) => !known.has(e.id)));
  }

  async load() {
    const { tx } = this.core.ask({
      op: "head_call",
      contract: this.network.deals,
      who: this.address,
    });
    const head = this.core.ask({ op: "read_head", xdr: await this.reader.call(tx) });
    this.version = head.version;
    this.foreign = false;
    let saved = [];
    if (head.version > 0) {
      try {
        saved = this.read(head.data);
      } catch {
        this.foreign = true;
      }
    }
    let here = [];
    try {
      const kept = localStorage.getItem(this.cache);
      if (kept) here = this.read(unhex(kept));
    } catch {
      // Without storage, or with a damaged copy, there is still the one on chain.
    }
    const mine = this.entries;
    this.entries = [];
    for (const list of [saved, here, mine]) this.add(list);
    const there = new Set(saved.map((e) => e.id));
    this.unsaved = this.entries.slice(-SAVED).some((e) => !there.has(e.id));
    this.remember();
  }

  remember() {
    try {
      localStorage.setItem(this.cache, hexOf(this.seal(this.entries)));
    } catch {
      // Private windows may refuse. The list on chain is the one that counts.
    }
  }

  /** Saves the list with the wallet, so that it is there on every computer. */
  async save(progress) {
    // Another browser may have saved something since.
    await this.load();
    if (this.foreign || !this.unsaved) return;
    const list = this.seal(this.entries.slice(-SAVED));
    const call = { op: "list_tx", contract: this.network.deals, version: this.version };
    await this.send(call, list, true, progress);
    this.version += 1;
    this.unsaved = false;
  }

  // --- files ---------------------------------------------------------------

  item({ salt, id }) {
    const { key } = this.core.ask({ op: "file_key", secret: this.secret, salt });
    return { on: "ledger", contract: this.network.shelf, id, key };
  }

  link(entry) {
    const { passphrase } = this.network;
    const { contract, id, key } = this.item(entry);
    return this.core.ask({ op: "make_link", passphrase, contract, id, key }).link;
  }

  /** What the files are called and how long they stay, newest first. */
  async files() {
    const parts = await this.reader.find(
      this.network.shelf,
      this.entries.map((e) => e.id),
    );
    return this.entries
      .map((entry, i) => {
        if (!parts[i]) return { entry, asleep: true };
        const { data, left } = parts[i];
        const inside = this.core.ask({ op: "root" }, data).data;
        const { files } = this.core.ask({ op: "open", key: this.item(entry).key }, inside);
        return { entry, names: files.map((f) => f.path), days: daysOf(left) };
      })
      .reverse();
  }

  /** Encrypts files and puts them on chain. `files` are { path, bytes }. */
  async store(files, progress) {
    const salt = hexOf(random(SALT));
    const names = files.map(({ path, bytes }) => ({ path, len: bytes.length }));
    const seal = { op: "seal", secret: this.secret, salt, files: names };
    const { id, data: part } = this.core.ask(seal, join(files.map((f) => f.bytes)));
    const ledgers = (DAYS * 86400) / 5;
    await this.send({ op: "put_tx", contract: this.network.shelf, ledgers }, part, false, progress);
    const entry = { salt, id };
    this.entries.push(entry);
    this.unsaved = true;
    this.remember();
    return entry;
  }

  // --- transactions --------------------------------------------------------

  async sequence() {
    const { key } = this.core.ask({ op: "account_key", who: this.address });
    const { entries } = await this.reader.rpc("getLedgerEntries", { keys: [key] });
    if (!entries?.length) {
      throw Object.assign(new Error(`this wallet has no XLM on ${this.network.name} yet`), {
        poor: true,
      });
    }
    return this.core.ask({ op: "read_account", xdr: entries[0].xdr }).seq;
  }

  /** Has the wallet sign a call, sends it, and waits until it is certain. */
  async send(call, data, signedBySource, progress) {
    progress("price");
    const { rpc } = this.reader;
    const ask = (method, params) => rpc.call(this.reader, method, params);
    const seq = await this.sequence();
    const { tx } = this.core.ask({ ...call, who: this.address, seq }, data);
    const found = await ask("simulateTransaction", { transaction: tx });
    if (found.error) throw new Error(`the contract refused: ${found.error.split("\n")[0]}`);
    // Time to read what the wallet shows. After this it can no longer happen.
    const expires = Math.floor(Date.now() / 1000) + 300;
    const ready = this.core.ask({
      op: "prepare",
      tx,
      resources: found.transactionData,
      min_fee: String(found.minResourceFee),
      expires,
      signed_by_source: signedBySource,
    });
    progress("sign", ready.fee / 1e7);
    const { passphrase } = this.network;
    const signed = await Freighter.signTransaction(ready.tx, this.address, passphrase);
    progress("send");
    let sent;
    for (let i = 0; i < 5; i++) {
      sent = await ask("sendTransaction", { transaction: signed });
      if (sent.status !== "TRY_AGAIN_LATER") break;
      await pause(3000);
    }
    if (sent.status === "ERROR" || sent.status === "TRY_AGAIN_LATER") {
      throw Object.assign(
        new Error("the network did not take it. Check that the wallet has enough XLM and try again"),
        { poor: true },
      );
    }
    while (Date.now() / 1000 < expires + 20) {
      await pause(1500);
      const result = await ask("getTransaction", { hash: sent.hash }).catch(() => null);
      if (result?.status === "SUCCESS") return;
      if (result?.status === "FAILED") throw new Error("the transaction failed. Only the network fee is gone");
    }
    throw new Error("the network did not include it in time. Try again");
  }

  /** Test networks hand out XLM for free. */
  async fund() {
    const response = await fetch(`${this.network.friendbot}?addr=${this.address}`);
    if (!response.ok) throw new Error("no free XLM right now. Try again in a minute");
  }
}
