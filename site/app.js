// The page itself.
{
  const WASM = "/*WASM*/";
  const DEMO = /*DEMO*/ null;

  const $ = (id) => document.getElementById(id);
  const el = (name, attributes = {}, ...children) => {
    const node = document.createElement(name);
    for (const [k, v] of Object.entries(attributes)) node.setAttribute(k, v);
    node.append(...children);
    return node;
  };
  const size = (n) =>
    n < 1000 ? `${n} B` : n < 1e6 ? `${(n / 1e3).toFixed(1)} KB` : `${(n / 1e6).toFixed(1)} MB`;

  const core = (async () => {
    const packed = Uint8Array.from(atob(WASM), (c) => c.charCodeAt(0));
    const stream = new Blob([packed]).stream().pipeThrough(new DecompressionStream("gzip"));
    return Core.load(await new Response(stream).arrayBuffer());
  })();

  let opened = null; // what was read, with its files
  let current = null; // path of the file on show
  let tab = "show";

  // --- asking ------------------------------------------------------------

  for (let i = 0; i < 16; i++) $("lockers").append(el("i", i === 6 ? { class: "open" } : {}));
  for (const [id, n] of Object.entries(NETWORKS)) $("network").append(new Option(n.name, id));
  $("network").append(new Option("Another network", "other"));
  const showRpc = () => {
    $("rpc").value = NETWORKS[$("network").value]?.rpc ?? "";
  };
  $("network").onchange = showRpc;
  showRpc();

  const complain = (message) => {
    $("trouble").hidden = !message;
    $("trouble").textContent = message ? `Could not open this: ${message}.` : "";
  };

  $("link").oninput = async () => {
    try {
      const { network } = (await core).ask({ op: "link", text: $("link").value });
      for (const [id, n] of Object.entries(NETWORKS)) {
        if ((await networkId(n.passphrase)) === network && $("network").value !== id) {
          $("network").value = id;
          showRpc();
        }
      }
    } catch {
      // Not a whole link yet.
    }
  };

  $("form").onsubmit = async (event) => {
    event.preventDefault();
    complain("");
    $("go").disabled = true;
    $("go").textContent = "Opening…";
    try {
      const link = $("link").value.trim();
      const request = link
        ? { op: "link", text: link }
        : {
            op: "parts",
            contract: $("contract").value,
            id: $("fileid").value,
            key: $("filekey").value,
          };
      const { items } = (await core).ask(request);
      await open(items, new Reader(await core, $("rpc").value.trim(), ...replay));
      // The key has done its work. Nothing keeps it.
      for (const id of ["link", "filekey"]) $(id).value = "";
    } catch (e) {
      complain(e.message);
    }
    if (DEMO) example(DEMO.examples[0]);
    $("go").disabled = false;
    $("go").textContent = "Open";
  };

  // --- the demo: answers as a network gave them, played back. The rest is real. ---

  const replay = !DEMO
    ? []
    : [
        async (url, options) => {
          const { method, params } = options.body ? JSON.parse(options.body) : {};
          if (method === "getLedgerEntries") {
            const entries = params.keys.map((k) => DEMO.entries[k]).filter(Boolean);
            return Response.json({ result: { entries, latestLedger: DEMO.ledger } });
          }
          if (method === "simulateTransaction") {
            const xdr = DEMO.calls[params.transaction];
            return Response.json({ result: xdr ? { results: [{ xdr }] } : { error: "unknown" } });
          }
          const shard = DEMO.shards[url.split("/").pop()];
          if (!shard) return new Response("", { status: 404 });
          return new Response(Uint8Array.from(atob(shard), (c) => c.charCodeAt(0)));
        },
      ];

  function example({ link, contract, id, key }) {
    complain("");
    $("link").value = link ?? "";
    $("contract").value = contract ?? "";
    $("fileid").value = id ?? "";
    $("filekey").value = key ?? "";
    $("parts").open = !link;
  }

  // --- showing -----------------------------------------------------------

  async function open(items, reader) {
    const results = [];
    for (const item of items) results.push(await reader.open(item));
    opened = {
      files: results.flatMap((r) => r.files.map((f) => ({ ...f, from: r }))),
    };
    opened.files.sort((a, b) => (a.path < b.path ? -1 : 1));
    opened.site = new Site(opened.files);
    const pages = opened.files.filter((f) => typeOf(f.path) === "text/html");
    const depth = (f) => f.path.split("/").length + (/(^|\/)index\.html?$/.test(f.path) ? 0 : 0.5);
    pages.sort((a, b) => depth(a) - depth(b));
    $("online").checked = false;
    $("start").hidden = true;
    $("view").hidden = false;
    $("another").hidden = false;
    scrollTo(0, 0);
    tab = "show";
    show((pages[0] ?? opened.files[0]).path);
  }

  const file = () => opened.files.find((f) => f.path === current);

  function show(path) {
    current = path;
    $("leave").hidden = true;
    draw();
  }

  function draw() {
    const { path, bytes, from } = file();
    $("files").replaceChildren(
      ...opened.files.map((f) => {
        const name = el("span", { title: f.path }, opened.site.inner(f.path));
        const button = el("button", {}, name, el("small", {}, size(f.bytes.length)));
        if (f.path === path) button.setAttribute("aria-current", "true");
        button.onclick = () => show(f.path);
        return button;
      }),
    );
    $("files").querySelector("[aria-current]").scrollIntoView({ block: "nearest", inline: "nearest" });
    facts(from);
    const html = typeOf(path) === "text/html";
    $("tab-show").textContent = html ? "Page" : "File";
    $("online-box").hidden = !html || tab !== "show";
    for (const t of document.querySelectorAll("[role=tab]")) {
      t.setAttribute("aria-selected", String(t.dataset.tab === tab));
    }
    $("screen").replaceChildren(content(path, bytes, from));
  }

  function content(path, bytes, from) {
    if (tab === "noise") {
      const pairs = hexOf(from.noise).match(/../g).join(" ");
      return el("pre", { class: "noise", tabindex: "0" }, pairs);
    }
    if (tab === "show") {
      const page = opened.site.show(path, $("online").checked);
      if (page) return newFrame(page);
    }
    if (isText(path)) {
      return el("pre", { tabindex: "0" }, new TextDecoder().decode(bytes));
    }
    return el("p", { class: "plain" }, "There is no preview for this kind of file. You can download it.");
  }

  function facts(from) {
    const list = [];
    const add = (name, value) => list.push(el("div", {}, el("dt", {}, name), el("dd", {}, value)));
    const short = (text) => el("code", { title: text }, `${text.slice(0, 6)}…${text.slice(-6)}`);
    if (from.on === "ledger") {
      add("Kept", "on chain, inside a contract");
      add("Contract", short(from.contract));
      add("File id", short(from.id));
      add("Takes up", `${size(from.stored)} in ${from.parts} ledger ${from.parts === 1 ? "entry" : "entries"}`);
      add("Rent is paid for", from.days > 0 ? `${from.days} more days` : "less than a day");
    } else {
      add("Kept", `with ${from.pieces} storage providers`);
      add("Contract", short(from.contract));
      add("Takes up", size(from.stored));
      add("Rebuilt from", `pieces ${from.used.join(" and ")} of ${from.pieces}`);
    }
    add("Checked", "every byte matches its fingerprint");
    $("facts").replaceChildren(...list);
  }

  for (const t of document.querySelectorAll("[role=tab]")) {
    t.onclick = () => {
      tab = t.dataset.tab;
      draw();
    };
  }
  $("online").onchange = draw;
  $("save").onclick = () => {
    const { path, bytes } = file();
    // Always as plain data, so that the browser does not open it here.
    const url = URL.createObjectURL(new Blob([bytes], { type: "application/octet-stream" }));
    el("a", { href: url, download: path.split("/").pop() }).click();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
  };

  addEventListener("message", ({ source, data }) => {
    const frame = document.querySelector("#screen iframe");
    if (!frame || source !== frame.contentWindow || typeof data !== "object") return;
    if (data?.sfs === "open") {
      const name = opened.site.find(HOME + encodeURI(String(data.path)), "");
      if (name !== null) show(opened.site.top + name);
    } else if (data?.sfs === "leave" && /^https?:\/\//.test(data.url)) {
      const link = el(
        "a",
        { href: data.url, target: "_blank", rel: "noopener noreferrer" },
        String(data.url).slice(0, 200),
      );
      const close = el("button", { class: "quiet" }, "Stay");
      close.onclick = () => ($("leave").hidden = true);
      $("leave").replaceChildren(el("span", {}, "The stored page wants to go to "), link, close);
      $("leave").hidden = false;
    }
  });

  const restart = (event) => {
    event.preventDefault();
    opened = current = null;
    $("screen").replaceChildren();
    $("view").hidden = true;
    $("another").hidden = true;
    $("start").hidden = false;
  };
  $("home").onclick = restart;
  $("another").onclick = restart;

  // --- starting ----------------------------------------------------------

  if (DEMO) {
    $("note").textContent = DEMO.note;
    $("note").hidden = false;
    $("save").hidden = DEMO.noDownloads ?? false;
    $("where").hidden = true;
    for (const one of DEMO.examples) {
      const button = el("button", { type: "button", class: "quiet" }, one.name);
      button.onclick = () => example(one);
      $("examples").append(button);
    }
    $("examples").hidden = false;
    example(DEMO.examples[0]);
  } else if (location.hash.startsWith("#sfs")) {
    $("link").value = location.hash.slice(1);
    // Links hold a key. It should not stay in the address bar or the history.
    history.replaceState(null, "", location.pathname);
    $("link").oninput().then(() => $("form").requestSubmit());
  }
}
