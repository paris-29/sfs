// The page itself.
{
  const WASM = "/*WASM*/";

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
  let locker = null; // of the wallet that is logged in
  let busy = false;

  // --- light and dark ----------------------------------------------------

  const system = matchMedia("(prefers-color-scheme: dark)");
  const isDark = () => document.documentElement.dataset.theme === "dark";
  const setTheme = (theme) => {
    document.documentElement.dataset.theme = theme;
    $("theme").textContent = theme === "dark" ? "Light mode" : "Dark mode";
    if (opened) draw();
  };
  const chosen = () => {
    try {
      return localStorage.getItem("sfs:theme");
    } catch {
      return null;
    }
  };
  system.onchange = () => chosen() ?? setTheme(system.matches ? "dark" : "light");
  $("theme").onclick = () => {
    const theme = isDark() ? "light" : "dark";
    setTheme(theme);
    try {
      localStorage.setItem("sfs:theme", theme);
    } catch {
      // Then it lasts until the page is closed.
    }
  };

  // --- saying what is going on -------------------------------------------

  const say = (message) => {
    $("status").hidden = !message;
    $("status").textContent = message ?? "";
  };
  const complain = (e) => {
    $("trouble").hidden = !e;
    if (!e) return;
    if (e.missing) {
      const link = el("a", { href: "https://www.freighter.app/", target: "_blank", rel: "noopener noreferrer" }, "Get Freighter");
      $("trouble").replaceChildren("You need the Freighter wallet, an extension for browsers on a computer. ", link, ", then reload this page.");
      return;
    }
    const text = e.message.replace(/\.$/, "");
    $("trouble").replaceChildren(`${text[0].toUpperCase()}${text.slice(1)}.`);
    if (e.poor && locker?.network.friendbot) {
      const button = el("button", { type: "button", class: "quiet" }, "Get free test XLM");
      button.onclick = () =>
        during("Asking for free test XLM…", async () => {
          await locker.fund();
          say("Your wallet has test XLM now. Upload your files again.");
        });
      $("trouble").append(button);
    }
  };
  /** Does one thing at a time and says what went wrong. */
  const during = async (message, work) => {
    if (busy) return;
    busy = true;
    complain(null);
    say(message);
    for (const id of ["wallet", "upload", "go", "save-list"]) $(id).disabled = true;
    try {
      await work();
      if ($("status").textContent === message) say(null);
    } catch (e) {
      say(null);
      complain(e);
    }
    busy = false;
    for (const id of ["wallet", "upload", "go", "save-list"]) $(id).disabled = false;
  };
  const copy = async (button, text) => {
    const before = button.textContent;
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "Copied";
    } catch {
      button.textContent = "Select it and copy";
    }
    setTimeout(() => (button.textContent = before), 1500);
  };
  const address = (link) => `${location.href.split("#")[0]}#${link}`;

  // --- the wall of lockers -----------------------------------------------

  const door = (...inside) => el("li", {}, ...inside);
  const wall = (files) => {
    const doors = files.map((file) => {
      const names = file.names ?? ["Asleep"];
      const main = names.find((n) => /(^|\/)index\.html?$/.test(n)) ?? names[0];
      const title = main.includes("/") ? main.split("/")[0] : main;
      const rest = file.asleep
        ? "its rent ran out"
        : `${names.length > 1 ? `${names.length} files, ` : ""}${file.days} days left`;
      const button = el("button", { type: "button" }, el("b", { title }, title), el("small", {}, rest));
      button.disabled = Boolean(file.asleep);
      button.onclick = () =>
        during("Opening…", () => open([locker.item(file.entry)], locker.reader, locker.link(file.entry)));
      return door(button);
    });
    const empty = Math.max(files.length ? 3 : 16, Math.ceil((files.length + 1) / 4) * 4) - files.length;
    for (let i = 0; i < empty; i++) {
      const open = !locker && i === 6;
      doors.push(el("li", { class: open ? "empty open" : "empty", "aria-hidden": "true" }));
    }
    $("lockers").replaceChildren(...doors);
  };

  const showMine = async () => {
    $("mine").hidden = !locker;
    $("start").classList.toggle("in", Boolean(locker));
    if (locker) {
      const short = `${locker.address.slice(0, 4)}…${locker.address.slice(-4)}`;
      $("wallet").replaceChildren("Log out", el("span", {}, ` ${short}`));
    } else $("wallet").textContent = "Connect wallet";
    if (!locker) return wall([]);
    const files = await locker.files();
    wall(files);
    $("mine-note").textContent = locker.foreign
      ? "This wallet already keeps a list made with the sfs command, so files uploaded here are only remembered in this browser. Keep their links."
      : !files.length
        ? "Nothing here yet. Upload your first file."
        : locker.unsaved
          ? "Some of these are only remembered in this browser. Save the list to see them everywhere."
          : files.length > SAVED
            ? `Your wallet remembers the newest ${SAVED}. Keep the links of older ones.`
            : "";
    $("mine-note").hidden = !$("mine-note").textContent;
    $("save-list").hidden = locker.foreign || !locker.unsaved;
  };

  const login = async () => {
    const network = NETWORKS[$("network").value];
    if (!network?.shelf) throw new Error("uploads only work on Testnet for now. Choose it under Network");
    say("Approve the login in your wallet…");
    locker = await Locker.open(await core, { ...network, rpc: $("rpc").value.trim() });
    await showMine();
    say(null);
  };
  $("wallet").onclick = () => {
    if (busy) return;
    if (!locker) return during("Looking for your wallet…", login);
    locker = null;
    $("done").hidden = true;
    complain(null);
    say(null);
    if (opened) restart();
    showMine();
  };

  const steps = (what) => (step, fee) =>
    say(
      step === "price"
        ? `${what}: working out the price…`
        : step === "sign"
          ? `${what}: approve it in your wallet. It costs at most ${fee.toFixed(4)} XLM.`
          : `${what}: waiting for the network…`,
    );
  const saveList = () => locker.save(steps("Saving the list to your wallet"));
  $("save-list").onclick = () =>
    during("Saving the list…", async () => {
      await saveList();
      say(null);
      await showMine();
    });

  // --- uploading ---------------------------------------------------------

  const upload = (list) =>
    during("Reading the files…", async () => {
      $("done").hidden = true;
      if (!list.length) throw new Error("there is nothing in there");
      if (list.reduce((n, { file }) => n + file.size, 0) > 4e6) {
        throw new Error("that is too much. At most 64 KB fit after compression. Use the sfs command for bigger files");
      }
      const files = [];
      for (const { path, file } of list) {
        files.push({ path, bytes: new Uint8Array(await file.arrayBuffer()) });
      }
      if (!locker) await login();
      const entry = await locker.store(files, steps("Storing"));
      const link = address(locker.link(entry));
      $("done-title").textContent =
        files.length === 1 ? `${files[0].path} is stored for ${DAYS} days` : `${files.length} files are stored for ${DAYS} days`;
      $("done-link").value = link;
      $("done").hidden = false;
      // The file is safe. If the wallet is not willing now, there is a button.
      let trouble = null;
      if (!locker.foreign) await saveList().catch((e) => (trouble = e));
      say(null);
      await showMine();
      if (trouble) complain(new Error(`your file is stored, but the list was not saved to your wallet: ${trouble.message}`));
    });
  $("done-copy").onclick = () => copy($("done-copy"), $("done-link").value);
  $("done-link").onfocus = () => $("done-link").select();
  $("upload").onclick = () => $("picker").click();
  $("picker").onchange = () => {
    const list = [...$("picker").files].map((file) => ({ path: file.name, file }));
    $("picker").value = "";
    if (list.length) upload(list);
  };

  /** Dropped files, folders included. */
  const unfold = async (entry, prefix = "") => {
    const path = prefix + entry.name;
    if (entry.isFile) {
      return [{ path, file: await new Promise((ok, no) => entry.file(ok, no)) }];
    }
    const reader = entry.createReader();
    const all = [];
    for (;;) {
      const some = await new Promise((ok, no) => reader.readEntries(ok, no));
      if (!some.length) return all;
      for (const e of some) all.push(...(await unfold(e, `${path}/`)));
    }
  };
  let over = 0;
  const dragging = (n) => {
    over = Math.max(0, n);
    $("drop").classList.toggle("over", over > 0);
  };
  addEventListener("dragenter", () => dragging(over + 1));
  addEventListener("dragleave", () => dragging(over - 1));
  addEventListener("dragover", (event) => event.preventDefault());
  addEventListener("drop", async (event) => {
    event.preventDefault();
    dragging(0);
    if ($("start").hidden) return;
    const entries = [...event.dataTransfer.items].map((i) => i.webkitGetAsEntry?.()).filter(Boolean);
    if (!entries.length) return;
    upload((await Promise.all(entries.map((e) => unfold(e)))).flat());
  });

  // --- opening -----------------------------------------------------------

  for (const [id, n] of Object.entries(NETWORKS)) $("network").append(new Option(n.name, id));
  $("network").append(new Option("Another network", "other"));
  const showNetwork = () => {
    const network = NETWORKS[$("network").value];
    $("rpc").value = network?.rpc ?? "";
    $("network-name").textContent = network?.name ?? "another one";
  };
  $("network").onchange = () => {
    showNetwork();
    if (locker) $("wallet").onclick();
  };

  $("link").oninput = async () => {
    try {
      const { network } = (await core).ask({ op: "link", text: $("link").value });
      for (const [id, n] of Object.entries(NETWORKS)) {
        if ((await networkId(n.passphrase)) === network && $("network").value !== id) {
          $("network").value = id;
          showNetwork();
        }
      }
    } catch {
      // Not a whole link yet.
    }
  };

  $("form").onsubmit = (event) => {
    event.preventDefault();
    during("Opening…", async () => {
      const link = $("link").value.trim();
      const request = link
        ? { op: "link", text: link }
        : {
            op: "parts",
            contract: $("contract").value,
            id: $("fileid").value,
            key: $("filekey").value,
          };
      if (!link && !request.contract) throw new Error("paste a link first");
      const { items } = (await core).ask(request);
      await open(items, new Reader(await core, $("rpc").value.trim()));
      // The key has done its work.
      for (const id of ["link", "filekey"]) $(id).value = "";
    });
  };

  // --- showing -----------------------------------------------------------

  /** `link` is there if the visitor stored this. */
  async function open(items, reader, link) {
    const results = [];
    for (const item of items) results.push(await reader.open(item));
    opened = {
      link,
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
    $("copy").hidden = !link;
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
      const page = opened.site.show(path, $("online").checked, isDark());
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
    event?.preventDefault();
    opened = current = null;
    $("screen").replaceChildren();
    $("view").hidden = true;
    $("start").hidden = false;
  };
  $("home").onclick = restart;
  $("back").onclick = restart;
  $("copy").onclick = () => copy($("copy"), address(opened.link));

  // --- starting ----------------------------------------------------------

  setTheme(chosen() ?? (system.matches ? "dark" : "light"));
  showNetwork();
  wall([]);
  if (location.hash.startsWith("#sfs")) {
    $("link").value = location.hash.slice(1);
    // Links hold a key. It should not stay in the address bar or the history.
    history.replaceState(null, "", location.pathname);
    $("link").oninput().then(() => $("form").requestSubmit());
  }
}
