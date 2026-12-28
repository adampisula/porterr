#!/usr/bin/env python3
"""Runs the real server against stand-ins for qBittorrent, the lookups and the library apps.

    cargo build && python3 tests/e2e.py
"""
import hashlib, io, json, os, pathlib, shutil, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request, uuid, zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

ROOT = pathlib.Path(__file__).resolve().parent.parent
TMP = pathlib.Path(tempfile.mkdtemp(prefix="porterr-e2e-"))
DL, LIB = TMP / "dl", TMP / "lib"


def benc(v):
    if isinstance(v, int): return b"i%de" % v
    if isinstance(v, str): v = v.encode()
    if isinstance(v, bytes): return b"%d:%s" % (len(v), v)
    if isinstance(v, list): return b"l" + b"".join(map(benc, v)) + b"e"
    return b"d" + b"".join(benc(k) + benc(v[k]) for k in sorted(v)) + b"e"


def torrent(name, files):
    """Writes the files as if they were downloaded and returns the .torrent and its hash."""
    for path, data in files.items():
        p = DL / name / path if path else DL / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data)
    info = {"name": name, "piece length": 16384, "pieces": b"x" * 20}
    if "" in files: info["length"] = len(files[""])
    else: info["files"] = [{"path": p.split("/"), "length": len(d)} for p, d in files.items()]
    raw = benc(info)
    return benc({"announce": "http://t/", "info": info}), hashlib.sha1(raw).hexdigest()


def epub(title, author):
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w") as z:
        z.writestr("META-INF/container.xml", '<container xmlns="urn:x"><rootfiles><rootfile full-path="o.opf"/></rootfiles></container>')
        z.writestr("o.opf", f'<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>{title}</dc:title><dc:creator>{author}</dc:creator></metadata></package>')
    return b.getvalue()


class Fake(BaseHTTPRequestHandler):
    """qBittorrent, Audiobookshelf, Kavita, Stump, Tandem and ntfy at once."""
    torrents, seen, down, tandem_ok, logins, books = {}, [], False, False, 0, {}

    def log_message(self, *a): pass

    def answer(self, code=200, body=b"", headers=()):
        if not isinstance(body, bytes): body = json.dumps(body).encode()
        self.send_response(code)
        for k, v in headers: self.send_header(k, v)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self):
        c = Fake
        n = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(n) if n else b""
        if self.headers.get("transfer-encoding") == "chunked":
            while size := int(self.rfile.readline(), 16):
                body += self.rfile.read(size); self.rfile.readline()
        u = urlparse(self.path); q = parse_qs(u.query); p = u.path
        c.seen.append((self.command, p, body))
        if p.startswith("/api/v2/"):
            if c.down: return self.answer(500, b"broken")
            if p.endswith("auth/login"):
                c.logins += 1
                ok = body == b"username=me&password=pw"
                return self.answer(200, b"Ok." if ok else b"Fails.", [("set-cookie", f"SID=s{c.logins}; path=/")] if ok else ())
            if self.headers.get("cookie") != f"SID=s{c.logins}": return self.answer(403, b"Forbidden")
            if p.endswith("app/version"): return self.answer(200, b"v5.1.4")
            if p.endswith("torrents/add"):
                assert b'name="category"' in body
                cat = body.split(b'name="category"\r\n\r\n')[1].split(b"\r\n")[0].decode()
                for h, t in c.torrents.items():
                    if t["marker"] in body: t.update(listed=True, category=cat)
                return self.answer(200, b"Ok.")
            if p.endswith("torrents/info"):
                return self.answer(200, [{"hash": h, "infohash_v1": h, "infohash_v2": "", "name": t["name"], "progress": t["progress"], "size": 100, "eta": 60, "state": "stalledUP" if t["progress"] == 1 else "downloading", "save_path": "/downloads"} for h, t in c.torrents.items() if t.get("listed")])
            if p.endswith("torrents/files"):
                t = c.torrents[q["hash"][0]]
                return self.answer(200, [{"name": n, "size": s, "priority": pr} for n, s, pr in t["files"]])
        if p == "/api/libraries": return self.answer(200, {"libraries": [{"id": "l1", "name": "Audiobooks"}, {"id": "l2", "name": "Podcasts"}]})
        if p == "/api/v1/books":
            if not c.tandem_ok: return self.answer(401, {"error": "no"})
            return self.answer(201 if self.command == "POST" else 200, {"books": [{"id": i, "title": t, "author": a, "status": "ready", "series": None, "year": 1815} for i, (t, a, _) in c.books.items()]})
        if p.startswith("/api/v1/books/") and self.command == "DELETE": return self.answer(204 if c.books.pop(p.split("/")[4], None) else 404)
        if p.startswith("/opds/books/"):
            if self.headers.get("authorization") != "Basic bWU6cHc=": return self.answer(401)
            return self.answer(200, c.books[p.split("/")[3]][2])
        if p == "/api/graphql":
            if b"scanLibrary" in body: return self.answer(200, {"data": {"scanLibrary": True}})
            return self.answer(200, {"data": {"libraries": {"nodes": [{"id": "s1", "name": "Comics"}]}}})
        if p == "/api/Account": return self.answer(200, {"username": "me", "roles": ["Admin"]})
        self.answer(200, {})
    do_GET = do_POST = do_DELETE = handle_any


