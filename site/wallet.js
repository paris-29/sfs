// The visitor's wallet, and what it has stored.
//
// The wallet signs one fixed message to log in. Everything secret is derived from
// that signature, in crates/sfs-core/src/keys.rs: the key of each file, and the key
// of the list of files. The signature never leaves this page, and neither does any
// key. What is stored is encrypted before it goes anywhere.

/** Freighter, a browser extension. Speaks its messages directly: its own library is a
 * wrapper around exactly this. */
let stop = null;

const Freighter = {
  /** A wallet window that was closed never answers. */
  cancel: () => stop?.(),

  ask(type, fields = {}, patience = 0) {
    const messageId = crypto.getRandomValues(new Uint32Array(1))[0] + Math.random();
    return new Promise((resolve, reject) => {
      const done = (act, value) => {
        stop = null;
        removeEventListener("message", hear);
        clearTimeout(timer);
        act(value);
      };
      const hear = ({ source, data }) => {
        if (source !== window || data?.source !== "FREIGHTER_EXTERNAL_MSG_RESPONSE") return;
        // The extension really spells it like this.
        if (data.messagedId !== messageId) return;
        const problem = data.apiError ?? data.error;
        const text = problem?.message ?? String(problem);
        if (problem && /reject|declin|denied/i.test(text)) {
          done(reject, new Error("you said no in the wallet, so nothing happened"));
        } else if (problem) done(reject, new Error(`the wallet says: ${text}`));
        else done(resolve, data);
      };
      const timer = patience && setTimeout(() => done(resolve, null), patience);
      addEventListener("message", hear);
      stop = () => done(reject, new Error("cancelled, nothing was sent"));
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

const SALT = 8;
const ENTRY = SALT + 32;
/** The contract keeps 1,024 bytes per account, 41 of which are encryption and version. */
const SAVED = 24;

const random = (n) => crypto.getRandomValues(new Uint8Array(n));
const unhex = (text) => Uint8Array.from(text.match(/../g) ?? [], (b) => parseInt(b, 16));
/** Stands in for a wallet while there is none, to ask for prices. */
const NOBODY = `G${"A".repeat(52)}WHF`;
const ledgersOf = (days) => Math.round((days * 86400) / 5);
/** What the contract is asked for. The network has no longer time to sell. */
const LONGEST = 180;

/** What one wallet has stored on one network. */
class Locker {
  constructor(core, network, address, secret) {
    Object.assign(this, { core, network, address, secret });
    this.reader = new Reader(core, network.rpc);
    this.entries = []; // { salt, id, temporary }, oldest first
    this.version = 0;
    /** Ids of temporary files whose time ran out. The next upload takes them off the list. */
    this.gone = new Set();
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
    return `sfs:${this.network.deals}:${this.address}`;
  }

  /** Contracts that files may be in, the current one first. */
  get shelves() {
    return [this.network.shelf, ...(this.network.older ?? []).map((o) => o.shelf)];
  }

  // --- the list ------------------------------------------------------------

  read(sealed) {
    const { data } = this.core.ask({ op: "open_list", secret: this.secret }, sealed);
    // Version 1 had no temporary files. Version 2 begins with a bit for each file.
    const count = data[0] === 1 ? (data.length - 1) / ENTRY : Math.floor(((data.length - 1) * 8) / (ENTRY * 8 + 1));
    const bits = data[0] === 1 ? 0 : Math.ceil(count / 8);
    if (data[0] > 2 || 1 + bits + count * ENTRY !== data.length) {
      throw new Error("made by a newer version");
    }
    return Array.from({ length: count }, (_, i) => {
      const at = 1 + bits + i * ENTRY;
      return {
        salt: hexOf(data.subarray(at, at + SALT)),
        id: hexOf(data.subarray(at + SALT, at + ENTRY)),
        temporary: bits > 0 && Boolean(data[1 + (i >> 3)] & (1 << (i & 7))),
      };
    });
  }

  seal(entries) {
    const bits = new Uint8Array(Math.ceil(entries.length / 8));
    entries.forEach((e, i) => e.temporary && (bits[i >> 3] |= 1 << (i & 7)));
    const plain = join([new Uint8Array([2]), bits, ...entries.map((e) => unhex(e.salt + e.id))]);
    const nonce = hexOf(random(24));
    return this.core.ask({ op: "seal_list", secret: this.secret, nonce }, plain).data;
  }

  add(entries) {
    const known = new Set(this.entries.map((e) => e.id));
    this.entries.push(...entries.filter((e) => !known.has(e.id)));
  }

  async head(contract) {
    const { tx } = this.core.ask({ op: "head_call", contract, who: this.address });
    return this.core.ask({ op: "read_head", xdr: await this.reader.call(tx) });
  }

  async load() {
    const head = await this.head(this.network.deals);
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
    // Lists from before the contracts were replaced. They only matter until the first
    // upload to the new ones.
    const before = [];
    for (const { deals, shelf } of this.entries.length ? [] : (this.network.older ?? [])) {
      try {
        const old = await this.head(deals);
        if (old.version > 0) before.push(this.read(old.data));
      } catch {
        // Not made here.
      }
      before.push(this.kept(`sfs:${shelf}:${this.address}`));
    }
    const mine = this.entries;
    this.entries = [];
    for (const list of [...before, saved, this.kept(this.cache), mine]) this.add(list);
    const there = new Set(saved.map((e) => e.id));
    this.unsaved = this.entries.slice(-SAVED).some((e) => !there.has(e.id));
    this.remember();
  }

  kept(name) {
    try {
      const text = localStorage.getItem(name);
      return text ? this.read(unhex(text)) : [];
    } catch {
      // Without storage, or with a damaged copy, there is still the one on chain.
      return [];
    }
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
    await this.send(call, list, progress);
    this.version += 1;
    this.unsaved = false;
  }

  // --- files ---------------------------------------------------------------

  item({ salt, id, shelf = this.network.shelf }) {
    const { key } = this.core.ask({ op: "file_key", secret: this.secret, salt });
    return { on: "ledger", contract: shelf, id, key };
  }

  link(entry) {
    const { passphrase } = this.network;
    const { contract, id, key } = this.item(entry);
    return this.core.ask({ op: "make_link", passphrase, contract, id, key }).link;
  }

  /** What the files are called and how long they stay, newest first. */
  async files() {
    const found = new Map();
    for (const shelf of this.shelves) {
      const missing = this.entries.filter((e) => !found.has(e.id));
      const parts = missing.length ? await this.reader.find(shelf, missing.map((e) => e.id)) : [];
      parts.forEach((part, i) => {
        if (!part) return;
        missing[i].shelf = shelf;
        found.set(missing[i].id, part);
      });
    }
    this.gone = new Set(this.entries.filter((e) => e.temporary && !found.has(e.id)).map((e) => e.id));
    return this.entries
      .map((entry) => {
        const part = found.get(entry.id);
        if (!part) return { entry, over: true };
        const inside = this.core.ask({ op: "root" }, part.data).data;
        const { files } = this.core.ask({ op: "open", key: this.item(entry).key }, inside);
        const { left, temporary } = part;
        return { entry, names: files.map((f) => f.path), days: daysOf(left), temporary };
      })
      .reverse();
  }

  /** Encrypts files and puts them on chain. `files` are { path, bytes }. */
  async store(files, { days, temporary }, progress) {
    const salt = hexOf(random(SALT));
    const names = files.map(({ path, bytes }) => ({ path, len: bytes.length }));
    const seal = { op: "seal", secret: this.secret, salt, files: names };
    const { id, data: part } = this.core.ask(seal, join(files.map((f) => f.bytes)));
    const call = { op: "put_tx", contract: this.network.shelf, ledgers: ledgersOf(days), temporary };
    // Another browser may have saved something since.
    await this.load();
    const entry = { salt, id, temporary };
    const before = this.entries.filter((e) => !this.gone.has(e.id));
    this.entries = [...before, entry];
    // Remembered before it is sent. Its key is nowhere else, should this page be closed
    // while the network is busy.
    this.remember();
    let hash;
    try {
      if (this.foreign) {
        hash = await this.send(call, part, progress);
      } else {
        const list = this.seal(this.entries.slice(-SAVED));
        const listed = { contract: this.network.deals, version: this.version, len: list.length };
        hash = await this.send({ ...call, list: listed }, join([part, list]), progress);
        this.version += 1;
      }
    } catch (e) {
      if (!e.unsure) {
        this.entries = before;
        this.remember();
      }
      throw e;
    }
    this.unsaved = this.foreign;
    return { entry, hash };
  }

  /** Pays for more time, and wakes up a file that is asleep. */
  async keep({ id, shelf = this.network.shelf }, days, progress) {
    const call = { op: "keep_tx", contract: shelf, ledgers: ledgersOf(days), ids: [id] };
    return this.send(call, undefined, progress);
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

  /** Has the wallet sign a call, sends it, and waits until it is certain. Returns the
   * hash of the transaction. */
  async send(call, data, progress) {
    progress("price");
    const seq = await this.sequence();
    // Time to read what the wallet shows. After this it can no longer happen.
    const expires = Math.floor(Date.now() / 1000) + 300;
    const ready = await simulated(this.core, this.reader, { ...call, who: this.address, seq }, data, expires);
    progress("sign", ready.fee / 1e7);
    const { passphrase } = this.network;
    const signed = await Freighter.signTransaction(ready.tx, this.address, passphrase);
    progress("send");
    const unsure = (text) => Object.assign(new Error(text), { unsure: true });
    let sent;
    for (let i = 0; i < 5; i++) {
      try {
        sent = await this.reader.rpc("sendTransaction", { transaction: signed });
      } catch (e) {
        throw unsure(`${e.message}. It may still arrive: look at My files before you upload it again`);
      }
      if (sent.status !== "TRY_AGAIN_LATER") break;
      await pause(3000);
    }
    if (sent.status === "TRY_AGAIN_LATER") {
      throw new Error("the network is busy and did not take it. Try again in a minute");
    }
    if (sent.status === "ERROR") {
      throw Object.assign(
        new Error("the network did not take it. Check that the wallet has enough XLM and try again"),
        { poor: true },
      );
    }
    while (Date.now() / 1000 < expires + 20) {
      await pause(1500);
      const result = await this.reader.rpc("getTransaction", { hash: sent.hash }).catch(() => null);
      if (result?.status === "SUCCESS") return sent.hash;
      if (result?.status === "FAILED") throw new Error("the transaction failed. Only the network fee is gone");
    }
    throw unsure("the network did not say whether it arrived. Look at My files before you upload it again");
  }

  /** Test networks hand out XLM for free. */
  async fund() {
    const response = await fetch(`${this.network.friendbot}?addr=${this.address}`);
    if (!response.ok) throw new Error("no free XLM right now. Try again in a minute");
  }
}

/** Works out what a call costs. Returns it ready to be signed. */
async function simulated(core, reader, call, data, expires = 0) {
  const { tx } = core.ask(call, data);
  const found = await reader.rpc("simulateTransaction", { transaction: tx });
  if (found.error) {
    if (found.error.includes("Contract, #16")) {
      throw new Error("another browser saved something at the same moment. Try again");
    }
    if (found.error.includes("Contract, #103")) {
      throw new Error("this file was deleted when its time ran out");
    }
    throw new Error(`the contract refused: ${found.error.split("\n")[0]}`);
  }
  return core.ask({
    op: "prepare",
    tx,
    resources: found.transactionData,
    min_fee: String(found.minResourceFee),
    expires,
  });
}

/** Locks files with a key that is thrown away, to see if and how they fit. */
function checkFiles(core, files) {
  const seal = {
    op: "seal",
    secret: hexOf(random(64)),
    salt: hexOf(random(SALT)),
    files: files.map(({ path, bytes }) => ({ path, len: bytes.length })),
  };
  const { data } = core.ask(seal, join(files.map((f) => f.bytes)));
  return { data, size: data.length };
}

/** What storing files would cost, in XLM. Needs no wallet, and sends only noise. */
async function priceOf(core, network, rpc, files, { days, temporary }) {
  const { data, size } = checkFiles(core, files);
  const call = { op: "put_tx", contract: network.shelf, who: NOBODY, seq: "0", ledgers: ledgersOf(days), temporary };
  const { fee } = await simulated(core, new Reader(core, rpc), call, data);
  return { cost: fee / 1e7, size };
}

/** How many lockers of other people there are to rent. */
async function openLockers(core, network, rpc) {
  const { tx } = core.ask({ op: "providers_call", contract: network.deals });
  return core.ask({ op: "count_providers", xdr: await new Reader(core, rpc).call(tx) }).open;
}
