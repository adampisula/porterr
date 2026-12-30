#!/usr/bin/env python3
"""Runs the real server against stand-ins for qBittorrent, the lookups and the library apps.

    cargo build && python3 tests/e2e.py
"""
import hashlib, io, json, os, pathlib, re, shutil, struct, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request, uuid, zipfile, zlib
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


def png(w, h, shade):
    part = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 0, 0, 0, 0)) + part(b"IDAT", zlib.compress((b"\0" + bytes([shade]) * w) * h)) + part(b"IEND", b"")


def wav(seconds):
    n = seconds * 100
    return b"RIFF" + struct.pack("<I", 36 + n) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, 100, 100, 1, 8) + b"data" + struct.pack("<I", n) + b"\x80" * n


class Fake(BaseHTTPRequestHandler):
    """qBittorrent, Audiobookshelf, Kavita, Stump, Tandem and ntfy at once."""
    torrents, seen, down, tandem_ok, logins, books = {}, [], False, False, 0, {}
    extra, imports, lose, abs_items, said, asked, model_down, strict_server = {}, {}, False, {}, [], [], False, False
    api, exports, unscanned, catalogue, covers, aloud = "1.10.0", {}, {}, [], {}, set()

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
        if p == "/v1/chat/completions":
            if b'\\"ready' in body: return self.answer(200, {"choices": [{"finish_reason": "stop", "message": {"content": '{"word": "ready"}'}}]})
            if c.strict_server and "chat_template_kwargs" in json.loads(body): return self.answer(400, {"error": {"message": "Unknown argument"}})
            if json.loads(body).get("reasoning_effort") == "xhigh": return self.answer(400, {"error": {"message": "xhigh is not supported"}})
            c.asked.append(json.loads(body))
            if c.model_down: return self.answer(500, b"no memory")
            text = c.said[len(c.asked) - 1](c.asked[-1]["messages"][1]["content"]) if len(c.asked) <= len(c.said) else '{"suggestions": []}'
            return self.answer(200, {"choices": [{"finish_reason": "stop", "message": {"content": text}}]})
        if p == "/api/v1/info": return self.answer(200, {"api_version": c.api})
        if p.startswith("/api/libraries/") and p.endswith("/scan"): c.abs_items.update(c.unscanned); c.unscanned = {}; return self.answer(200)
        if c.api != "1.10.0" and (m := re.fullmatch(r"/api/v1/books/(\w+)/(epub|exports|exports/ex_1/file)", p)):
            if self.headers.get("authorization") != "Bearer k": return self.answer(401)
            if m[2] == "epub": return self.answer(200, c.books[m[1]][2])
            e = c.exports.get(m[1])
            if m[2].endswith("file"): return self.answer(200, b"one m4b")
            if self.command == "POST": c.exports[m[1]] = {"id": "ex_1", "kind": "m4b", "profile_id": json.loads(body)["profile_id"], "state": "running", "percent": 0, "bytes": None}; return self.answer(202, c.exports[m[1]])
            shown = dict(e) if e else None
            if e and e["state"] == "running": e.update(state="done", bytes=7, file_url=f"/api/v1/books/{m[1]}/exports/ex_1/file")
            return self.answer(200, {"exports": [shown] if e else [], "voices": [{"profile_id": "p_tts", "name": "Amy"}] * (m[1] in c.aloud) + [{"profile_id": x, "name": "Read by Bo"} for x in dict.fromkeys(i["profile_id"] for i in c.imports.get(m[1], []) if i["state"] == "done")]})
        if p == "/v1/models": return self.answer(200, {"data": [{"id": "m"}]})
        if p == "/api/libraries/l1/items": return self.answer(200, {"results": [{"id": i, "relPath": x["relPath"], "media": {"metadata": {"title": x["metadata"]["title"], "authorName": ", ".join(a["name"] for a in x["metadata"]["authors"]), "seriesName": ", ".join(f"{s['name']} #{s['sequence']}" for s in x["metadata"]["series"])}, "coverPath": "/metadata/c.png" if i in c.covers else None}} for i, x in c.abs_items.items()]})
        if p.startswith("/api/items/"):
            i = p.split("/")[3]
            if i not in c.abs_items: return self.answer(404)
            if p.endswith("/cover"): return self.answer(200, c.covers[i]) if i in c.covers else self.answer(404)
            if self.command == "DELETE": del c.abs_items[i]; return self.answer(200)
            if self.command == "PATCH": c.abs_items[i]["metadata"].update(json.loads(body)["metadata"])
            return self.answer(200, {"id": i, "media": {"metadata": c.abs_items[i]["metadata"]}})
        if (m := re.fullmatch(r"/api/v1/admin/audiobooks/(imp_\w+)", p)) and self.command == "DELETE":
            for b, mine in list(c.imports.items()):
                left = [i for i in mine if i["id"] != m[1]]
                if left and len(left) < len(mine): c.imports[b] = left; return self.answer(204)
                if mine and not left: del c.imports[b]; c.exports.pop(b, None); return self.answer(204)
            return self.answer(404)
        if m := re.fullmatch(r"/api/v1/admin/books/(\w+)/audiobook", p):
            mine = c.imports.setdefault(m[1], [])
            if self.command == "POST":
                got = [f.decode() for f in re.findall(rb'filename="([^"]*)"', body)]
                mine.append({"id": f"imp_{m[1]}_{len(mine)}", "state": "queued", "profile_id": "p_ab", "files": got[:1] if c.lose else got})
                return self.answer(202, mine[-1])
            return self.answer(200, {"imports": mine})
        if p == "/api/libraries": return self.answer(200, {"libraries": [{"id": "l1", "name": "Audiobooks"}, {"id": "l2", "name": "Podcasts"}]})
        if p == "/api/v1/books":
            if not c.tandem_ok: return self.answer(401, {"error": "no"})
            return self.answer(201 if self.command == "POST" else 200, {"books": [{"id": i, "title": t, "author": a, "status": "ready", "series": None, "year": 1815, "language": "en", "est_duration_ms": 40_000, "has_audiobook": i in c.imports, "cover_url": f"/api/v1/books/{i}/cover" if i in c.covers else None, **c.extra.get(i, {})} for i, (t, a, _) in c.books.items()]})
        if p.startswith("/api/v1/books/") and self.command == "PATCH": return self.answer(405)
        if p.startswith("/api/v1/admin/books/") and self.command == "PATCH":
            old = c.books[p.split("/")[5]]; new = json.loads(body)
            c.books[p.split("/")[5]] = (new.get("title", old[0]), new.get("author", old[1]), old[2])
            c.extra.setdefault(p.split("/")[5], {}).update({x: new[x] for x in ("series", "series_index", "year") if x in new}); return self.answer(200)
        if p.startswith("/api/v1/books/") and self.command == "DELETE": return self.answer(204 if c.books.pop(p.split("/")[4], None) else 404)
        if (m := re.fullmatch(r"/api/v1/books/(\w+)/cover", p)) and m[1] in c.covers:
            if self.headers.get("authorization") != "Bearer k": return self.answer(401)
            mark = f'"{zlib.crc32(c.covers[m[1]])}"'
            return self.answer(304) if self.headers.get("if-none-match") == mark else self.answer(200, c.covers[m[1]], [("etag", mark)])
        if re.fullmatch(r"/api/v1/books/\w+/\w+", p): return self.answer(404)
        if p.startswith("/opds/books/"):
            if self.headers.get("authorization") != "Basic bWU6cHc=": return self.answer(401)
            return self.answer(200, c.books[p.split("/")[3]][2])
        if p == "/api/graphql":
            if b"scanLibrary" in body: return self.answer(200, {"data": {"scanLibrary": True}})
            return self.answer(200, {"data": {"libraries": {"nodes": [{"id": "s1", "name": "Comics"}]}}})
        if p == "/api/Account": return self.answer(200, {"username": "me", "roles": ["Admin"]})
        self.answer(200, {})
    do_GET = do_POST = do_DELETE = do_PATCH = handle_any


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
    recordings(F, me, bob, get, state, add, a, n)
    assistant(F, me, bob, conn, a, k, n)
    folders(me, bob)

    # Removing a library leaves its history
    ok(me("DELETE", f"/api/connections/{k['id']}"))
    h_ = ok(me("GET", "/api/history?q=emma"))["items"]
    assert h_[-1]["deliveries"][0]["name"] == "Kavita", h_
    ok(me("PUT", "/api/users/2", {"password": "new password"})); assert bob("GET", "/api/state")[0] == 401
    assert not list(LIB.rglob(".*.porterr*")), "nothing half copied is left"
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