def put(name, files, progress=1, skip=()):
    data, h = torrent(name, files)
    full = [(f"{name}/{p}" if p else name, len(d), 0 if p in skip else 1) for p, d in files.items()]
    marker = data if len(data) else b""
    Fake.torrents[h] = {"name": name, "progress": progress, "files": full, "marker": marker}
    return data, h


class Client:
    def __init__(self, base, token=None): self.base, self.token, self.cookie = base, token, None

    def __call__(self, method, path, body=None, files=None, headers=None, raw=False):
        h = dict(headers or {})
        if self.token: h["authorization"] = f"Bearer {self.token}"
        if self.cookie: h["cookie"] = self.cookie
        data = None
        if files is not None:
            b = uuid.uuid4().hex
            parts = [f'--{b}\r\ncontent-disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in (body or {}).items()]
            parts += [f'--{b}\r\ncontent-disposition: form-data; name="file"; filename="{n}"\r\n\r\n'.encode() + d + b"\r\n" for n, d in files]
            data = b"".join(parts) + f"--{b}--\r\n".encode(); h["content-type"] = f"multipart/form-data; boundary={b}"
        elif body is not None:
            data = json.dumps(body).encode(); h["content-type"] = "application/json"
        try:
            r = urllib.request.build_opener(NoRedirect).open(urllib.request.Request(self.base + path, data, h, method=method), timeout=20)
        except urllib.error.HTTPError as e: r = e
        if c := r.headers.get("set-cookie"): self.cookie = c.split(";")[0]
        text = r.read()
        return r.status, (r if raw else json.loads(text) if text.startswith((b"{", b"[")) else text)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a): return None


def ok(r):
    assert r[0] == 200, r
    return r[1]


