// Records what a network answers for some links, for a demo that needs no network.
//
//   node site/snapshot.mjs demo.json http://127.0.0.1:8123/rpc "A page=sfs2:..." ...
//
// The links end up in the demo, keys included. Only use it for files that are public.
import { readFileSync, writeFileSync } from "node:fs";
import vm from "node:vm";

const here = (name) => new URL(name, import.meta.url);
globalThis.location ??= { protocol: "http:" };
const { Core, Reader } = vm.runInThisContext(
  `${readFileSync(here("reader.js"), "utf8")}\n;({ Core, Reader })`,
);
const [out, rpc, ...named] = process.argv.slice(2);
const core = await Core.load(
  readFileSync(here("../target/wasm32-unknown-unknown/web/sfs_web.wasm")),
);

const demo = {
  note: "Demo. These files sit on a private test network, not on testnet or mainnet.",
  noDownloads: true,
  examples: [],
  ledger: 0,
  entries: {},
  calls: {},
  shards: {},
};

const record = async (url, options) => {
  const response = await fetch(url, options);
  if (!options.body) {
    const bytes = Buffer.from(await response.clone().arrayBuffer());
    demo.shards[url.split("/").pop()] = bytes.toString("base64");
    return response;
  }
  const { method, params } = JSON.parse(options.body);
  const { result } = await response.clone().json();
  if (method === "getLedgerEntries") {
    demo.ledger = result.latestLedger;
    for (const entry of result.entries) demo.entries[entry.key] = entry;
  } else {
    demo.calls[params.transaction] = result.results[0].xdr;
  }
  return response;
};

for (const text of named) {
  const at = text.indexOf("=");
  const [name, link] = [text.slice(0, at), text.slice(at + 1).trim()];
  const { items } = core.ask({ op: "link", text: link });
  for (const item of items) await new Reader(core, rpc, record).open(item);
  const [{ on, contract, id, key }] = items;
  const byHand = on === "ledger" && items.length === 1;
  demo.examples.push(byHand ? { name, contract, id, key } : { name, link });
}
writeFileSync(out, JSON.stringify(demo));
