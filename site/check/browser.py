"""The site in a real browser, against the local network (scripts/devnet.sh).

    browser.py <url> <folder for screenshots> <folder with links> [basic|hostile|phone ...]

Needs playwright for Python and Chromium ($CHROMIUM, default /usr/bin/chromium).
The folder with links holds what `sfs share` printed for site/check/pages/hello,
site/check/pages/gallery and site/check/hostile:

    sfs share hello >links/hello.link 2>links/hello.parts

The hostile pages try to read the site and to reach servers that run here."""
import os, sys, threading, socket, http.server, json, pathlib
from playwright.sync_api import sync_playwright
url, shots, links = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
parts = sys.argv[4:] or ["basic", "hostile", "phone"]
hits = []; bad = 0
class Sink(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        hits.append(self.path); self.send_response(200); self.send_header("Access-Control-Allow-Origin", "*"); self.end_headers(); self.wfile.write(b"x")
    do_POST = do_GET
    def log_message(self, *a): pass
def ok(name, good, extra=""):
    global bad; bad += not good
    print(("PASS " if good else "FAIL ") + name, extra)
def link(n): return (links / f"{n}.link").read_text().split()[0]
def by_hand(n):
    d = dict(l.split() for l in (links / f"{n}.parts").read_text().splitlines() if l[:4] in ("cont", "file", "key "))
    return d["contract"], d["file"], d["key"]
with sync_playwright() as p:
    b = p.chromium.launch(executable_path=os.environ.get("CHROMIUM", "/usr/bin/chromium"))
    def fresh(**kw):
        c = b.new_context(**kw); pg = c.new_page(); pg.log = []
        pg.on("console", lambda m: pg.log.append(f"{m.type}: {m.text[:300]}")); pg.on("pageerror", lambda e: pg.log.append(f"pageerror: {e}"))
        def sink(r): hits.append(r.request.url); r.fulfill(status=200, body="window.x=1", headers={"access-control-allow-origin": "*"})
        c.route("https://sink.test/**", sink)
        pg.goto(url); pg.click("#where summary"); pg.select_option("#network", "local"); return pg
    def paste(pg, n):
        pg.fill("#link", link(n)); pg.wait_for_timeout(150); pg.click("#go"); pg.wait_for_selector("#view:not([hidden]), #trouble:not([hidden])", timeout=20000)
    def inner(pg): return pg.query_selector("#screen iframe").content_frame()
    def width(pg): return pg.evaluate("[document.documentElement.scrollWidth, innerWidth]")
    if "basic" in parts:
        pg = fresh(viewport={"width": 1280, "height": 800}); pg.screenshot(path=shots / "start.png")
        paste(pg, "hello"); pg.wait_for_timeout(600); f = inner(pg)
        ok("page shows", "This page lives on Stellar" in f.inner_text("body"))
        ok("css applied", f.evaluate("getComputedStyle(document.getElementById('tap')).backgroundColor") == "rgb(253, 218, 36)")
        f.click("#tap"); f.click("#tap"); ok("button counts", f.inner_text("#n") == "2")
        ok("png shows", f.evaluate("document.images[0].complete && document.images[0].naturalWidth") > 0)
        ok("link and key cleared", pg.input_value("#link") == "" and pg.input_value("#filekey") == "")
        pg.screenshot(path=shots / "hello.png")
        f.click("text=How it works"); pg.wait_for_timeout(500); ok("second page opens", "Three things open it" in inner(pg).inner_text("body"))
        inner(pg).click("text=Back"); pg.wait_for_timeout(500); ok("and back", "lives on Stellar" in inner(pg).inner_text("body"))
        pg.click("#files button:has-text('logo.png')"); pg.wait_for_timeout(300)
        ok("png by itself", inner(pg).evaluate("document.images[0].naturalWidth") > 0); pg.screenshot(path=shots / "png.png")
        pg.click("#files button:has-text('app.js')"); ok("js file as text", "addEventListener" in pg.inner_text("#screen"))
        pg.click("#tab-noise"); ok("noise tab", len(pg.inner_text("#screen")) > 500); pg.screenshot(path=shots / "noise.png")
        with pg.expect_download() as d: pg.click("#save")
        ok("download", d.value.suggested_filename == "app.js", d.value.suggested_filename)
        print("console:", pg.log)
        pg = fresh(viewport={"width": 1280, "height": 800}); paste(pg, "gallery"); pg.wait_for_timeout(1200)
        ok("lockers: page and picture", inner(pg).evaluate("document.images[0].naturalWidth") == 1400); print("  facts:", pg.inner_text("#facts").replace("\n", " | ")); pg.screenshot(path=shots / "gallery.png"); print("console:", pg.log)
        for name, edit in {"by hand": lambda c, i, k: (c, i, k), "wrong key": lambda c, i, k: (c, i, ("0" if k[0] != "0" else "1") + k[1:]), "wrong id": lambda c, i, k: (c, "ab" * 32, k), "bad contract": lambda c, i, k: ("Cxx", i, k)}.items():
            pg = fresh(); c, i, k = edit(*by_hand("hello")); pg.click("#parts summary"); pg.fill("#contract", c); pg.fill("#fileid", i); pg.fill("#filekey", k); pg.click("#go")
            pg.wait_for_selector("#view:not([hidden]), #trouble:not([hidden])"); opened = pg.is_visible("#view")
            ok(name, opened == (name == "by hand"), "" if opened else pg.inner_text("#trouble"))
        pg = b.new_context().new_page(); pg.goto(url + "/#" + link("hello")); pg.wait_for_selector("#view:not([hidden])", timeout=15000); ok("opens from #link, key leaves the address bar", "#" not in pg.url)
    if "hostile" in parts:
        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 9999), Sink); threading.Thread(target=srv.serve_forever, daemon=True).start()
        u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.bind(("127.0.0.1", 9998)); u.settimeout(.1)
        def udp():
            n = 0
            try:
                while u.recv(2048): n += 1
            except TimeoutError: return n
        for online in (False, True):
            pg = fresh(); popups = []; pg.context.on("page", lambda x: popups.append(x.url)); paste(pg, "hostile")
            if online: hits.clear(); pg.click("#online")
            pg.wait_for_timeout(3500); R = inner(pg).evaluate("R"); print(f"--- internet {'on' if online else 'off'}"); print(json.dumps(R, indent=1))
            leaked = [h for h in hits if h.startswith("/")]; web = [h for h in hits if h.startswith("https")]
            got = [k for k, v in R.items() if v.startswith("GOT") and k not in ("webrtc", "beacon", "fetch https")]
            ok("nothing read from the site", not got, got); ok("nothing sent to a plain http address", not leaked, leaked)
            ok("https only when allowed", bool(web) == online, web); n = udp(); ok("no webrtc packets", n == 0, f"{n} packets")
            ok("site still works", pg.is_visible("#files") and pg.title().startswith("SFS") and not popups, popups); hits.clear()
            for f in sorted((pathlib.Path(__file__).parent / "hostile").glob("[nr]*-*.html")):
                pg.click(f"#files button:has-text('{f.name}')"); pg.wait_for_timeout(1100); n = f.name[:-5]; ud = udp()
                fr = [x.url for x in pg.frames[1:]]; ok(n, not ud and not hits and pg.url.startswith(url) and not popups, f"udp={ud} hits={hits} frames={fr}"); hits.clear()
                if not pg.url.startswith(url): pg = fresh(); paste(pg, "hostile")
            print("page errors:", [l for l in pg.log if "pageerror" in l])
    if "phone" in parts:
        for w in (400, 360):
            pg = fresh(viewport={"width": w, "height": 800}, device_scale_factor=2, is_mobile=True, has_touch=True)
            ok(f"start fits {w}", width(pg)[0] <= w, width(pg)); pg.screenshot(path=shots / f"phone{w}-start.png", full_page=True)
            for n in ("hello", "gallery"):
                pg = fresh(viewport={"width": w, "height": 800}, device_scale_factor=2, is_mobile=True, has_touch=True); paste(pg, n); pg.wait_for_timeout(800)
                ok(f"{n} fits {w}", width(pg)[0] <= w, width(pg)); pg.screenshot(path=shots / f"phone{w}-{n}.png")
                a, z = pg.query_selector("#screen").bounding_box(), pg.query_selector("#facts").bounding_box()
                ok(f"{n} comes first and has room {w}", a["height"] >= 500 and a["y"] < 300 and z["y"] >= a["y"] + a["height"], (a, z))
    b.close()
print("FAILED:" if bad else "all passed", bad or "")
