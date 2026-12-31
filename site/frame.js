// Shows stored files. They can come from anyone, so nothing in them is ever put
// into this page. They run in a frame that
//
// * has no origin of its own: it cannot see this page, its key, or any storage
// * has a content policy that lets nothing in or out, unless the visitor allows it
//
// A stored page still expects to find its style sheets, scripts and images. They
// are put into the page before it starts, and `helper` below serves what scripts
// ask for later. For that, the page believes it lives at this address, which can
// never exist (RFC 6761).

const HOME = "https://sfs.invalid/";

const TYPES = {
  html: "text/html", htm: "text/html", css: "text/css", js: "text/javascript",
  mjs: "text/javascript", json: "application/json", txt: "text/plain",
  md: "text/plain", csv: "text/plain", xml: "text/xml", toml: "text/plain",
  yaml: "text/plain", yml: "text/plain", rs: "text/plain", py: "text/plain",
  sh: "text/plain", ts: "text/plain", log: "text/plain", png: "image/png",
  jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp",
  avif: "image/avif", svg: "image/svg+xml", ico: "image/x-icon", bmp: "image/bmp",
  mp4: "video/mp4", webm: "video/webm", mp3: "audio/mpeg", wav: "audio/wav",
  ogg: "audio/ogg", woff: "font/woff", woff2: "font/woff2", ttf: "font/ttf",
  otf: "font/otf", wasm: "application/wasm", pdf: "application/pdf",
};

const typeOf = (path) =>
  TYPES[path.split(".").pop().toLowerCase()] ?? "application/octet-stream";

const isText = (path) => /^text\/|json|svg/.test(typeOf(path));

function base64(bytes) {
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(text);
}

const dataUrl = (type, bytes) => `data:${type};base64,${base64(bytes)}`;

function policy(online) {
  const more = online ? " https:" : "";
  return [
    "default-src 'none'",
    `script-src 'unsafe-inline' data: blob:${more}`,
    `style-src 'unsafe-inline' data: blob:${more}`,
    `img-src data: blob:${more}`,
    `media-src data: blob:${more}`,
    `font-src data: blob:${more}`,
    `connect-src data: blob:${more}`,
    "worker-src blob:",
    "form-action 'none'",
    `base-uri ${HOME}`,
  ].join("; ");
}

