// Finds, checks and decrypts files. Everything that needs trust happens in the
// WebAssembly module (crates/sfs-web). This only carries bytes back and forth.

const NETWORKS = {
  testnet: {
    name: "Testnet",
    passphrase: "Test SDF Network ; September 2015",
    rpc: "https://soroban-testnet.stellar.org",
    friendbot: "https://friendbot.stellar.org/",
    explorer: "https://stellar.expert/explorer/testnet",
    /*TESTNET*/
  },
  mainnet: {
    name: "Mainnet",
    passphrase: "Public Global Stellar Network ; September 2015",
    rpc: "https://mainnet.sorobanrpc.com",
    explorer: "https://stellar.expert/explorer/public",
  },
  local: {
    name: "This computer",
    passphrase: "Standalone Network ; February 2017",
    rpc: "http://127.0.0.1:8123/rpc",
    friendbot: "http://127.0.0.1:8123/friendbot",
    /*LOCAL*/
  },
};

const hexOf = (bytes) =>
  Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");

/** Whole days in a number of ledgers. */
const daysOf = (ledgers) => Math.max(0, Math.floor((ledgers * 5) / 86400));

const pause = (ms) => new Promise((go) => setTimeout(go, ms));

/** First bytes of a network's id, as links carry them. */
async function networkId(passphrase) {
  const bytes = new TextEncoder().encode(passphrase);
  return hexOf(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)).slice(0, 4));
}

function join(chunks) {
  const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const chunk of chunks) {
    out.set(chunk, at);
    at += chunk.length;
  }
  return out;
}

class Core {
  static async load(wasm) {
    const { instance } = await WebAssembly.instantiate(wasm, {});
    const core = new Core();
    core.wasm = instance.exports;
    return core;
  }

  /** Returns what the module answers, with any binary data as `data`. */
  ask(request, data = new Uint8Array()) {
    const head = new TextEncoder().encode(JSON.stringify(request));
    const { memory, sfs_room, sfs_answer, sfs_buffer } = this.wasm;
    const at = sfs_room(4 + head.length + data.length);
    new DataView(memory.buffer).setUint32(at, head.length, true);
    const room = new Uint8Array(memory.buffer, at);
    room.set(head, 4);
    room.set(data, 4 + head.length);
    const length = sfs_answer();
    // Copied out: the next question reuses the memory.
    const answer = new Uint8Array(memory.buffer, sfs_buffer(), length).slice();
    const headLength = new DataView(answer.buffer).getUint32(0, true);
    const reply = JSON.parse(
      new TextDecoder().decode(answer.subarray(4, 4 + headLength)),
    );
    if (reply.error) throw new Error(reply.error);
    return { ...reply.ok, data: answer.subarray(4 + headLength) };
  }
}

/** Opens links. `get` is `fetch`, or something that acts like it. */
class Reader {
  constructor(core, rpc, get = (...a) => fetch(...a)) {
    this.core = core;
    this.url = rpc;
    this.get = get;
  }

