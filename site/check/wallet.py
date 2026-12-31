"""Logging in and uploading, in a real browser, against the local network.

    wallet.py <url> <folder for screenshots> [<earlier site> <its deals> <its shelf>]

With the address of an earlier version of the site and the contracts of that time, it
also checks that files stored back then are still there.

Needs what browser.py needs, `cryptography`, and a site that was built with the
settings of scripts/devnet.sh loaded. A stand-in answers in place of the Freighter
extension: same messages, real signatures, no windows to click."""
import base64, hashlib, os, pathlib, subprocess, sys, tempfile
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from playwright.sync_api import sync_playwright

url, shots = sys.argv[1], pathlib.Path(sys.argv[2])
pages = pathlib.Path(__file__).parent / "pages/hello"
LOCAL = "Standalone Network ; February 2017"
bad = 0


def ok(name, good, extra=""):
    global bad
    bad += not good
    print(("PASS " if good else "FAIL ") + name, extra)


class Wallet:
    def __init__(self, seed=None, network=LOCAL):
        self.seed = seed or os.urandom(32)
        self.key = Ed25519PrivateKey.from_private_bytes(self.seed)
        self.public = self.key.public_key().public_bytes_raw()
        self.network, self.refuse, self.silent, self.signed = network, set(), set(), []
        raw = bytes([6 << 3]) + self.public
        crc = 0
        for byte in raw:
            crc ^= byte << 8
            for _ in range(8):
                crc = (crc << 1 ^ 0x1021 if crc & 0x8000 else crc << 1) & 0xFFFF
        self.address = base64.b32encode(raw + crc.to_bytes(2, "little")).decode()

    def answer(self, ask):
        kind = ask["type"]
        if kind in self.silent:
            return {"messagedId": "never"}
        if kind in self.refuse:
            return {"apiError": {"code": -4, "message": "The user rejected this request."}}
        if kind == "REQUEST_CONNECTION_STATUS":
            return {"isConnected": True}
        if kind == "REQUEST_ACCESS":
            return {"publicKey": self.address}
        if kind == "REQUEST_NETWORK_DETAILS":
            return {"networkDetails": {"network": "X", "networkPassphrase": self.network}}
        if kind == "SUBMIT_BLOB":
            digest = hashlib.sha256(b"Stellar Signed Message:\n" + ask["blob"].encode()).digest()
            return {"signedBlob": base64.b64encode(self.key.sign(digest)).decode(), "signerAddress": self.address}
        if kind == "SUBMIT_TRANSACTION":
            xdr = base64.b64decode(ask["transactionXdr"])
            self.signed.append(xdr)
            tx = xdr[4:-4]
            digest = hashlib.sha256(hashlib.sha256(ask["networkPassphrase"].encode()).digest() + xdr[:4] + tx).digest()
            n = lambda i: i.to_bytes(4, "big")
            out = xdr[:-4] + n(1) + self.public[-4:] + n(64) + self.key.sign(digest)
            return {"signedTransaction": base64.b64encode(out).decode(), "signerAddress": self.address}
        raise ValueError(kind)


EXTENSION = """addEventListener("message", async ({ source, data }) => {
  if (source !== window || data?.source !== "FREIGHTER_EXTERNAL_MSG_REQUEST") return;
  const answer = await window.standIn(data);
  postMessage({ source: "FREIGHTER_EXTERNAL_MSG_RESPONSE", messagedId: data.messageId, ...answer }, "*");
});"""