def recordings(F, me, bob, get, state, add, a, n):
    """A recording goes to the e-book a person picks, with the files that person saw, or not at all."""
    ok(me("PUT", f"/api/connections/{n['id']}", {"type": "tandem", "name": "Tandem", "media": ["book", "audiobook"], "settings": {"url": F, "key": "", "username": "me", "password": "pw"}}))
    ok(me("PUT", f"/api/connections/{a['id']}", {"type": "audiobookshelf", "name": "Audiobookshelf", "media": ["audiobook"], "enabled": False, "settings": {"folder": str(LIB / "abs"), "url": F, "key": "", "library": "audiobooks"}}))
    Fake.books.update({"b_dune": ("Dune", "Frank Herbert", b""), "b_mess": ("Dune Messiah", "Frank Herbert", b""), "b_emma": ("Emma", "Jane Austen", b"")})
    sent = lambda: [b for m, p, b in Fake.seen if m == "POST" and p.endswith("/audiobook")]
    data, _ = put("Frank Herbert - Dune Messiah", {"CD 1/01 - One.wav": wav(12), "CD 1/02 - Two.wav": wav(11), "CD 2/01 - Three.wav": wav(10), "CD 2/02 - Four.wav": wav(9), "cover.jpg": b"c", "Sample/sample.wav": wav(1)})
    i = add(data, bob, media="audiobook"); it = state(i, "review")
    if it["works"][0]["state"] == "asking":
        ok(me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": {"title": "Dune Messiah", "authors": ["Frank Herbert"], "narrator": "Scott Brick"}})); it = state(i, "review")
    d, w = it["deliveries"][0], it["works"][0]
    assert d["state"] == "asking" and not sent(), "nothing is sent before someone picked"
    until("the question was sent", lambda: any(p == "/" and "Which e-book does “Dune Messiah” belong to?" in json.loads(b or b"{}").get("title", "") for _, p, b in Fake.seen))
    url = f"/api/deliveries/{d['id']}/homes/{w['id']}"
    q = ok(bob("GET", url)); names = [h["title"] for h in q["homes"]]
    assert names[0] == "Dune Messiah" and set(names) == {"Dune", "Dune Messiah", "Emma"} and q["homes"][0]["seconds"] == 40, q
    parts = q["recording"]["parts"]
    assert [p["path"].split("/", 1)[1] for p in parts if p["on"]] == ["CD 1/01 - One.wav", "CD 1/02 - Two.wav", "CD 2/01 - Three.wav", "CD 2/02 - Four.wav"], parts
    assert [p["seconds"] for p in parts if p["on"]] == [12, 11, 10, 9] and not q["recording"]["doubts"], q["recording"]
    good = [p["path"] for p in parts if p["on"]]
    for bad in ({"home": "b_nope", "files": good}, {"home": "b_mess", "files": []}, {"home": "b_mess", "files": good + ["../../etc/passwd"]}):
        assert me("PUT", url, bad)[0] == 400, bad
    # The suggestion was wrong here, so another one is taken. Tandem loses files at first.
    Fake.lose = True
    ok(bob("PUT", url, {"home": "b_dune", "files": good})); it = state(i, "failed"); assert "took only 1 of 4" in it["deliveries"][0]["error"], it
    Fake.lose = False; Fake.imports.clear()
    ok(me("POST", f"/api/items/{i}/retry", {})); it = state(i, "done")
    assert Fake.imports["b_dune"][0]["files"] == ["CD 1/01 - One.wav", "CD 1/02 - Two.wav", "CD 2/01 - Three.wav", "CD 2/02 - Four.wav"], Fake.imports
    assert b"Read by" in sent()[-1] or b"Audiobook" in sent()[-1]; assert "Dune" in str(it["deliveries"][0]["paths"]) and "b_mess" not in Fake.imports
    assert me("GET", url)[0] == 404, "the question is settled"

    # A part is missing: it says so. Leaving it out sends nothing
    data, _ = put("Jane Austen - Emma", {"Emma 01.wav": wav(5), "Emma 02.wav": wav(5), "Emma 04.wav": wav(5)})
    i = add(data, media="audiobook"); it = state(i, "review")
    if it["works"][0]["state"] == "asking":
        ok(me("PUT", f"/api/works/{it['works'][0]['id']}", {"meta": {"title": "Emma", "authors": ["Jane Austen"]}})); it = state(i, "review")
    url = f"/api/deliveries/{it['deliveries'][0]['id']}/homes/{it['works'][0]['id']}"
    assert any("3" in x and "missing" in x for x in ok(me("GET", url))["recording"]["doubts"]), ok(me("GET", url))
    many = len(sent()); ok(me("PUT", url, {"home": None})); state(i, "done"); assert len(sent()) == many
    ok(me("PUT", f"/api/connections/{a['id']}", {"type": "audiobookshelf", "name": "Audiobookshelf", "media": ["audiobook"], "enabled": True, "settings": {"folder": str(LIB / "abs"), "url": F, "key": "", "library": "audiobooks"}}))
    exchange(F, me, bob, get, state, a, n)
    print("recordings for e-books ok")


def exchange(F, me, bob, get, state, a, n):
    """Between Tandem and Audiobookshelf, in both directions."""
    shelf = lambda: ok(me("GET", "/api/shelf"))
    def settled():
        ok(me("POST", "/api/shelf/read", {})); time.sleep(0.3)
        until("the libraries are read", lambda: (s := ok(me("GET", "/api/state"))["shelf"]) and not s["reading"] and not s["left"]); return shelf()
    find = lambda title, lib, media: [r["id"] for r in settled() if (r["title"], r["library_id"], r["media"]) == (title, lib, media)]
    def send(id_, to, **f):
        r = ok(me("POST", "/api/shelf/send", {"ids": [id_], "to": [to], **f})); assert r["started"] == 1, r
        return max(i["id"] for i in ok(me("GET", "/api/state"))["items"])
    # An older Tandem keeps its recordings to itself
    for i in Fake.imports["b_dune"]: i["state"] = "done"
    assert find("Dune", n["id"], "book") and not find("Dune", n["id"], "audiobook")
    Fake.api = "1.11.0"; (rec,) = find("Dune", n["id"], "audiobook")
    # The recording as one file, by a person and not a computer
    state(i := send(rec, a["id"]), "done"); assert (LIB / "abs/Frank Herbert/Dune/Dune.m4b").read_bytes() == b"one m4b" and Fake.exports["b_dune"]["profile_id"] == "p_ab", get(i)
    # Every voice is one to choose, and what Tandem read aloud itself says so
    Fake.imports["b_dune"].append({"id": "imp_2", "state": "done", "profile_id": "p_2", "name": "Read by Cy", "files": ["Dune 1.mp3", "Dune 2.mp3"]}); Fake.aloud.add("b_dune"); settled()
    voices = {r["voice"]: r for r in shelf() if r["library_id"] == n["id"] and r["media"] == "audiobook"}; assert {v: r["made"] for v, r in voices.items()} == {"Read by Bo": False, "Read by Cy": False, "Amy": True} and voices["Read by Bo"]["id"] == rec, voices
    cy = voices["Read by Cy"]["id"]; full = ok(me("GET", f"/api/shelf/{cy}")); assert full["sound"] == {"name": "Read by Cy", "made": False, "files": ["Dune 1.mp3", "Dune 2.mp3"]} and full["meta"]["narrator"] == "Cy", full
    order = lambda who, **f: ok(me("POST", "/api/shelf/plan", {"ids": [voices[who]["id"]], "to": [a["id"]], **f}))[0]
    assert "not moved" in order("Amy", moves=True)["not"] and "has it already" in order("Amy")["not"]; shutil.rmtree(LIB / "abs/Frank Herbert/Dune"); settled()
    state(send(voices["Amy"]["id"], a["id"]), "done"); assert Fake.exports["b_dune"]["profile_id"] == "p_tts" and (LIB / "abs/Frank Herbert/Dune/Dune.m4b").exists()
    left = ok(me("POST", "/api/shelf/delete", {"ids": [voices["Amy"]["id"], cy]})); assert left["deleted"] == 1 and "itself" in left["left"][0]["why"] and [i["profile_id"] for i in Fake.imports["b_dune"]] == ["p_ab"], left
    Fake.aloud.clear(); assert find("Dune", n["id"], "audiobook") == [rec]
    # What a library holds shows, also when its connection isn't for that. Only one of two in the same folder lists it
    ok(me("PUT", f"/api/connections/{n['id']}", {"type": "tandem", "name": "Tandem", "media": ["book"], "settings": {"url": F, "key": ""}})); assert find("Dune", n["id"], "audiobook") == [rec]
    ok(me("PUT", f"/api/connections/{n['id']}", {"type": "tandem", "name": "Tandem", "media": ["book", "audiobook"], "settings": {"url": F, "key": ""}}))
    (LIB / "stu2/Maus").mkdir(parents=True); (LIB / "stu2/Maus/Maus v01.cbz").write_bytes(b"c"); (LIB / "stu2/loose.mobi").write_bytes(b"p")
    draft = lambda name, *media: {"type": "stump", "name": name, "label": name[:4], "media": media, "settings": {"folder": str(LIB / "stu2")}}
    one = ok(me("POST", "/api/connections", draft("Sbooks", "book"))); held = lambda c: {(r["media"], r["title"]) for r in settled() if r["library_id"] == c["id"]}; assert held(one) == {("comic", "Maus"), ("book", "loose")}, shelf()
    two = ok(me("POST", "/api/connections", draft("Tcomics", "comic"))); assert (held(one), held(two)) == ({("book", "loose")}, {("comic", "Maus")}), shelf()
    for c in (one, two): ok(me("DELETE", f"/api/connections/{c['id']}"))
    # It has no details of its own
    said = ok(me("PUT", "/api/shelf/meta", {"ids": [rec], "meta": {"title": "Dune", "authors": ["Frank Herbert"]}, "apps": True})); assert "e-book" in said["said"] and "b_dune" in Fake.books, said
    # E-books, when Audiobookshelf is set up to take them
    abs_ = {"type": "audiobookshelf", "name": "Audiobookshelf", "settings": {"folder": str(LIB / "abs"), "url": F, "key": "", "library": "audiobooks"}}
    assert next(c for c in ok(me("GET", "/api/state"))["connections"] if c["id"] == a["id"])["could"] == ["audiobook", "book"]
    ok(me("PUT", f"/api/connections/{a['id']}", {**abs_, "media": ["audiobook", "book"]}))
    Fake.books["b_new"] = ("The Sea", "Ada Marsh", b"an epub"); (book,) = find("The Sea", n["id"], "book")
    state(send(book, a["id"]), "done"); assert (LIB / "abs/Ada Marsh/The Sea/The Sea.epub").read_bytes() == b"an epub"
    # And back: the e-book as an upload, the audiobook to an e-book that a person picks
    (LIB / "abs/Bo Reed/Lamp").mkdir(parents=True); (LIB / "abs/Bo Reed/Lamp/Lamp.epub").write_bytes(epub("Lamp", "Bo Reed")); (LIB / "abs/Bo Reed/Lamp/Lamp.wav").write_bytes(wav(4))
    ok(me("PUT", f"/api/connections/{a['id']}", {**abs_, "media": ["audiobook"]})); Fake.books["b_lamp"] = ("Lamp", "Bo Reed", b"")
    (lamp,) = [r["id"] for r in settled() if r["title"] == "Lamp" and r["library_id"] == a["id"]]
    ok(me("PUT", "/api/shelf/meta", {"ids": [lamp], "meta": {"title": "Lamp", "authors": ["Bo Reed"]}}))
    it = state(i := send(lamp, n["id"]), "review"); d, w = it["deliveries"][0], it["works"][0]; url = f"/api/deliveries/{d['id']}/homes/{w['id']}"
    q = ok(me("GET", url)); assert q["homes"][0]["title"] == "Lamp", q
    ok(me("PUT", url, {"home": "b_lamp", "files": [x["path"] for x in q["recording"]["parts"] if x["on"]]})); state(i, "done"); assert Fake.imports["b_lamp"][0]["files"] == ["Lamp.wav"]
    moving(F, me, bob, get, state, a, n, lamp, find, send, settled)
    covers(me, Client(me.base), a, n, settled)
    # What Audiobookshelf hasn't scanned is said to be so, and a scan settles it
    for p in (LIB / "abs/Andy Weir").rglob("*.mp3"): os.utime(p, (1e9, 1e9))
    Fake.abs_items = {"li_0": {"relPath": "Frank Herbert/Dune", "metadata": {"title": "Dune", "authors": [{"name": "Frank Herbert"}], "series": []}}}
    assert [r["title"] for r in settled() if r["unseen"]] == ["Project Hail Mary"], shelf()
    Fake.unscanned = {"li_9": {"relPath": "Andy Weir/Project Hail Mary", "metadata": {"title": "PHM", "authors": [], "series": []}}}
    ok(me("POST", f"/api/shelf/scan/{a['id']}", {})); until("it is seen", lambda: not any(r["unseen"] for r in shelf()))
    for x in ("b_new", "b_lamp"): Fake.books.pop(x)
    Fake.imports.clear(); Fake.abs_items = {}; shutil.rmtree(LIB / "abs/Bo Reed"); shutil.rmtree(LIB / "abs/Ada Marsh"); shutil.rmtree(LIB / "abs/Frank Herbert"); settled()


def moving(F, me, bob, get, state, a, n, lamp, find, send, settled):
    """Recordings can be moved both ways, and everything can be deleted, by an admin."""
    at = LIB / "abs/Bo Reed/Lamp"; wave = (at / "Lamp.wav").read_bytes(); shelf = lambda: ok(me("GET", "/api/shelf"))
    listed = {"relPath": "Bo Reed/Lamp", "metadata": {"title": "Lamp", "authors": [{"name": "Bo Reed"}], "series": []}}
    def undo(name):
        x = next(x for x in ok(me("GET", "/api/assist"))["suggestions"] if x["name"].startswith(name) and x["undo"]); ok(me("POST", f"/api/assist/{x['id']}/undo", {})); return x
    def answer(i, end="done", **f):
        it = state(i, "review"); url = f"/api/deliveries/{it['deliveries'][0]['id']}/homes/{it['works'][0]['id']}"; ok(me("PUT", url, {"home": "b_lamp", "files": [x["path"] for x in ok(me("GET", url))["recording"]["parts"] if x["on"]], **f})); return state(i, end)
    # Left out: nothing was sent, so nothing goes
    Fake.imports.pop("b_lamp"); answer(send(lamp, n["id"], moves=True), home=None); assert (at / "Lamp.wav").exists() and "b_lamp" not in Fake.imports or not Fake.imports["b_lamp"], Fake.imports
    # Moved into Tandem: the original waits for a while, and can come back. The e-book beside it was never part of that
    # Not before Tandem is through with it, which it may never be
    i = send(lamp, n["id"], moves=True); answer(i, end="delivering"); until("it waits", lambda: Fake.imports.get("b_lamp")); time.sleep(2.5); assert get(i)["state"] == "delivering" and (at / "Lamp.wav").exists() and len(Fake.imports["b_lamp"]) == 1
    Fake.imports["b_lamp"][0].update(state="failed", message="Only 2% was found."); it = state(i, "failed"); assert "Only 2%" in it["error"] and "still there" in it["error"] and (at / "Lamp.wav").exists(), it
    Fake.imports["b_lamp"][0].update(state="done"); ok(me("POST", f"/api/items/{i}/retry", {})); it = state(i, "done"); assert Fake.imports["b_lamp"][0]["files"] == ["Lamp.wav"] and not (at / "Lamp.wav").exists() and (at / "Lamp.epub").exists() and "brought back" in it["error"], it
    assert "Moved to Tandem" in undo("Lamp")["result"] and (at / "Lamp.wav").read_bytes() == wave and not (LIB / "abs/.porterr-removed").exists()
    # Out of Tandem for good: one file here, and only the recording goes there
    Fake.exports.pop("b_lamp", None); shutil.rmtree(at); (rec,) = find("Lamp", n["id"], "audiobook")
    it = state(send(rec, a["id"], moves=True), "done"); assert (at / "Lamp.m4b").read_bytes() == b"one m4b" and "b_lamp" not in Fake.imports and "b_lamp" in Fake.books, it
    assert find("Lamp", n["id"], "book") and not find("Lamp", n["id"], "audiobook")
    # Deleting is for admins in the browser. A folder keeps the files for a while, and the app forgets the entry
    (lamp,) = find("Lamp", a["id"], "audiobook"); Fake.abs_items["li_5"] = listed; (at / "cover.jpg").write_bytes(b"c")
    tool = Client(me.base, ok(me("POST", "/api/tokens", {"name": "x"}))["token"])
    for who in (bob, tool): assert who("POST", "/api/shelf/delete", {"ids": [lamp]})[0] == 403
    assert (at / "Lamp.m4b").exists() and ok(me("POST", "/api/shelf/delete", {"ids": [lamp]})) == {"deleted": 1, "back": 1, "left": []}
    assert not at.exists() and "li_5" not in Fake.abs_items and not find("Lamp", a["id"], "audiobook")
    undo("Lamp (Audiobookshelf)"); assert (at / "Lamp.m4b").read_bytes() == b"one m4b" and (at / "cover.jpg").exists() and find("Lamp", a["id"], "audiobook")
    # One that is on its way stays, and so does a recording when it isn't clear which
    (lamp,) = find("Lamp", a["id"], "audiobook"); i = send(lamp, n["id"]); state(i, "review")
    r = ok(me("POST", "/api/shelf/delete", {"ids": [lamp]})); assert not r["deleted"] and "on its way" in r["left"][0]["why"] and (at / "Lamp.m4b").exists(), r
    answer(i)
    Fake.imports["b_lamp"] = [{"id": f"imp_{x}", "state": "done", "profile_id": "p_ab", "files": []} for x in "ab"]; (rec,) = find("Lamp", n["id"], "audiobook")
    r = ok(me("POST", "/api/shelf/delete", {"ids": [rec]})); assert "2 recordings" in r["left"][0]["why"] and len(Fake.imports["b_lamp"]) == 2, r
    # Tandem deletes for good: the recording alone, or the e-book
    Fake.imports["b_lamp"].pop(); r = ok(me("POST", "/api/shelf/delete", {"ids": [rec]})); assert r == {"deleted": 1, "back": 0, "left": []} and "b_lamp" not in Fake.imports and "b_lamp" in Fake.books, r
    (book,) = find("Lamp", n["id"], "book"); assert ok(me("POST", "/api/shelf/delete", {"ids": [book]}))["deleted"] == 1 and "b_lamp" not in Fake.books
    assert not find("Lamp", n["id"], "book") and not [x for x in ok(me("GET", "/api/assist"))["suggestions"] if x["name"] and not x["undo"]]
    Fake.books["b_lamp"] = ("Lamp", "Bo Reed", b"")
    print("moving recordings and deleting ok")


def covers(me, nobody, a, n, settled):
    """One title for all its copies, with a cover from a library that has one."""
    at = LIB / "abs/Bo Reed/Lamp"; mine = lambda: {(r["library_id"], r["media"]): r for r in settled() if r["title"] == "Lamp"}
    def size(r):
        code, body = me("GET", r["cover"]); assert code == 200 and body[:2] == b"\xff\xd8", (code, body[:20])
        return struct.unpack(">HH", body[(i := body.index(b"\xff\xc0")) + 5:i + 9])[::-1]
    Fake.books["b_lamp"] = ("Lamp", "Bo Reed", b""); Fake.imports["b_lamp"] = [{"id": "imp_z", "state": "done", "profile_id": "p_ab", "files": []}]
    was = mine(); assert set(was) == {(a["id"], "audiobook"), (n["id"], "book"), (n["id"], "audiobook")} and len({r["group"] for r in was.values()}) == 1, was
    assert not any(r["own"] for r in was.values()), was
    # Tandem's own, made small
    Fake.covers["b_lamp"] = png(800, 1200, 90); until("Tandem's cover is there", lambda: mine()[n["id"], "book"]["own"])
    now = mine(); book = now[n["id"], "book"]; assert size(book) == (400, 600) and now[n["id"], "audiobook"]["cover"] == book["cover"] and not now[a["id"], "audiobook"]["own"], now
    assert nobody("GET", book["cover"])[0] == 401 and me("GET", "/api/covers/..%2fporterr.db")[0] == 404
    # Asked again, but only fetched when it is another one
    Fake.covers["b_lamp"] = png(30, 40, 9); until("the new cover is there", lambda: size(mine()[n["id"], "book"]) == (30, 40))
    # A picture beside the files, then the one Audiobookshelf has, then none again
    (at / "cover.jpg").write_bytes(png(50, 50, 1)); until("the picture is there", lambda: mine()[a["id"], "audiobook"]["own"]); assert size(mine()[a["id"], "audiobook"]) == (50, 50)
    Fake.abs_items["li_6"] = {"relPath": "Bo Reed/Lamp", "metadata": {"title": "Lamp", "authors": [{"name": "Bo Reed"}], "series": []}}; Fake.covers["li_6"] = png(60, 60, 1)
    until("Audiobookshelf's is there", lambda: size(mine()[a["id"], "audiobook"]) == (60, 60))
    Fake.covers.clear(); (at / "cover.jpg").unlink(); until("they are gone", lambda: not any(r["own"] for r in mine().values())); settled()
    until("the copies are gone", lambda: settled() and not list((TMP / "data/covers").iterdir()))
    del Fake.abs_items["li_6"]; Fake.imports.pop("b_lamp"); settled()
    # The icon needs no sign-in
    for name in ("icon", "icon-light", "icon-dark"):
        with urllib.request.urlopen(f"{me.base}/{name}.svg") as r: assert r.headers["content-type"] == "image/svg+xml" and b"<svg" in r.read(200), name
    print("covers ok")


def assistant(F, me, bob, conn, a, k, n):
    """It suggests, a person decides, and what it did can be undone."""
    assert ok(me("GET", "/api/assist")) == {"assistant": None, "run": None, "suggestions": []} and "assistant" in me("POST", "/api/assist", {"wish": "tidy up"})[1]["error"]
    assert "Connected" in ok(me("POST", "/api/connections/test", {"type": "openai", "media": [], "settings": {"url": F, "model": "m", "batch": "40"}}))["ok"]
    Fake.asked.clear()
    kav = LIB / "kav"
    for p, d in {"emma_final/emma_final.epub": epub("emma_final", "Austen Jane"), "Emma copy/Emma.epub": epub("Emma", "Jane Austen")}.items(): (kav / p).parent.mkdir(parents=True, exist_ok=True); (kav / p).write_bytes(d)
    Fake.abs_items["li_1"] = {"relPath": "Andy Weir/Project Hail Mary", "metadata": {"title": "PHM", "authors": [{"name": "A Weir"}], "series": [], "publishedYear": "2020"}}
    ok(me("POST", "/api/shelf/read", {})); time.sleep(0.3)
    def quiet(): st = ok(me("GET", "/api/state"))["shelf"]; return not st["reading"] and not st["left"]
    until("the libraries are read", quiet)
    shelf = lambda: ok(me("GET", "/api/shelf"))
    def one(title, lib): found = [r for r in shelf() if r["library_id"] == lib and r["title"] == title]; assert found, (title, shelf()); return found[-1]["id"]  # the newest
    bad, copy, emma, ph, tan = one("emma_final", k["id"]), one("Emma", k["id"]), one("Emma!", k["id"]), one("Project Hail Mary", a["id"]), one("Dune Messiah", n["id"])
    blank = {"title": "", "author": "", "series": "", "number": "", "year": "", "to": "", "keep": 0, "reason": "Because."}
    say = lambda *l: json.dumps({"suggestions": [{**blank, **x} for x in l]})
    Fake.said = [lambda text: "<think>{hm}</think>```json\n" + say(
        {"action": "correct", "ids": [bad], "title": "Emma", "author": "Jane Austen", "year": "1815"},
        {"action": "correct", "ids": [ph], "title": "Project Hail Mary", "author": "Andy Weir", "series": "Hail", "number": "1", "reason": "It is in a series."},
        {"action": "correct", "ids": [tan], "title": "Dune Messiah", "author": "Frank Herbert", "reason": "Nothing new"},
        {"action": "correct", "ids": [tan], "series": "Dune 2"},
        {"action": "remove", "ids": [copy], "keep": emma, "reason": "It is there twice."},
        {"action": "remove", "ids": [tan], "keep": emma, "reason": "not even the same book"},
        {"action": "remove", "ids": [one("Dune Messiah", k["id"])], "keep": tan, "reason": "in another library"},
        {"action": "move", "ids": [ph], "to": "TAN", "reason": "asked for"},
        {"action": "remove", "ids": [emma], "keep": emma}, {"action": "remove", "ids": [99999], "keep": emma},
        {"action": "move", "ids": [emma], "to": "nowhere"}, {"action": "explode", "ids": [emma]},
        {"action": "arrange", "ids": [art], "folder": "Science Fiction/Andy Weir", "reason": "As asked."}, {"action": "arrange", "ids": [tan], "folder": "x"}, {"action": "arrange", "ids": [emma], "folder": "../out"},
        {"action": "advise", "ids": [ph], "reason": "Artemis is missing."}) + "\n```"]
    # A folder named like a download, with what lies beside the recording
    mess = LIB / "abs/Andy Weir - Artemis (2017) 64k {mp3}"; mess.mkdir(); (mess / "1.wav").write_bytes(wav(3)); (mess / "info.txt").write_bytes(b"n"); (mess / "cover.jpg").write_bytes(b"c")
    ok(me("POST", "/api/shelf/read", {})); time.sleep(0.3); until("the libraries are read", quiet); art = next(r["id"] for r in shelf() if r["library_id"] == a["id"] and "Artemis" in r["title"]); assert not [r for r in shelf() if r["title"] == "info"]
    ok(me("PUT", "/api/shelf/meta", {"ids": [art], "meta": {"title": "Artemis", "authors": ["Andy Weir"]}}))
    # Without a model, Porterr suggests what it finds out by itself
    Fake.books["b_phm"] = ("Project Hail Mary", "Andy Weir", b"")
    ok(me("POST", "/api/assist", {})); view = lambda: ok(me("GET", "/api/assist")); until("it is done looking", lambda: not view()["run"]["working"])
    own = {(x["kind"], x["titles"][0]["title"]): x for x in view()["suggestions"]}; assert not Fake.asked and {("copy", "PHM"), ("remove", "Emma!"), ("arrange", "Artemis")} <= set(own) and {k for k, _ in own} == {"copy", "remove", "arrange"}, own
    x = own["copy", "PHM"]; assert x["to"]["library"] == "Tandem" and "without a recording" in x["why"] and own["remove", "Emma!"]["keep"]["title"] == "Emma", x
    ok(me("POST", f"/api/assist/{x['id']}", {})); x = until("it is sent", lambda: next((y for y in view()["suggestions"] if y["id"] == x["id"] and y["state"] == "done"), None)); assert "which e-book" in x["result"], x
    i = max(i["id"] for i in ok(me("GET", "/api/state"))["items"]); until("it asks", lambda: ok(me("GET", f"/api/items/{i}"))["state"] == "review"); ok(me("DELETE", f"/api/items/{i}")); Fake.books.pop("b_phm")
    # It moves the files, makes the folders, and can put all of it back
    x = own["arrange", "Artemis"]; old = "Andy Weir - Artemis (2017) 64k {mp3}"; tidy = LIB / "abs/Andy Weir/Artemis"; assert sorted(x["files"]) == [[f"{old}/{f}", f"Andy Weir/Artemis/{f}"] for f in ("1.wav", "cover.jpg", "info.txt")] and "like a download" in x["why"], x
    finish = lambda x: until("it is carried out", lambda: next((y for y in view()["suggestions"] if y["id"] == x["id"] and y["state"] in ("done", "failed")), None))
    ok(me("POST", f"/api/assist/{x['id']}", {})); x = finish(x); assert x["state"] == "done" and "Andy Weir/Artemis" in x["result"] and sorted(f.name for f in tidy.iterdir()) == ["1.wav", "cover.jpg", "info.txt"] and not mess.exists(), x
    time.sleep(0.3); until("the libraries are read", quiet); r = next(r for r in shelf() if r["id"] == art); assert (r["title"], r["state"], r["files"]) == ("Artemis", "set", 2), r
    ok(me("POST", f"/api/assist/{x['id']}/undo", {})); assert (mess / "info.txt").exists() and not tidy.exists(); time.sleep(0.3); until("the libraries are read", quiet); assert [r["title"] for r in shelf() if r["id"] == art] == ["Artemis"]
    c = ok(conn("openai", [], url=F, model="m", batch="1000"))
    assert bob("GET", "/api/assist")[0] == 403 and bob("POST", "/api/assist", {})[0] == 403
    look = lambda **f: (ok(me("POST", "/api/assist", f)), until("it is done looking", lambda: not view()["run"]["working"]))
    look(wish="tidy | up"); v = view(); assert not v["run"]["error"], v
    prompt = Fake.asked[0]["messages"][1]["content"]; assert "tidy | up" in prompt and f"{bad}" in prompt and Fake.asked[0]["response_format"]["type"] == "json_schema"
    got = sorted((x["kind"], x["titles"][0]["title"]) for x in v["suggestions"] if x["state"] == "open")
    # With a wish, another library's copy may go too. It is still only a suggestion.
    assert got == [("advise", "PHM"), ("arrange", "Artemis"), ("correct", "Dune Messiah"), ("correct", "PHM"), ("correct", "emma_final"), ("move", "PHM"), ("remove", "Dune Messiah"), ("remove", "Emma")], got
    pick = lambda kind, title: next(x for x in view()["suggestions"] if (x["kind"], x["titles"][0]["title"] if x["titles"] else (x["meta"] or {}).get("title")) == (kind, title))
    assert (kav / "Emma copy/Emma.epub").exists() and Fake.abs_items["li_1"]["metadata"]["title"] == "PHM", "suggesting changes nothing"
    def do(x):
        ok(me("POST", f"/api/assist/{x['id']}", {}))
        return until("it is carried out", lambda: next((y for y in view()["suggestions"] if y["id"] == x["id"] and y["state"] in ("done", "failed")), None))
    x = do(pick("arrange", "Artemis")); assert (LIB / "abs/Science Fiction/Andy Weir/Artemis/1.wav").exists() and x["undo"], x; assert "audiobooks as {authors}" in prompt
    ok(me("POST", f"/api/assist/{x['id']}/undo", {})); shutil.rmtree(mess)
    # In an EPUB
    old = (kav / "emma_final/emma_final.epub").read_bytes(); x = do(pick("correct", "emma_final")); assert x["state"] == "done" and x["undo"], x
    opf = zipfile.ZipFile(kav / "emma_final/emma_final.epub").read("o.opf").decode(); assert "<dc:title>Emma</dc:title>" in opf and "Jane Austen" in opf, opf
    ok(me("POST", f"/api/assist/{x['id']}/undo", {})); assert (kav / "emma_final/emma_final.epub").read_bytes() == old and one("emma_final", k["id"]) == bad
    # In Audiobookshelf and Tandem
    x = do(pick("correct", "PHM")); assert x["state"] == "done", x
    assert Fake.abs_items["li_1"]["metadata"]["series"] == [{"name": "Hail", "sequence": "1"}] and Fake.abs_items["li_1"]["metadata"]["title"] == "Project Hail Mary"
    ok(me("POST", f"/api/assist/{x['id']}/undo", {})); assert Fake.abs_items["li_1"]["metadata"]["title"] == "PHM" and Fake.abs_items["li_1"]["metadata"]["series"] == []
    x = do(pick("correct", "Dune Messiah")); assert x["state"] == "done" and any(m == "PATCH" and p == "/api/v1/admin/books/b_mess" and (json.loads(b)["series"], json.loads(b)["series_index"]) == ("Dune", 2) for m, p, b in Fake.seen), x
    # Removing keeps the files aside
    twin = (kav / "Emma copy/Emma.epub").read_bytes(); x = do(pick("remove", "Emma")); assert x["state"] == "done" and x["undo"], x
    assert not (kav / "Emma copy").exists() and (kav / "Emma!/Emma!.epub").exists() and any(p.name == "Emma.epub.removed" for p in kav.rglob("*"))
    until("it left the shelf", lambda: not any(r["id"] == copy for r in shelf()))
    ok(me("POST", f"/api/assist/{x['id']}/undo", {})); assert (kav / "Emma copy/Emma.epub").read_bytes() == twin
    # What was dismissed or undone does not come back, and copies in two libraries are fine
    beat = ok(me("GET", "/api/state"))["assist"]; ok(me("DELETE", f"/api/assist/{pick('advise', 'PHM')['id']}")); assert ok(me("GET", "/api/state"))["assist"] > beat, "open pages hear of it"
    ok(me("POST", "/api/shelf/read", {})); time.sleep(0.3); until("the libraries are read", quiet)
    Fake.said = [Fake.said[0]]; Fake.asked.clear(); look(); left = [(x["kind"], x["titles"][0]["title"]) for x in view()["suggestions"] if x["state"] == "open"]
    assert left == [("remove", "Emma!")], left  # which Porterr says itself
    # A last copy never goes because of a stale suggestion
    copy = one("Emma", k["id"]); emma = one("Emma!", k["id"])
    Fake.said = [lambda t: say({"action": "remove", "ids": [copy], "keep": emma, "reason": "again", "year": "1"}, {"action": "remove", "ids": [emma], "keep": copy})]; Fake.asked.clear(); look()
    x = next(x for x in view()["suggestions"] if x["state"] == "open" and x["kind"] == "remove"); gone = x["keep"]["path"]
    (kav / gone).rename(TMP / "elsewhere"); y = do(x); assert y["state"] == "failed" and "nothing was removed" in y["result"], y
    (TMP / "elsewhere").rename(kav / gone)
    # By hand on the Library page
    assert bob("PUT", "/api/shelf/meta", {"ids": [ph], "meta": {"title": "x"}, "apps": True})[0] == 403
    r = ok(me("PUT", "/api/shelf/meta", {"ids": [ph], "meta": {"title": "Hail Mary", "authors": ["Andy Weir"]}, "apps": True})); assert "Audiobookshelf" in r["said"] and Fake.abs_items["li_1"]["metadata"]["title"] == "Hail Mary", r
    # A model that fails or babbles is an error, not a crash
    Fake.model_down = True; look(); assert "500" in view()["run"]["error"], view()["run"]
    Fake.model_down = False; Fake.said = [lambda t: "I would rather not."] * 9; Fake.asked.clear()
    # How hard it thinks: nothing is said unless someone chooses, and a server that refuses it says so
    look(); assert "reasoning_effort" not in Fake.asked[-1] and "chat_template_kwargs" not in Fake.asked[-1]
    think = lambda e: me("PUT", f"/api/connections/{c['id']}", {"type": "openai", "name": "AI", "media": [], "settings": {"url": F, "model": "m", "batch": "1000", "effort": e}})
    ok(think("none")); look(); assert (Fake.asked[-1]["reasoning_effort"], Fake.asked[-1]["chat_template_kwargs"]["enable_thinking"], Fake.asked[-1]["response_format"]["type"]) == ("none", False, "json_schema"), Fake.asked[-1]
    Fake.strict_server = True; ok(think("high")); look(); assert Fake.asked[-1]["reasoning_effort"] == "high" and "chat_template_kwargs" not in Fake.asked[-1] and "response_format" in Fake.asked[-1]; Fake.strict_server = False
    ok(think("xhigh")); look(); assert "reasoning effort" in view()["run"]["error"] and "xhigh is not supported" in view()["run"]["error"], view()["run"]; assert think("huge")[0] == 400
    ok(me("PUT", f"/api/connections/{c['id']}", {"type": "openai", "name": "AI", "media": [], "settings": {"url": F, "model": "m", "batch": "5"}})); look(); assert "larger model" in view()["run"]["error"], view()["run"]
    ok(me("DELETE", f"/api/connections/{c['id']}")); assert view()["assistant"] is None
    shutil.rmtree(kav / "Emma copy"); shutil.rmtree(kav / "emma_final")
    print("assistant ok")


def folders(me, bob):
    r = ok(me("GET", f"/api/folders?path={LIB}")); assert r["found"] and {"abs", "kav", "stu"} <= set(r["folders"]), r
    r = ok(me("GET", f"/api/folders?path={LIB}/kavi")); assert not r["found"] and r["path"] == str(LIB), r
    assert bob("GET", "/api/folders?path=/")[0] == 403 and me("GET", "/api/folders?path=etc")[0] == 400
    print("folders ok")


if __name__ == "__main__":
    main()
    print("all ok")
