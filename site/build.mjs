// Puts the website into a single file that any web server, or none, can serve.
//
//   node site/build.mjs [out.html]
//
// Uploads go to the contracts in deployments/testnet.json. With the settings of
// scripts/devnet.sh loaded, they work on the local network as well.
//
// Needs the module: cargo build -p sfs-web --profile web --target wasm32-unknown-unknown
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { gzipSync } from "node:zlib";

const here = new URL(".", import.meta.url);
const read = (name) => readFileSync(new URL(name, here), "utf8");
const [out = new URL("dist/index.html", here).pathname] = process.argv.slice(2);
const wasm = readFileSync(
  new URL("../target/wasm32-unknown-unknown/web/sfs_web.wasm", here),
);

// GSAP moves things. It is free to use but not open source, so it is not in this
// repository: it is downloaded once and checked. The site works without it.
async function animations() {
  const file = new URL("vendor/gsap.min.js", here);
  const hash = "3d1bea374ab1b703cc5c4105358eec63c4465efdc573931dc116e34a0a190c1b";
  if (!existsSync(file)) {
    try {
      const url = "https://cdn.jsdelivr.net/npm/gsap@3.15.1/dist/gsap.min.js";
      const response = await fetch(url, { signal: AbortSignal.timeout(20_000) });
      if (!response.ok) throw new Error(`status ${response.status}`);
      mkdirSync(new URL("vendor/", here), { recursive: true });
      writeFileSync(file, Buffer.from(await response.arrayBuffer()));
    } catch (e) {
      console.warn(`building without animations, GSAP could not be downloaded: ${e.message}`);
      return "";
    }
  }
  const code = readFileSync(file);
  if (createHash("sha256").update(code).digest("hex") !== hash) {
    throw new Error("site/vendor/gsap.min.js is not the expected file. Delete it and build again");
  }
  return code.toString().trim();
}
const gsap = await animations();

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
  .replace("/*GSAP*/", () => gsap)
  .replace("/*MOTION*/", () => read("motion.js").trim())
  .replace("/*WALLET*/", () => read("wallet.js").trim())
  .replace("/*FRAME*/", () => read("frame.js").trim())
  .replace("/*APP*/", () => app.trim());
mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, page);
console.log(`${out}: ${(page.length / 1024).toFixed(0)} KiB`);