with sync_playwright() as p:
    b = p.chromium.launch(executable_path=os.environ.get("CHROMIUM", "/usr/bin/chromium"))

    def visit(wallet=None, **kw):
        c = b.new_context(viewport=kw.pop("viewport", {"width": 1280, "height": 860}), **kw)
        pg = c.new_page()
        pg.log = []
        pg.on("pageerror", lambda e: pg.log.append(str(e)))
        if wallet:
            pg.expose_function("standIn", wallet.answer)
            pg.add_init_script(f"if (window === top) {{ {EXTENSION} }}")
        pg.goto(url)
        pg.click("#where summary")
        pg.select_option("#network", "local")
        pg.click("#where summary")
        return pg

    def idle(pg):
        pg.wait_for_selector("#wallet:enabled", state="attached", timeout=60000)
        pg.wait_for_timeout(100)

    def login(pg):
        pg.click("#wallet")
        idle(pg)

    def choose(pg, *files):
        pg.set_input_files("#picker", [str(f) for f in files])
        idle(pg)

    def upload(pg, *files, days=30, end="sleep"):
        choose(pg, *files)
        if not pg.is_visible("#plan"):
            return
        pg.click(f"#days label:has(input[value='{days}'])")
        pg.click(f"#ends label:has(input[value={end}])")
        pg.click("#store")
        idle(pg)

    def price(pg, end):
        pg.wait_for_selector(f"#price-{end}:has-text('XLM')", timeout=20000)
        return float(pg.inner_text(f"#price-{end}").split()[0])

    trouble = lambda pg: pg.inner_text("#trouble") if pg.is_visible("#trouble") else ""
    doors = lambda pg: pg.locator("#lockers button")
    hello = sorted(f for f in pages.iterdir())

    pg = visit()
    pg.click("#wallet"); idle(pg)
    ok("no wallet: says where to get one", "Freighter" in trouble(pg), trouble(pg))

    w = Wallet(network="Test SDF Network ; September 2015")
    pg = visit(w); login(pg)
    ok("wrong network is named", "another network" in trouble(pg) and not pg.is_visible("#mine"), trouble(pg))

    w = Wallet(); w.refuse = {"SUBMIT_BLOB"}
    pg = visit(w); login(pg)
    ok("refused login", "said no" in trouble(pg) and not pg.is_visible("#mine"), trouble(pg))
    pg.evaluate("NETWORKS.local.explorer = 'https://stellar.expert/explorer/testnet'")
    w.refuse = set(); login(pg)
    ok("login", pg.is_visible("#mine") and w.address[:4] in pg.inner_text("#wallet") and "Nothing here" in pg.inner_text("#mine"))
    pg.screenshot(path=shots / "wallet-empty.png")

    guest = visit(); choose(guest, *hello)
    short = {}
    for days in (7, 90):
        guest.click(f"#days label:has(input[value='{days}'])"); guest.wait_for_timeout(100)
        short[days] = price(guest, "sleep"), price(guest, "delete")
    ok("prices without a wallet, deleting is cheaper, longer costs more", short[7][1] < short[7][0] < short[90][0] and short[7][1] < short[90][1] < short[90][0], short)
    guest.screenshot(path=shots / "plan-light.png")
    guest.click("#plan-cancel"); ok("cancel goes back", guest.is_visible("#upload") and not guest.is_visible("#plan"))

    upload(pg, *hello)
    ok("no XLM: offers some, keeps the choice", "no XLM" in trouble(pg) and pg.is_visible("#trouble button:has-text('free')") and pg.is_visible("#plan"), trouble(pg))
    pg.click("#trouble button:has-text('free')"); idle(pg)
    ok("free XLM", "has test XLM" in pg.inner_text("#status"))

    w.refuse = {"SUBMIT_TRANSACTION"}; pg.click("#store"); idle(pg)
    ok("refused payment stores nothing", "said no" in trouble(pg) and doors(pg).count() == 0 and not pg.is_visible("#done"), trouble(pg))
    w.refuse, w.silent = set(), {"SUBMIT_TRANSACTION"}; pg.click("#store"); pg.click("#stop", timeout=20000); idle(pg)
    ok("closed wallet window: can be cancelled", "ancelled" in trouble(pg) and pg.is_visible("#plan"), trouble(pg))
    w.silent = set()
    pg.click("#store"); idle(pg)
    ok("upload", pg.is_visible("#done") and doors(pg).count() == 1 and not trouble(pg), trouble(pg) or pg.inner_text("#done-title"))
    ok("one signature, list saved", len(w.signed) == 1 and not pg.is_visible("#save-list"), len(w.signed))
    href = pg.get_attribute("#done-expert", "href")
    ok("links to the transaction", href.startswith("https://stellar.expert/explorer/testnet/tx/") and len(href.split("/")[-1]) == 64)
    ok("only noise leaves the browser", not any(t in x for x in w.signed for t in (b"index.html", b"Stellar", b"logo")))
    pg.screenshot(path=shots / "wallet-uploaded.png")
    link = pg.input_value("#done-link")

    other = b.new_page(); other.goto(link); other.wait_for_selector("#view:not([hidden])", timeout=20000); other.wait_for_timeout(500)
    frame = other.query_selector("#screen iframe").content_frame(); frame.click("#tap")
    ok("somebody else opens the link", frame.inner_text("#n") == "1" and frame.evaluate("document.images[0].naturalWidth") == 64)
    ok("and gets no link to copy, nor a wallet", not other.is_visible("#copy"))

    with tempfile.TemporaryDirectory() as t:
        t = pathlib.Path(t)
        note = t / "note.txt"; note.write_text("my secret note")
        pg3 = visit(w); login(pg3)
        ok("another computer: the files are back", doors(pg3).count() == 1 and "5 files" in pg3.inner_text("#lockers"), pg3.inner_text("#lockers").replace("\n", " | "))
        upload(pg3, note, days=7, end="delete")
        ok("deleted at the end", doors(pg3).count() == 2 and "deleted in 6 days" in pg3.inner_text("#lockers") or "deleted in 7 days" in pg3.inner_text("#lockers"), pg3.inner_text("#lockers").replace("\n", " | "))
        pg3.reload(); pg3.click("#where summary"); pg3.select_option("#network", "local"); pg3.evaluate("localStorage.clear()"); login(pg3)
        ok("the list on chain has both kinds", doors(pg3).count() == 2 and "deleted in" in doors(pg3).first.inner_text() and "left" in doors(pg3).last.inner_text())
        doors(pg3).first.click(); idle(pg3)
        ok("newest first, opens", "my secret note" in pg3.inner_text("#screen") and pg3.is_visible("#copy"))
        ok("says when it is deleted", "Gets deleted in" in pg3.inner_text("#facts"))
        pg3.click("#longer"); pg3.screenshot(path=shots / "keep.png"); pg3.click("#keep button[value=pay]"); pg3.wait_for_timeout(300); idle(pg3)
        ok("time added", any(f"{d} days" in pg3.inner_text("#facts") for d in (89, 90)) and not trouble(pg3), trouble(pg3) or pg3.inner_text("#facts").replace("\n", " | ")[:200])
        pg3.click("#back"); ok("close goes back to my files", doors(pg3).count() == 2 and pg3.is_visible("#mine"))
        pg3.click("#wallet"); pg3.wait_for_timeout(200)
        ok("log out hides everything", not pg3.is_visible("#mine") and doors(pg3).count() == 0)
        kept = pg3.evaluate("JSON.stringify(localStorage)")
        ok("nothing readable stays in the browser", w.address in kept and "note" not in kept)

        big = t / "big.bin"; big.write_bytes(os.urandom(70000)); before = len(w.signed); login(pg3); upload(pg3, big)
        ok("too big is refused before paying", "KB" in trouble(pg3) and not pg3.is_visible("#plan") and len(w.signed) == before, trouble(pg3))
        odd = t / "a:b.txt"; odd.write_text("x"); upload(pg3, odd)
        ok("bad name is refused before paying", "rename" in trouble(pg3).lower() and len(w.signed) == before, trouble(pg3))
        full = t / "full.bin"; full.write_bytes(os.urandom(65000)); upload(pg3, full)
        ok("the largest size works", pg3.is_visible("#done") and not trouble(pg3), trouble(pg3) or pg3.inner_text("#done-title"))

        pg3.evaluate("Object.assign(NETWORKS.local, {rpc: 'http://127.0.0.1:9/'})")
        lost = visit(w); lost.click("#where summary"); lost.fill("#rpc", "http://127.0.0.1:9/"); choose(lost, note); lost.wait_for_selector("#trouble:not([hidden])", timeout=20000)
        ok("no server: says so", "o answer" in trouble(lost) and lost.is_enabled("#store"), trouble(lost))

        # An account whose list was made by the command line client.
        cli = Wallet(); secret = bytes([18 << 3]) + cli.seed; crc = 0
        for byte in secret:
            crc ^= byte << 8
            for _ in range(8): crc = (crc << 1 ^ 0x1021 if crc & 0x8000 else crc << 1) & 0xFFFF
        (t / "key").write_text(base64.b32encode(secret + crc.to_bytes(2, "little")).decode()); (t / "key").chmod(0o600)
        sfs = lambda *a: subprocess.run([pathlib.Path(__file__).parents[2] / "target/debug/sfs", "--home", t / "home", *a], capture_output=True, text=True)
        r = sfs("init", "--secret-file", t / "key"); assert r.returncode == 0, r.stderr
        import urllib.request; urllib.request.urlopen(f"{os.environ['SFS_FRIENDBOT']}?addr={cli.address}").read()
        r = sfs("put", note, "--on", "chain"); assert r.returncode == 0, r.stderr; r = sfs("push", "--on", "chain"); assert r.returncode == 0, r.stderr
        pg4 = visit(cli); login(pg4); upload(pg4, note)
        ok("a list of the sfs command is left alone", "sfs command" in pg4.inner_text("#mine-note") and "left" in pg4.inner_text("#lockers") and len(cli.signed) == 1 and doors(pg4).count() == 1)
        r = sfs("pull", "--force"); ok("and still loads there", "with 1 files" in r.stdout, r.stdout + r.stderr)

    if len(sys.argv) > 3:
        site, deals, shelf = sys.argv[3:6]; o = Wallet()
        import urllib.request; urllib.request.urlopen(f"{os.environ['SFS_FRIENDBOT']}?addr={o.address}").read()
        was = f"{{deals: '{deals}', shelf: '{shelf}'}}"
        old = visit(o); old.goto(site); old.click("#where summary"); old.select_option("#network", "local"); old.evaluate(f"Object.assign(NETWORKS.local, {was})")
        login(old); old.set_input_files("#picker", [str(f) for f in hello]); idle(old)
        ok("stored with the earlier site", doors(old).count() == 1 and len(o.signed) == 2, trouble(old))
        now = visit(o); now.evaluate(f"NETWORKS.local.older = [{was}]"); login(now)
        ok("still there in this one", doors(now).count() == 1 and "5 files" in now.inner_text("#lockers"), trouble(now))
        doors(now).first.click(); idle(now); now.wait_for_timeout(400)
        ok("and opens", "lives on Stellar" in now.query_selector("#screen iframe").content_frame().inner_text("body")); now.click("#back")
        upload(now, pages / "app.js"); now.reload(); now.evaluate("localStorage.clear()"); now.click("#where summary"); now.select_option("#network", "local"); now.evaluate(f"NETWORKS.local.older = [{was}]"); login(now)
        ok("old and new next to each other", doors(now).count() == 2 and "days left" in doors(now).last.inner_text(), now.inner_text("#lockers").replace("\n", " | "))

    for theme in ("light", "dark"):
        d = visit(w, color_scheme=theme); login(d); ok(f"{theme} follows the system", d.evaluate("document.documentElement.dataset.theme") == theme)
        d.screenshot(path=shots / f"mine-{theme}.png"); doors(d).last.click(); idle(d); d.wait_for_timeout(500); d.screenshot(path=shots / f"view-{theme}.png")
        d.click("#wallet"); d.wait_for_timeout(200); d.screenshot(path=shots / f"start-{theme}.png")
        m = visit(w, color_scheme=theme, viewport={"width": 390, "height": 800}, device_scale_factor=2, is_mobile=True, has_touch=True); m.screenshot(path=shots / f"m-start-{theme}.png", full_page=True); login(m)
        fits = m.evaluate("document.documentElement.scrollWidth") <= 390; ok(f"phone fits, {theme}", fits); m.screenshot(path=shots / f"m-mine-{theme}.png", full_page=True)
        choose(m, *hello); price(m, "delete"); ok(f"phone fits the choice, {theme}", m.evaluate("document.documentElement.scrollWidth") <= 390); m.screenshot(path=shots / f"m-plan-{theme}.png", full_page=True)
    d.click("#theme"); d.reload(); ok("the choice of theme stays", d.evaluate("document.documentElement.dataset.theme") == "light")
    ok("no script errors", not (pg.log + pg3.log + pg4.log + d.log), pg.log + pg3.log + pg4.log + d.log)
    b.close()
print("FAILED:" if bad else "all passed", bad or "")
