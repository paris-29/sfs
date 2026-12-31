// Puts the website into a single file that any web server, or none, can serve.
//
//   node site/build.mjs [out.html]
//
// Uploads go to the contracts in deployments/testnet.json. With the settings of
// scripts/devnet.sh loaded, they work on the local network as well.
//
// Needs the module: cargo build -p sfs-web --profile web --target wasm32-unknown-unknown
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { gzipSync } from "node:zlib";

const here = new URL(".", import.meta.url);
const read = (name) => readFileSync(new URL(name, here), "utf8");
const [out = new URL("dist/index.html", here).pathname] = process.argv.slice(2);
const wasm = readFileSync(
  new URL("../target/wasm32-unknown-unknown/web/sfs_web.wasm", here),
);

// Stored pages run in a frame that inherits this, so it has to allow what they
// need. Their own policy, in frame.js, then takes most of it away again.
const policy = [
  "default-src 'none'",
  "script-src 'unsafe-inline' 'wasm-unsafe-eval' data: blob: https:",
  "style-src 'unsafe-inline' data: blob: https:",
  "img-src data: blob: https:",
  "media-src data: blob: https:",
  "font-src data: blob: https:",
  "connect-src data: blob: https: http://localhost:* http://127.0.0.1:*",
  "worker-src blob:",
  // Frames are only ever filled by script. This stops them from going elsewhere.
  "frame-src 'none'",
  "form-action 'none'",
  "base-uri https://sfs.invalid/",
].join("; ");

// Functions as replacements, because "$" has a meaning in text.
const app = read("app.js")
  .replace("/*WASM*/", () => gzipSync(wasm, { level: 9 }).toString("base64"));
const contracts = (deals, shelf) =>
  `deals: ${JSON.stringify(deals)},\n    shelf: ${JSON.stringify(shelf)},`;
const testnet = JSON.parse(read("../deployments/testnet.json"));
const { SFS_RPC, SFS_CONTRACT, SFS_SHELF } = process.env;
const older = JSON.stringify(testnet.older ?? []);
const local = SFS_SHELF && SFS_RPC?.startsWith("http://127.0.0.1:");
const reader = read("reader.js")
  .replace("/*TESTNET*/", () => `${contracts(testnet.contract, testnet.shelf)}\n    older: ${older},`)
  .replace("/*LOCAL*/", () => (local ? contracts(SFS_CONTRACT, SFS_SHELF) : ""));
const page = read("page.html")
  .replace("<!--POLICY-->", () =>
    `<meta http-equiv="Content-Security-Policy" content="${policy}">\n<meta name="referrer" content="no-referrer">`,
  )
  .replace("/*STYLE*/", () => read("style.css").trim())
  .replace("/*READER*/", () => reader.trim())
  .replace("/*GSAP*/", () => read("vendor/gsap.min.js").trim())
  .replace("/*MOTION*/", () => read("motion.js").trim())
  .replace("/*WALLET*/", () => read("wallet.js").trim())
  .replace("/*FRAME*/", () => read("frame.js").trim())
  .replace("/*APP*/", () => app.trim());
mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, page);
console.log(`${out}: ${(page.length / 1024).toFixed(0)} KiB`);