/** Runs inside the frame, before anything of the page does. */
function helper(files, home, online) {
  const blobs = new Map();
  const find = (url) => {
    let full;
    try {
      full = new URL(url, document.baseURI);
    } catch {
      return null;
    }
    if (!full.href.startsWith(home)) return null;
    const path = decodeURIComponent(full.pathname.slice(1));
    return files[path] ? path : null;
  };
  const blob = (path) => {
    if (!blobs.has(path)) {
      const [type, text] = files[path];
      const bytes = Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
      blobs.set(path, URL.createObjectURL(new Blob([bytes], { type })));
    }
    return blobs.get(path);
  };
  const local = (url) => {
    const path = find(url);
    return path === null ? url : blob(path);
  };

  // No content policy covers WebRTC, so a page could reach any server with it. A
  // nested frame would bring a new copy, so those go before they can run anything.
  // `page` removes the ones that are in the file.
  for (const name of Object.getOwnPropertyNames(window)) {
    if (/^(webkit)?RTC|^WebTransport/.test(name)) delete window[name];
  }
  // Everything used later is taken now, as the page may replace it.
  const nested = "iframe, frame, object, embed";
  const { apply } = Reflect;
  const Observer = MutationObserver;
  const { observe } = Observer.prototype;
  const { remove, attachShadow } = Element.prototype;
  const watch = (root) => {
    const { querySelectorAll } = root;
    const observer = new Observer(() => {
      const all = apply(querySelectorAll, root, [nested]);
      for (let i = 0; i < all.length; i++) apply(remove, all[i], []);
    });
    apply(observe, observer, [root, { childList: true, subtree: true }]);
    return root;
  };
  watch(document);
  Element.prototype.attachShadow = function (options) {
    return watch(apply(attachShadow, this, [options]));
  };
  // Shadow roots written as HTML cannot be watched, so there are none. `page` takes
  // the word out of the file, and this refuses it from scripts, bit by bit or not.
  // `exec` itself, as `test` and `replace` would ask the page's version of it.
  const { slice } = String.prototype;
  const { exec } = RegExp.prototype;
  const word = /shadowrootmode/i;
  const plain = (html) => {
    const text = `${html}`;
    if (apply(exec, word, [text])) throw new TypeError("not available here");
    return text;
  };
  for (const owner of [Element.prototype, ShadowRoot.prototype, Document]) {
    for (const name of Object.getOwnPropertyNames(owner)) {
      if (!/HTMLUnsafe$/.test(name)) continue;
      const real = owner[name];
      if (/^(set|parse)HTMLUnsafe$/.test(name)) {
        owner[name] = function (html) {
          return apply(real, this, [plain(html)]);
        };
      } else {
        delete owner[name];
      }
    }
  }
  let tail = "";
  for (const name of ["write", "writeln"]) {
    const real = Document.prototype[name];
    Document.prototype[name] = function (...parts) {
      let html = "";
      for (let i = 0; i < parts.length; i++) html += parts[i];
      tail = apply(slice, plain(tail + html), [-20]);
      apply(real, this, [html]);
    };
  }

  const realFetch = window.fetch;
  window.fetch = (input, options) => {
    const url = input instanceof Request ? input.url : String(input);
    const path = find(url);
    if (path !== null) return realFetch(blob(path));
    if (new URL(url, document.baseURI).href.startsWith(home)) {
      return Promise.resolve(new Response("not stored", { status: 404 }));
    }
    return online
      ? realFetch(input, options)
      : Promise.reject(new TypeError("this page has no internet access"));
  };
  const realOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url, ...rest) {
    return realOpen.call(this, method, local(String(url)), ...rest);
  };
  // Images and the like that scripts add later.
  for (const type of [HTMLImageElement, HTMLMediaElement, HTMLSourceElement, HTMLScriptElement]) {
    const src = Object.getOwnPropertyDescriptor(type.prototype, "src");
    Object.defineProperty(type.prototype, "src", {
      ...src,
      set(url) {
        src.set.call(this, local(String(url)));
      },
    });
  }
  // Without an origin there is no storage, and touching it is an error that stops
  // many pages. They get one that forgets.
  const memory = () => {
    const kept = new Map();
    return {
      getItem: (k) => kept.get(String(k)) ?? null,
      setItem: (k, v) => void kept.set(String(k), String(v)),
      removeItem: (k) => void kept.delete(String(k)),
      clear: () => kept.clear(),
      key: (i) => [...kept.keys()][i] ?? null,
      get length() {
        return kept.size;
      },
    };
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    Object.defineProperty(window, name, { value: memory() });
  }
  Object.defineProperty(document, "cookie", { get: () => "", set: () => {} });

  addEventListener("click", (event) => {
    const link = event.target.closest?.("a[href], area[href]");
    if (!link || event.defaultPrevented) return;
    const href = link.getAttribute("href");
    if (/^(javascript|data|blob):/i.test(href)) return;
    event.preventDefault();
    const to = new URL(href, document.baseURI);
    const here = new URL(document.baseURI);
    if (href.startsWith("#") || (to.pathname === here.pathname && to.hash)) {
      document.getElementById(decodeURIComponent(to.hash.slice(1)))?.scrollIntoView();
    } else if (to.href.startsWith(home)) {
      const path = decodeURIComponent(to.pathname.slice(1));
      parent.postMessage({ sfs: "open", path, hash: to.hash }, "*");
    } else {
      parent.postMessage({ sfs: "leave", url: to.href }, "*");
    }
  });
  addEventListener("submit", (event) => event.preventDefault());
}

class Site {
  constructor(files) {
    // `/logo.png` means the top folder of what was stored, not of the owner's
    // whole collection.
    const tops = new Set(files.map((f) => (f.path.includes("/") ? f.path.split("/")[0] : "")));
    const [top] = tops;
    this.top = tops.size === 1 && top ? `${top}/` : "";
    this.files = new Map(files.map((f) => [f.path.slice(this.top.length), f.bytes]));
  }

  inner(path) {
    return path.slice(this.top.length);
  }

  /** The stored file that `url` means when `from` uses it, or null. */
  find(url, from) {
    let full;
    try {
      full = new URL(url, HOME + from);
    } catch {
      return null;
    }
    if (!full.href.startsWith(HOME)) return null;
    const path = decodeURIComponent(full.pathname.slice(1));
    for (const name of [path, `${path}index.html`, `${path}/index.html`]) {
      if (this.files.has(name)) return name;
    }
    return null;
  }

  text(path) {
    return new TextDecoder().decode(this.files.get(path));
  }

  data(path) {
    return dataUrl(typeOf(path), this.files.get(path));
  }