  async rpc(method, params) {
    // Asking again is safe, also for sending: a transaction can only happen once.
    let problem;
    for (const wait of [0, 700, 2000]) {
      if (wait) await pause(wait);
      let response;
      try {
        response = await this.get(this.url, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
          signal: AbortSignal.timeout(20_000),
        });
      } catch {
        problem = globalThis.navigator?.onLine === false
          ? "you are offline. Check your internet connection"
          : `no answer from ${this.url}. Try again in a minute`;
        continue;
      }
      if (response.status === 429 || response.status >= 500) {
        problem = "the Stellar server is busy. Try again in a minute";
        continue;
      }
      const reply = await response.json().catch(() => null);
      if (!reply) throw new Error(`${this.url} is not a Stellar server`);
      if (reply.error) throw new Error(`the Stellar server says: ${reply.error.message}`);
      return reply.result;
    }
    throw new Error(problem);
  }

  /** Looks for parts on the ledger. No contract runs and nothing is paid. Returns
   * `null` for those that are not there. */
  async find(contract, ids) {
    const key = (id, temporary) => this.core.ask({ op: "part_key", contract, id, temporary }).key;
    // A part can be there for good, for a while, or both.
    const keys = ids.flatMap((id) => [key(id, false), key(id, true)]);
    const entries = new Map();
    let latest = 0;
    // The server allows 200 keys at a time, but a part can have 64 KiB.
    for (let i = 0; i < keys.length; i += 20) {
      const found = await this.rpc("getLedgerEntries", { keys: keys.slice(i, i + 20) });
      latest = found.latestLedger;
      for (const entry of found.entries ?? []) entries.set(entry.key, entry);
    }
    return ids.map((id, i) => {
      const found = [false, true]
        .map((temporary, n) => {
          const entry = entries.get(keys[2 * i + n]);
          return { entry, temporary, left: (entry?.liveUntilLedgerSeq ?? 0) - latest };
        })
        .filter((f) => f.entry && f.left >= 0)
        .sort((a, b) => b.left - a.left)[0];
      if (!found) return null;
      const { entry, left, temporary } = found;
      const { data } = this.core.ask({ op: "read_parts", ids: [id], xdr: [entry.xdr] });
      return { data, left, temporary };
    });
  }

  async parts(contract, ids) {
    const all = await this.find(contract, ids);
    if (all.includes(null)) {
      throw new Error(
        "it is not on the live ledger. Check the network, contract and file id. If its time ran out, it was deleted or is asleep, depending on how it was stored",
      );
    }
    return {
      data: join(all.map((p) => p.data)),
      left: Math.min(...all.map((p) => p.left)),
      temporary: all.some((p) => p.temporary),
    };
  }

  async ledger(item) {
    const root = await this.parts(item.contract, [item.id]);
    let { pieces, data: sealed } = this.core.ask({ op: "root" }, root.data);
    let left = root.left;
    if (pieces.length > 0) {
      const rest = await this.parts(item.contract, pieces);
      sealed = rest.data;
      left = Math.min(left, rest.left);
    }
    const { files, data } = this.core.ask({ op: "open", key: item.key }, sealed);
    return {
      on: "ledger",
      contract: item.contract,
      id: item.id,
      parts: pieces.length + 1,
      stored: sealed.length,
      days: daysOf(left),
      temporary: root.temporary,
      noise: sealed.slice(0, 4096),
      files: cut(files, data),
    };
  }

  async call(tx) {
    const result = await this.rpc("simulateTransaction", { transaction: tx });
    if (result.error) throw new Error("the contract does not know this");
    return result.results[0].xdr;
  }

  /** Downloads one shard and checks it against the deal on chain. */
  async shard(contract, deal) {
    const ask = (request) => this.core.ask(request);
    const terms = ask({
      op: "read_deal",
      xdr: await this.call(ask({ op: "deal_call", contract, deal }).tx),
    });
    const { endpoint } = ask({
      op: "read_provider",
      xdr: await this.call(
        ask({ op: "provider_call", contract, provider: terms.provider }).tx,
      ),
    });
    const { protocol, hostname } = new URL(endpoint);
    const near = ["localhost", "127.0.0.1", "[::1]"].includes(hostname);
    if (protocol !== "https:" && !near && location.protocol === "https:") {
      throw new Error(`${hostname} has no https address, so a website cannot read from it`);
    }
    const response = await this.get(`${endpoint}/v1/shards/${terms.root}`, {
      redirect: "error",
      referrerPolicy: "no-referrer",
      credentials: "omit",
    });
    if (!response.ok) throw new Error(`${hostname} does not have its piece`);
    const data = new Uint8Array(await response.arrayBuffer());
    if (data.length !== terms.size) throw new Error(`${hostname} sent the wrong size`);
    this.core.ask({ op: "check_shard", root: terms.root }, data);
    return data;
  }

  async nodes(item) {
    const have = [];
    const shards = [];
    const problems = [];
    // One at a time from the front: the first pieces need no rebuilding.
    for (const [i, deal] of item.deals.entries()) {
      if (have.length === item.k) break;
      try {
        shards.push(await this.shard(item.contract, deal));
        have.push(i);
      } catch (e) {
        problems.push(e.message);
      }
    }
    if (have.length < item.k) {
      throw new Error(
        `only ${have.length} of the ${item.k} pieces needed could be read: ${problems.join("; ")}`,
      );
    }
    const { key, len, k, n } = item;
    const { data } = this.core.ask({ op: "rebuild", key, len, k, n, have }, join(shards));
    return {
      on: "nodes",
      contract: item.contract,
      pieces: item.n,
      need: item.k,
      used: have.map((i) => i + 1),
      stored: shards[0].length * item.n,
      noise: shards[0].slice(0, 4096),
      files: cut(item.files, data),
    };
  }

  open(item) {
    return item.on === "ledger" ? this.ledger(item) : this.nodes(item);
  }
}

function cut(files, data) {
  return files.map(({ path, offset, len }) => ({
    path,
    bytes: data.subarray(offset, offset + len),
  }));
}
