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

  let settle = () => {};
  /** `wallet` is true while the answer has to come from there. */
  const say = (message, wallet = false) => {
    settle();
    settle = message && busy ? Motion.busy($("status")) : () => {};
    const fresh = $("status").hidden;
    $("status").hidden = !message;
    $("status-text").textContent = message ?? "";
    $("stop").hidden = !wallet;
    if (message && fresh) Motion.appear($("status"));
  };
  $("stop").onclick = () => Freighter.cancel();
  $("trouble").onclick = (event) => {
    if (event.target.classList.contains("close")) complain(null);
  };
  const BUTTONS = ["wallet", "upload", "go", "save-list", "store", "longer"];
  const complain = (e) => {
    $("trouble").hidden = !e;
    if (!e) return;
    Motion.appear($("trouble"));
    const close = el("button", { type: "button", class: "close", "aria-label": "Close" }, "×");
    if (e.missing) {
      const link = el("a", { href: "https://www.freighter.app/", target: "_blank", rel: "noopener noreferrer" }, "Get Freighter");
      $("trouble").replaceChildren("You need the Freighter wallet, an extension for browsers on a computer. ", link, ", then reload this page.", close);
      return;
    }
    const text = (e.message || "something went wrong").replace(/\.$/, "");
    $("trouble").replaceChildren(`${text[0].toUpperCase()}${text.slice(1)}.`, close);
    if (e.poor && locker?.network.friendbot) {
      const button = el("button", { type: "button", class: "quiet" }, "Get free test XLM");
      button.onclick = () =>
        during("Asking for free test XLM…", async () => {
          await locker.fund();
          say("Your wallet has test XLM now.");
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
    for (const id of BUTTONS) $(id).disabled = true;
    try {
      await work();
      if ($("status-text").textContent === message) say(null);
    } catch (e) {
      say(null);
      complain(e);
    }
    busy = false;
    settle();
    for (const id of BUTTONS) $(id).disabled = false;
  };
  // Closing the page now would leave it open whether the file has arrived.
  addEventListener("beforeunload", (event) => busy && locker && event.preventDefault());
  // Whatever nobody thought of. Better than a page that silently does nothing.
  addEventListener("unhandledrejection", ({ reason }) => complain(reason instanceof Error ? reason : new Error(String(reason))));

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
      const names = file.names ?? [file.entry.temporary ? "Deleted" : "Asleep"];
      const main = names.find((n) => /(^|\/)index\.html?$/.test(n)) ?? names[0];
      const title = main.includes("/") ? main.split("/")[0] : main;
      const time = file.days === 1 ? "1 day" : `${file.days} days`;
      const rest = file.over
        ? `its time ran out${file.entry.temporary ? "" : ". Wake it up"}`
        : `${names.length > 1 ? `${names.length} files, ` : ""}${file.temporary ? "deleted in " : ""}${time}${file.temporary ? "" : " left"}`;
      const button = el("button", { type: "button" }, el("b", { title }, title), el("small", {}, rest));
      button.disabled = Boolean(file.over && file.entry.temporary);
      button.onclick = () =>
        file.over
          ? askLonger(file.entry, "Wake this file up")
          : during("Opening…", () => open([locker.item(file.entry)], locker.reader, file.entry));
      return door(button);
    });
    const empty = Math.max(files.length ? 3 : 16, Math.ceil((files.length + 1) / 4) * 4) - files.length;
    for (let i = 0; i < empty; i++) {
      const open = !locker && i === 6;
      doors.push(el("li", { class: open ? "empty open" : "empty", "aria-hidden": "true" }));
    }
    $("lockers").replaceChildren(...doors);
  };

  const showMine = async (fresh) => {
    $("mine").hidden = !locker;
    $("start").classList.toggle("in", Boolean(locker));
    if (locker) {
      const short = `${locker.address.slice(0, 4)}…${locker.address.slice(-4)}`;
      $("wallet").replaceChildren("Log out", el("span", {}, ` ${short}`));
    } else $("wallet").textContent = "Connect wallet";
    if (!locker) return wall([]);
    const files = await locker.files();
    wall(files);
    if (fresh) Motion.filled($("lockers").firstElementChild);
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
    say("Approve the login in your wallet. It is free.", true);
    locker = await Locker.open(await core, { ...network, rpc: $("rpc").value.trim() });
    await showMine();
    Motion.wall($("lockers").children);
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
      step === "sign",
    );
  const saveList = () => locker.save(steps("Saving the list to your wallet"));
  $("save-list").onclick = () =>
    during("Saving the list…", async () => {
      await saveList();
      say(null);
      await showMine();
    });

  // --- uploading ---------------------------------------------------------

  let chosenFiles = null; // read, and waiting for a decision

  const pills = (id, days, chosen) =>
    $(id).append(
      ...days.map((n) => {
        const input = el("input", { type: "radio", name: id, value: n });
        input.checked = n === chosen;
        return el("label", { class: "pill" }, input, el("span", {}, n === 1 ? "1 day" : `${n} days`));
      }),
    );
  pills("days", [1, 7, 30, 90, LONGEST], 30);
  pills("keep-days", [30, 90, LONGEST], 90);
  const picked = (name) => document.querySelector(`input[name="${name}"]:checked`).value;
  const network = () => ({ ...NETWORKS[$("network").value], rpc: $("rpc").value.trim() });

  const cancelPlan = () => {
    chosenFiles = null;
    $("plan").hidden = true;
    $("drop").hidden = false;
  };
  $("plan-cancel").onclick = cancelPlan;

  let asked = 0;
  /** Shows what the choices cost. The price comes from the network, not from here. */
  const showPrices = async () => {
    const turn = ++asked;
    const files = chosenFiles;
    const days = Number(picked("days"));
    for (const id of ["price-sleep", "price-delete"]) $(id).textContent = "…";
    try {
      const { rpc, ...where } = network();
      const [sleep, gone] = await Promise.all(
        [false, true].map(async (temporary) => priceOf(await core, where, rpc, files, { days, temporary })),
      );
      if (turn !== asked) return;
      $("price-sleep").textContent = `${sleep.cost.toFixed(4)} XLM`;
      $("price-delete").textContent = `${gone.cost.toFixed(4)} XLM`;
    } catch (e) {
      if (turn !== asked) return;
      for (const id of ["price-sleep", "price-delete"]) $(id).textContent = "no price";
      complain(e);
    }
  };
  $("days").onchange = showPrices;

  const showElsewhere = async () => {
    $("elsewhere").textContent = "";
    const { rpc, ...where } = network();
    const open = await openLockers(await core, where, rpc).catch(() => null);
    if (open === null) return;
    $("elsewhere").textContent = open
      ? `Bigger files are cheaper in lockers. ${open} public ones are open, for now only with the sfs command.`
      : "Bigger files would be cheaper in public lockers, but nobody has opened one on this network yet.";
  };

  /** Reads files and asks how they should be kept. */
  const upload = (list) =>
    during("Reading the files…", async () => {
      $("done").hidden = true;
      if (!NETWORKS[$("network").value]?.shelf) {
        throw new Error("uploads only work on Testnet for now. Choose it under Network");
      }
      if (!list.length) throw new Error("there is nothing in there");
      if (list.reduce((n, { file }) => n + file.size, 0) > 4e6) {
        throw new Error("that is too much. At most 64 KB fit after compression. Use the sfs command for bigger files");
      }
      const files = await Promise.all(
        list.map(async ({ path, file }) => ({ path, bytes: new Uint8Array(await file.arrayBuffer()) })),
      ).catch(() => {
        throw new Error("your browser could not read that. Was the file moved or deleted?");
      });
      const { size: locked } = checkFiles(await core, files);
      chosenFiles = files;
      const what = files.length === 1 ? files[0].path : `${files.length} files`;
      $("plan-title").textContent = `${what}, ${size(locked)} once locked`;
      $("drop").hidden = true;
      $("plan").hidden = false;
      Motion.appear($("plan"));
      showPrices();
      showElsewhere();
    });

  $("plan").onsubmit = (event) => {
    event.preventDefault();
    during("Getting ready…", async () => {
      const files = chosenFiles;
      const choice = { days: Number(picked("days")), temporary: picked("end") === "delete" };
      if (!locker) await login();
      const { entry, hash } = await locker.store(files, choice, steps("Storing"));
      try {
        localStorage.setItem(`sfs:tx:${entry.id}`, hash);
      } catch {
        // Then the link to it is only here until the page is closed.
      }
      const time = choice.days === 1 ? "1 day" : `${choice.days} days`;
      $("done-title").textContent =
        files.length === 1 ? `${files[0].path} is stored for ${time}` : `${files.length} files are stored for ${time}`;
      $("done-link").value = address(locker.link(entry));
      const { explorer } = locker.network;
      $("done-expert").hidden = !explorer;
      if (explorer) $("done-expert").href = `${explorer}/tx/${hash}`;
      cancelPlan();
      $("done").hidden = false;
      Motion.appear($("done"));
      say("Stored. Updating your files…");
      await showMine(true);
      say(null);
    });
  };

  /** Asks for how long, and pays for it. */
  const askLonger = (entry, title) => {
    const dialog = $("keep");
    $("keep-title").textContent = title;
    dialog.returnValue = "";
    dialog.onclose = () => {
      if (dialog.returnValue !== "pay") return;
      during("Adding time…", async () => {
        await locker.keep(entry, Number(picked("keep-days")), steps("Adding time"));
        await showMine();
        if (opened) await open([locker.item(entry)], locker.reader, entry);
        say(null);
      });
    };
    dialog.showModal();
    Motion.appear(dialog);
  };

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
    try {
      upload((await Promise.all(entries.map((e) => unfold(e)))).flat());
    } catch {
      complain(new Error("your browser could not read that folder"));
    }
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
    cancelPlan();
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

  /** `entry` is there if the visitor stored this. */
  async function open(items, reader, entry) {
    const results = [];
    for (const item of items) results.push(await reader.open(item));
    opened = {
      entry,
      link: entry && locker.link(entry),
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
    $("copy").hidden = $("longer").hidden = !entry;
    showExpert(items[0]);
    Motion.appear($("view"));
    scrollTo(0, 0);
    tab = "show";
    show((pages[0] ?? opened.files[0]).path);
  }

  /** Links to the transaction that stored this, if it was sent from here, or else to
   * the contract that it is in. */
  function showExpert({ contract, id }) {
    const { explorer } = NETWORKS[$("network").value] ?? {};
    $("expert").hidden = !explorer;
    if (!explorer) return;
    let hash = null;
    try {
      hash = localStorage.getItem(`sfs:tx:${id}`);
    } catch {
      // Then it is the contract.
    }
    $("expert").href = hash ? `${explorer}/tx/${hash}` : `${explorer}/contract/${contract}`;
    $("expert").title = hash ? "The transaction that stored this" : "The contract that this is in";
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
      const time = from.days > 1 ? `${from.days} days` : from.days ? "1 day" : "less than a day";
      add(from.temporary ? "Gets deleted in" : "Goes to sleep in", time);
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
  $("longer").onclick = () => askLonger(opened.entry, "Add time");
  $("copy").onclick = () => copy($("copy"), address(opened.link));

  // --- starting ----------------------------------------------------------

  setTheme(chosen() ?? (system.matches ? "dark" : "light"));
  showNetwork();
  wall([]);
  Motion.wall($("lockers").children);
  core.catch(() => complain(new Error("this browser is too old for SFS. Try a current Chrome, Edge, Firefox or Safari")));
  if (location.hash.startsWith("#sfs")) {
    $("link").value = location.hash.slice(1);
    // Links hold a key. It should not stay in the address bar or the history.
    history.replaceState(null, "", location.pathname);
    $("link").oninput().then(() => $("form").requestSubmit());
  }
}