  css(text, from, depth = 0) {
    const url = /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)"'\s]*))\s*\)/g;
    const sheet = /@import\s+(?:url\(\s*)?["']?([^"')\s;]+)["']?\s*\)?([^;]*);/g;
    return text
      .replace(sheet, (whole, href, media) => {
        const path = this.find(href, from);
        if (path === null || depth > 5) return whole;
        const inner = this.css(this.text(path), path, depth + 1);
        return media.trim() ? `@media ${media.trim()} {${inner}}` : inner;
      })
      .replace(url, (whole, a, b, c) => {
        const path = this.find(a ?? b ?? c, from);
        return path === null ? whole : `url("${this.data(path)}")`;
      });
  }

  /** Modules import by relative address, which data: addresses do not have. */
  js(text, from) {
    const imports = /(\bfrom\s*|\bimport\s*\(?\s*)(["'])(\.{0,2}\/[^"']+)\2/g;
    return text.replace(imports, (whole, before, quote, href) => {
      const path = this.find(href, from);
      return path === null ? whole : `${before}${quote}${HOME}${path}${quote}`;
    });
  }

  page(path, online) {
    const doc = new DOMParser().parseFromString(this.text(path), "text/html");
    const all = (selector) => [...doc.querySelectorAll(selector)];
    const found = (el, name) => {
      const url = el.getAttribute(name);
      return url === null ? null : this.find(url, path);
    };
    for (const el of all("base, meta[http-equiv], iframe, frame, object, embed, template[shadowrootmode]")) {
      el.remove();
    }

    for (const el of all("link[href]")) {
      const target = found(el, "href");
      if (target === null) continue;
      if (el.relList.contains("stylesheet")) {
        const style = doc.createElement("style");
        if (el.media) style.media = el.media;
        style.textContent = this.css(this.text(target), target);
        el.replaceWith(style);
      } else if (el.relList.contains("icon")) {
        el.setAttribute("href", this.data(target));
      } else {
        el.remove();
      }
    }
    for (const el of all("style")) el.textContent = this.css(el.textContent, path);
    for (const el of all("[style*='url(']")) {
      el.setAttribute("style", this.css(el.getAttribute("style"), path));
    }

    let modules = false;
    for (const el of all("script")) {
      const target = found(el, "src");
      const module = el.type === "module";
      modules ||= module;
      if (target !== null) {
        el.textContent = this.text(target);
        el.removeAttribute("src");
        // An inline script cannot wait for the page. At the end it need not.
        if (el.defer && !module) doc.body.append(el);
      }
      if (module) el.textContent = this.js(el.textContent, target ?? path);
      // Must not end the element it is in.
      if (!el.src) el.textContent = el.textContent.replace(/<\/(script)/gi, "<\\/$1");
    }

    for (const el of all("[src], [poster], [srcset], image, use")) {
      if (el.localName === "script") continue;
      for (const name of ["src", "poster", "href", "xlink:href"]) {
        const target = found(el, name);
        if (target !== null) el.setAttribute(name, this.data(target));
      }
      if (el.hasAttribute("srcset")) {
        const set = el.getAttribute("srcset").split(",").map((entry) => {
          const [url, ...size] = entry.trim().split(/\s+/);
          const target = this.find(url, path);
          return [target === null ? url : this.data(target), ...size].join(" ");
        });
        el.setAttribute("srcset", set.join(", "));
      }
    }

    const head = [];
    const add = (name, attributes, text = "") => {
      const el = doc.createElement(name);
      for (const [k, v] of Object.entries(attributes)) el.setAttribute(k, v);
      el.textContent = text;
      head.push(el);
    };
    add("meta", { charset: "utf-8" });
    add("meta", { "http-equiv": "Content-Security-Policy", content: policy(online) });
    add("meta", { name: "referrer", content: "no-referrer" });
    add("base", { href: HOME + path });
    const table = {};
    for (const [name, bytes] of this.files) table[name] = [typeOf(name), base64(bytes)];
    const json = JSON.stringify(table).replaceAll("<", "\\u003c");
    add("script", {}, "/*HELPER*/");
    if (modules) {
      const imports = {};
      for (const name of this.files.keys()) {
        if (typeOf(name) !== "text/javascript") continue;
        const code = new TextEncoder().encode(this.js(this.text(name), name));
        imports[HOME + name] = dataUrl("text/javascript", code);
      }
      add("script", { type: "importmap" }, JSON.stringify({ imports }));
    }
    doc.head.prepend(...head);
    // See `helper`, which is the one place that may say this word.
    const html = doc.documentElement.outerHTML.replace(/shadowrootmode/gi, "hidden");
    return `<!doctype html>${html.replace("/*HELPER*/", () => `(${helper})(${json}, ${JSON.stringify(HOME)}, ${online});`)}`;
  }

  /** A bare page around a picture, sound or film. */
  media(path, dark) {
    const type = typeOf(path);
    const kind = { image: "img", video: "video controls", audio: "audio controls" }[type.split("/")[0]];
    if (!kind) return null;
    return `<!doctype html><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy(false)}">
<style>html,body{height:100%;margin:0}body{display:grid;place-items:center;background:${dark ? "#1c1b17" : "#f4f4f1"}}
img,video{max-width:100%;max-height:100%}</style>
<${kind} src="${this.data(path)}" alt="">`;
  }

  /** What to put into the frame, or null if this can only be downloaded. */
  show(fullPath, online, dark) {
    const path = this.inner(fullPath);
    if (typeOf(path) === "text/html") return this.page(path, online);
    return this.media(path, dark);
  }
}

function newFrame(content) {
  const frame = document.createElement("iframe");
  // Never add allow-same-origin: that would hand the page this origin.
  frame.setAttribute("sandbox", "allow-scripts");
  frame.referrerPolicy = "no-referrer";
  frame.title = "The stored file";
  frame.srcdoc = content;
  return frame;
}