def until(what, f, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        if v := f(): return v
        time.sleep(0.05)
    raise AssertionError(f"timed out: {what}")


def main():
    fake = ThreadingHTTPServer(("127.0.0.1", 0), Fake)
    threading.Thread(target=fake.serve_forever, daemon=True).start()
    F = f"http://127.0.0.1:{fake.server_port}"
    for d in (DL, LIB / "abs", LIB / "kav", LIB / "stu"): d.mkdir(parents=True)
    port = fake.server_port + 1 if fake.server_port < 65000 else 18099
    env = {**os.environ, "PORTERR_DATA": str(TMP / "data"), "PORTERR_LISTEN": f"127.0.0.1:{port}", "PORTERR_PUBLIC_URL": "https://porterr.test"}
    log = open(TMP / "log", "w")
    server = subprocess.Popen([ROOT / "target/debug/porterr"], env=env, stdout=log, stderr=log)
    B = f"http://127.0.0.1:{port}"
    try:
        run(B, F)
    except BaseException:
        print((TMP / "log").read_text()[-4000:], file=sys.stderr)
        raise
    finally:
        server.terminate(); server.wait(); shutil.rmtree(TMP)

def run(B, F):
    me, nobody = Client(B), Client(B)
    def up():
        try: return me("GET", "/api/me")[0] == 200
        except OSError: return False
    until("the server is up", up)

    # Accounts
    assert ok(me("GET", "/api/me"))["setup"] is True
    assert me("POST", "/api/setup", {"name": "ada", "password": "short"})[0] == 400
    ok(me("POST", "/api/setup", {"name": "ada", "password": "correct horse"}))
    assert nobody("POST", "/api/setup", {"name": "eve", "password": "correct horse"})[0] == 409
    for path in ("/api/state", "/api/connections", "/api/users", "/api/events", "/api/types", "/api/history"):
        assert nobody("GET", path)[0] == 401, path
    assert nobody("POST", "/api/login", {"name": "ada", "password": "wrong horse"})[0] == 401
    assert nobody("POST", "/api/login", {"name": "nobody", "password": "wrong horse"})[0] == 401
    ok(me("POST", "/api/users", {"name": "bob", "password": "battery staple"}))
    assert me("POST", "/api/users", {"name": "BOB", "password": "battery staple"})[0] == 409
    bob = Client(B); ok(bob("POST", "/api/login", {"name": "bob", "password": "battery staple"}))
    assert bob("GET", "/api/connections")[0] == 403 and bob("GET", "/api/state")[0] == 200
    assert me("DELETE", "/api/users/1")[0] == 400 and me("PUT", "/api/users/1", {"admin": False})[0] == 400
    tool = Client(B, ok(me("POST", "/api/tokens", {"name": "script"}))["token"])
    assert tool("GET", "/api/state")[0] == 200 and tool("GET", "/api/connections")[0] == 403 and tool("POST", "/api/tokens", {"name": "x"})[0] == 403
    assert me("POST", "/api/tokens", {"name": "x"}, headers={"origin": "https://evil.test"})[0] == 401
    print("accounts ok")

    # Connections
    dune, _ = put("dune", {"dune.epub": b"no tags here"})
    err = me("POST", "/api/items", {"media": "book"}, files=[("d.torrent", dune)])
    assert err[0] == 400 and "No library" in err[1]["error"], err
    def conn(type_, media, name="", **s): return me("POST", "/api/connections", {"type": type_, "media": media, "name": name, **{k: s.pop(k) for k in ("label",) if k in s}, "settings": s})
    qbt = dict(url=F, username="me", password="pw", remote_folder="/downloads", local_folder=str(DL))
    t = me("POST", "/api/connections/test", {"type": "qbittorrent", "media": ["book"], "settings": {**qbt, "password": "no"}})
    assert t[0] == 400 and "refused" in t[1]["error"], t
    assert "5.1.4" in ok(me("POST", "/api/connections/test", {"type": "qbittorrent", "media": ["book"], "settings": qbt}))["ok"]
    q = ok(conn("qbittorrent", ["audiobook", "book", "comic"], **qbt))
    assert "password" not in q["settings"] and q["secrets"] == ["password"], q
    moved = me("PUT", f"/api/connections/{q['id']}", {"type": "qbittorrent", "media": ["book"], "settings": {**qbt, "url": "http://evil.test", "password": ""}})
    assert moved[0] == 400 and "again" in moved[1]["error"], moved
    ok(me("PUT", f"/api/connections/{q['id']}", {"type": "qbittorrent", "media": ["audiobook", "book", "comic"], "name": "Home", "settings": {**qbt, "password": ""}}))
    a = ok(conn("audiobookshelf", ["audiobook"], folder=str(LIB / "abs"), url=F, key="k", library="audiobooks"))
    k = ok(conn("kavita", ["book", "comic"], folder=str(LIB / "kav"), url=F, key="k", remote_folder="/data"))
    s = ok(conn("stump", ["comic"], folder=str(LIB / "stu"), url=F, key="k"))
    n = ok(conn("tandem", ["book"], url=F, key="k"))
    ok(conn("ntfy", [], url=F, topic="t", on_delivered=True))
    assert conn("folder", ["book"], folder="/x", book_layout="{nope}.{ext}")[0] == 400
    assert conn("kavita", ["book"], folder="/x")[0] == 400, "the short name is taken"
    until("Tandem shows its error", lambda: any(c["name"] == "Tandem" and c["error"] for c in ok(me("GET", "/api/state"))["connections"]))
    print("connections ok")

    get = lambda i: ok(me("GET", f"/api/items/{i}"))
    state = lambda i, *s: until(f"item {i} is {s}, not {get(i)['state']}: {get(i)}", lambda: get(i)["state"] in s and not get(i)["running"] and get(i))
    add = lambda data, who=me, **f: ok(who("POST", "/api/items", f, files=[("x.torrent", data)]))["added"][0]["id"]

    # An unclear book: asks, previews, delivers, and survives a refusal by one library
    assert ok(me("POST", "/api/inspect", {}, files=[("d.torrent", dune)]))[0]["media"] == "book"
    i = add(dune, tool)
    assert get(i)["added_by"] == "ada (script)"
    assert me("POST", "/api/items", {}, files=[("d.torrent", dune)])[0] == 409
    it = state(i, "review"); w = it["works"][0]
    assert it["progress"] == 1 and [h["category"] for h in Fake.torrents.values() if h.get("listed")] == ["books"]
    meta = {"title": "Dune", "authors": ["Frank Herbert"], "series": "Dune", "number": "1"}
    pre = ok(me("POST", f"/api/works/{w['id']}/preview", {"meta": meta}))
    assert pre[0]["paths"] == [str(LIB / "kav/Dune/01 - Dune.epub")] and pre[1]["paths"] == ["Upload of dune.epub"], pre
    ok(me("PUT", f"/api/works/{w['id']}", {"meta": meta}))
    it = state(i, "failed")
    assert [d["state"] for d in it["deliveries"]] == ["done", "failed"] and "refused" in it["deliveries"][1]["error"], it
    assert (LIB / "kav/Dune/01 - Dune.epub").read_bytes() == b"no tags here"
    assert any(p == "/api/Library/scan-folder" and json.loads(b)["folderPath"] == "/data/Dune" for _, p, b in Fake.seen)
    Fake.tandem_ok = True
    ok(me("POST", f"/api/items/{i}/retry", {}))
    state(i, "done")
    up_ = [b for m, p, b in Fake.seen if (m, p) == ("POST", "/api/v1/books")]
    assert b"no tags here" in up_[-1] and b'filename="Dune.epub"' in up_[-1]
    until("ntfy was told", lambda: {"Which book is “dune”?", "Dune did not reach Tandem", "Dune"} <= {json.loads(b)["title"] for m, p, b in Fake.seen if p == "/" and b})
    link = [json.loads(b).get("click") for m, p, b in Fake.seen if p == "/" and b]
    assert f"https://porterr.test/items/{i}" in link
    print("review, retry and notifications ok")

    # Agreement between tags and name needs no question; other formats and skipped files stay behind
    data, _ = put("Emma - Jane Austen", {"Emma.epub": epub("Emma", "Austen, Jane"), "Emma.mobi": b"m", "Persuasion.epub": b"p"}, skip=("Persuasion.epub",))
    i = add(data); it = state(i, "done")
    assert it["author"] == "Jane Austen" and (LIB / "kav/Emma/Emma.epub").exists() and not list(LIB.rglob("*.mobi")) and not list(LIB.rglob("Persuasion*"))
    # Correcting a delivered one
    r = ok(me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": {"title": "Emma!", "authors": ["Jane Austen"]}}))
    assert r["left"][0].endswith("Emma/Emma.epub"), r
    state(i, "done"); assert (LIB / "kav/Emma!/Emma!.epub").exists()

    # Comics to two libraries, with a different file in the way in one of them
    (LIB / "stu/Saga").mkdir(); (LIB / "stu/Saga/Saga Vol.02.cbz").write_bytes(b"mine")
    data, _ = put("Saga v01-02", {"Saga v01.cbz": b"one", "Saga v02.cbz": b"two!!"})
    i = add(data); it = state(i, "review")
    ok(me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": {"title": "Saga"}}))
    it = state(i, "failed"); d = it["deliveries"][1]
    assert it["deliveries"][0]["state"] == "done" and d["conflict"] and "different file" in d["error"], it
    assert (LIB / "stu/Saga/Saga Vol.02.cbz").read_bytes() == b"mine" and not (LIB / "stu/Saga/Saga Vol.01.cbz").exists()
    ok(me("POST", f"/api/items/{i}/retry", {"replace": d["id"]})); state(i, "done")
    assert (LIB / "stu/Saga/Saga Vol.02.cbz").read_bytes() == b"two!!" and (LIB / "kav/Saga/Saga Vol.01.cbz").read_bytes() == b"one"
    assert any(b"scanLibrary" in b for _, p, b in Fake.seen)
    print("matching, corrections and conflicts ok")

    # An audiobook with discs, answered while it still downloads
    data, h = put("ph", {"CD1/01.mp3": b"a" * 3000, "CD2/01.mp3": b"b", "cover.jpg": b"c"}, progress=0.4)
    i = add(data, bob)
    until("progress", lambda: get(i)["progress"] == 0.4)
    ok(bob("PUT", f"/api/items/{i}/preset", {"meta": {"title": "Project Hail Mary", "authors": ["Andy Weir"]}}))
    Fake.logins += 1  # the session ends
    Fake.torrents[h]["progress"] = 1
    state(i, "done")
    base = LIB / "abs/Andy Weir/Project Hail Mary"
    assert sorted(str(p.relative_to(base)) for p in base.rglob("*") if p.is_file()) == ["CD1/01.mp3", "CD2/01.mp3", "cover.jpg"]
    scans = [p for _, p, _ in Fake.seen if p.endswith("/scan")]
    assert scans == ["/api/libraries/l1/scan"], scans
    assert me("PUT", f"/api/items/{i}/preset", {"meta": None})[0] == 409

    # Trouble
    data, h = put("gone", {"": b"x"}); Fake.torrents[h]["files"] = [("gone/x.nfo", 1, 1)]
    i = add(data, media="book"); it = state(i, "failed"); assert "no book files" in it["error"], it
    ok(me("DELETE", f"/api/items/{i}")); assert me("GET", f"/api/items/{i}")[0] == 404
    Fake.down = True
    data, _ = put("later", {"l.epub": b"x"})
    r = me("POST", "/api/items", {}, files=[("x.torrent", data)]); assert r[0] == 502 and "500" in r[1]["error"], r
    Fake.down = False
    assert me("POST", "/api/items", {"media": "book"}, files=[("x.torrent", b"junk")])[0] == 400
    assert me("POST", "/api/items", {"magnet": "http://x"}, files=[])[0] == 400

    # Sharing from a phone, before signing in
    st, r = nobody("POST", "/share", {"text": "look magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=Emma ok"}, files=[("s.torrent", data)], raw=True)
    sid = r.headers["location"].split("share=")[1]
    assert st == 303 and nobody("GET", f"/api/shares/{sid}")[0] == 401
    assert [x["name"] for x in ok(me("GET", f"/api/shares/{sid}"))] == ["Emma", "later"]
    i = ok(me("POST", "/api/items", {"share": sid, "pick": 1, "media": "book"}, files=[]))["added"][0]
    assert i["name"] == "later"

    libraries(B, F, me, bob, tool, conn, get, state, add, k, s, n)

    # Removing a library leaves its history
    ok(me("DELETE", f"/api/connections/{k['id']}"))
    h_ = ok(me("GET", "/api/history?q=emma"))["items"]
    assert h_[-1]["deliveries"][0]["name"] == "Kavita", h_
    ok(me("PUT", "/api/users/2", {"password": "new password"})); assert bob("GET", "/api/state")[0] == 401
    assert not list(LIB.rglob(".*porterr*")), "nothing half copied is left"
    print("audiobooks, trouble, sharing and history ok")


def libraries(B, F, me, bob, tool, conn, get, state, add, k, s, n):
    """What libraries hold already, and carrying it from one to another."""
    old = LIB / "old"
    def have(files):
        for p, d in files.items(): (old / p).parent.mkdir(parents=True, exist_ok=True); (old / p).write_bytes(d)
    dune, whale = epub("Dune Messiah", "Frank Herbert"), epub("Moby Dick", "Herman Melville")
    have({"Dune/Dune Messiah - Frank Herbert.epub": dune, "Dune/Dune Messiah - Frank Herbert.mobi": b"mobi", "Dune/metadata.opf": b"<x/>",
          "Monster/v01.cbz": b"m1", "Monster/v02.cbz": b"m2", "Saga/Saga v01.cbz": b"one", "deep/er/zzz.epub": b"?", "Moby Dick - Herman Melville.epub": whale, ".hidden/x.epub": b"h"})
    before = {p: p.read_bytes() for p in old.rglob("*") if p.is_file()}
    o = ok(me("POST", "/api/connections", {"type": "folder", "name": "Old books", "label": "OLD", "media": ["book", "comic"], "receives": False, "settings": {"folder": str(old)}}))
    assert o["receives"] is False
    shelf = lambda: ok(me("GET", "/api/shelf"))
    def quiet(): st = ok(me("GET", "/api/state"))["shelf"]; return not st["reading"] and not st["left"]
    def settled(): time.sleep(0.2); until("the libraries are read", quiet); return shelf()
    def row(title, lib=o["id"]):
        found = [r for r in settled() if r["library_id"] == lib and r["title"] == title]
        assert len(found) == 1, (title, lib, shelf()); return found[0]
    assert sorted(r["title"] for r in settled() if r["library_id"] == o["id"]) == ["Dune Messiah", "Moby Dick", "Monster", "Saga", "zzz"], shelf()
    d = row("Dune Messiah"); assert (d["author"], d["state"], d["files"]) == ("Frank Herbert", "sure", 2) and row("zzz")["state"] == "unsure"
    # Delivered things are known by what Porterr called them, and grouped with other copies.
    assert row("Emma!", k["id"])["state"] == "set" and row("Saga", s["id"])["group"] == row("Saga")["group"]
    assert before == {p: p.read_bytes() for p in old.rglob("*") if p.is_file()}, "reading changes nothing"

    # New downloads leave it alone unless it is picked
    data, _ = put("Persuasion - Jane Austen", {"Persuasion.epub": epub("Persuasion", "Jane Austen")})
    it = state(add(data), "done"); assert "Old books" not in [x["name"] for x in it["deliveries"]]

    # Only an admin with a password may move
    order = {"ids": [d["id"]], "to": [k["id"]], "moves": True}
    assert bob("POST", "/api/shelf/send", order)[0] == 403 and tool("POST", "/api/shelf/send", order)[0] == 403
    plan = ok(me("POST", "/api/shelf/plan", order))[0]
    assert plan["to"][0]["paths"] == [str(LIB / "kav/Dune Messiah/Dune Messiah.epub")] and plan["stays"] == ["Dune/Dune Messiah - Frank Herbert.mobi"] and not plan["not"], plan
    assert (old / "Dune/Dune Messiah - Frank Herbert.epub").exists() and not (LIB / "kav/Dune Messiah").exists(), "a plan changes nothing"

    def send(ids, to, who=me, **f):
        last = ok(me("GET", "/api/history"))["items"][0]["id"]
        r = ok(who("POST", "/api/shelf/send", {"ids": ids, "to": to, **f}))
        return r, sorted(i["id"] for i in ok(me("GET", "/api/history"))["items"] if i["id"] > last)

    # Moving: what was copied and compared goes, the rest stays
    r, (i,) = send([d["id"]], [k["id"]], moves=True); it = state(i, "done")
    assert (LIB / "kav/Dune Messiah/Dune Messiah.epub").read_bytes() == dune and not (old / "Dune/Dune Messiah - Frank Herbert.epub").exists()
    assert (old / "Dune/Dune Messiah - Frank Herbert.mobi").exists() and (old / "Dune/metadata.opf").exists() and "mobi" in it["error"], it
    assert me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": {"title": "x"}})[0] == 400
    assert row("Dune Messiah", k["id"])["author"] == "Frank Herbert"

    # Copying: a member may, the originals stay, and what is there already is left out
    r, (i,) = send([row("Moby Dick")["id"], row("Saga")["id"]], [k["id"], s["id"]], who=bob)
    state(i, "done"); assert r["started"] == 1 and "already" in r["left"][0]["why"], r
    assert (LIB / "kav/Moby Dick/Moby Dick.epub").read_bytes() == whale == (old / "Moby Dick - Herman Melville.epub").read_bytes()
    assert me("POST", "/api/shelf/send", {"ids": [row("Moby Dick")["id"]], "to": [s["id"]]})[1]["started"] == 0, "Stump takes comics here"

    # Something else in the way: nothing is deleted until that is settled
    (LIB / "stu/Monster").mkdir(); (LIB / "stu/Monster/Monster Vol.02.cbz").write_bytes(b"M2")  # as long as the real one
    r, (i,) = send([row("Monster")["id"]], [k["id"], s["id"]], moves=True); it = state(i, "failed")
    assert (old / "Monster/v01.cbz").exists() and (old / "Monster/v02.cbz").exists() and it["deliveries"][1]["conflict"], it
    r, none = send([row("Monster")["id"]], [k["id"]], moves=True); assert not none and "on its way" in r["left"][0]["why"]
    ok(me("POST", f"/api/items/{i}/retry", {"replace": it["deliveries"][1]["id"]})); state(i, "done")
    assert not (old / "Monster").exists() and [(LIB / x / "Monster/Monster Vol.02.cbz").read_bytes() for x in ("kav", "stu")] == [b"m2", b"m2"]

    # Unclear: asks first, and leaving it out keeps it
    z = row("zzz")
    r, (i,) = send([z["id"]], [k["id"]], moves=True); it = state(i, "review"); assert (old / "deep/er/zzz.epub").exists()
    ok(me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": None})); state(i, "done"); assert (old / "deep/er/zzz.epub").exists()
    ok(me("PUT", "/api/shelf/meta", {"ids": [z["id"]], "meta": {"title": "Known", "authors": ["Now"]}}))
    # Moving within one library renames
    r, (i,) = send([z["id"]], [o["id"]], moves=True); state(i, "done")
    assert (old / "Now/Known.epub").read_bytes() == b"?" and not (old / "deep").exists()
    r, none = send([row("Known")["id"]], [o["id"]], moves=True); assert not none and "right place" in r["left"][0]["why"], r

    # Tandem hands out files for a password, and forgets what was moved
    Fake.books["b_1"] = ("Emma", "Jane Austen", b"from tandem")
    ok(me("POST", "/api/shelf/read", {})); e = row("Emma", n["id"]); assert (e["author"], e["state"]) == ("Jane Austen", "set")
    r, (i,) = send([e["id"]], [o["id"]]); it = state(i, "failed"); assert "password" in it["error"], it
    ok(me("PUT", f"/api/connections/{n['id']}", {"type": "tandem", "media": ["book"], "settings": {"url": F, "key": "", "username": "me", "password": "pw"}}))
    ok(me("POST", f"/api/items/{i}/retry", {})); state(i, "done"); assert (old / "Jane Austen/Emma.epub").read_bytes() == b"from tandem" and "b_1" in Fake.books
    r, (i,) = send([row("Emma", n["id"])["id"]], [o["id"]], moves=True); state(i, "done"); assert "b_1" not in Fake.books
    assert not list((TMP / "data/carry").iterdir()), "nothing fetched is left over"

    # A folder that vanishes is an error, not an empty library
    old.rename(LIB / "away"); ok(me("POST", "/api/shelf/read", {})); rows = settled()
    assert ok(me("GET", "/api/state"))["shelf"]["errors"] and any(r["library_id"] == o["id"] for r in rows)
    (LIB / "away").rename(old); ok(me("POST", "/api/shelf/read", {})); settled(); assert not ok(me("GET", "/api/state"))["shelf"]["errors"]
    ok(me("DELETE", f"/api/connections/{o['id']}")); assert not [r for r in shelf() if r["library_id"] == o["id"]] and (old / "Now/Known.epub").exists()
    print("existing libraries, copying and moving ok")


main()
print("all ok")
