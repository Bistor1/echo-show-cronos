#!/usr/bin/env python3
"""Spotifast desk pad for the Echo Show. Localhost only; the Show reaches it over adb reverse."""

import json
import subprocess
import threading
import time
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlparse

ROOT = Path(__file__).resolve().parent
HOST = "127.0.0.1"
PORT = 8765
PAD_PATH = ROOT / "pad.json"
ART_HOSTS = {"i.scdn.co", "mosaic.scdn.co", "image-cdn-ak.spotifycdn.com", "image-cdn-fa.spotifycdn.com"}
OPS = {
    "play-pause": ["spotifast", "play-pause"],
    "previous": ["spotifast", "previous"],
    "next": ["spotifast", "next"],
    "like": ["spotifast", "like"],
    "volume-down": ["spotifast", "volume-down"],
    "volume-up": ["spotifast", "volume-up"],
    "mute": ["spotifast", "mute"],
    "shuffle": ["spotifast", "shuffle"],
    "repeat": ["spotifast", "repeat"],
    "show": ["spotifast", "show"],
}

lock = threading.Lock()
art_cache = {}
now_cache = {"at": 0.0, "body": None}


def span(raw, key):
    try:
        n = int(raw.get(key) or 1)
    except (TypeError, ValueError):
        n = 1
    return min(3, max(1, n))


def normalize_button(raw):
    kind = raw.get("kind") or ("command" if raw.get("cmd") and not raw.get("op") else "spotifast")
    if kind not in ("spotifast", "command"):
        raise ValueError("bad button kind")
    label = str(raw.get("label") or "").strip()
    if not label or len(label) > 24:
        raise ValueError("button label must be 1-24 characters")
    bid = str(raw.get("id") or "").strip()
    if not bid or len(bid) > 40 or any(c for c in bid if not (c.isalnum() or c in "-_")):
        raise ValueError("bad button id")
    item = {"id": bid, "label": label, "kind": kind, "w": span(raw, "w"), "h": span(raw, "h")}
    icon = str(raw.get("icon") or "").strip()
    if icon and len(icon) <= 24 and all(c.isalnum() or c == "-" for c in icon):
        item["icon"] = icon
    if kind == "spotifast":
        op = str(raw.get("op") or "")
        if op not in OPS:
            raise ValueError("unknown Spotifast action")
        item["op"] = op
    else:
        cmd = str(raw.get("cmd") or "").strip()
        if not cmd or len(cmd) > 400 or "\n" in cmd or "\x00" in cmd:
            raise ValueError("shell command must be one line, up to 400 characters")
        item["cmd"] = cmd
    return item


def normalize_page(raw, index):
    name = str(raw.get("name") or f"Page {index + 1}").strip()[:20] or f"Page {index + 1}"
    pid = str(raw.get("id") or f"page-{index + 1}").strip()
    if not pid or len(pid) > 40 or any(c for c in pid if not (c.isalnum() or c in "-_")):
        raise ValueError("bad page id")
    buttons = raw.get("buttons") or []
    if not isinstance(buttons, list) or len(buttons) > 24:
        raise ValueError("a page needs 0-24 buttons")
    try:
        columns = int(raw.get("columns") or 4)
    except (TypeError, ValueError):
        columns = 4
    return {
        "id": pid,
        "name": name,
        "columns": min(6, max(2, columns)),
        "buttons": [normalize_button(b) for b in buttons],
    }


def load_pad():
    data = json.loads(PAD_PATH.read_text())
    raw_pages = data.get("pages")
    if not isinstance(raw_pages, list):
        raw_pages = [{
            "id": "main",
            "name": "Main",
            "columns": data.get("columns") or 4,
            "buttons": data.get("buttons") or [],
        }]
    if not raw_pages or len(raw_pages) > 8:
        raise ValueError("need 1-8 pages")
    pages = [normalize_page(p, i) for i, p in enumerate(raw_pages)]
    ids = [b["id"] for p in pages for b in p["buttons"]]
    if len(ids) != len(set(ids)):
        raise ValueError("button ids must be unique")
    pids = [p["id"] for p in pages]
    if len(pids) != len(set(pids)):
        raise ValueError("page ids must be unique")
    return {"title": str(data.get("title") or "Spotifast")[:40], "pages": pages}


def all_buttons(pad=None):
    pad = pad or load_pad()
    return [b for p in pad["pages"] for b in p["buttons"]]


def save_pad(payload):
    if not isinstance(payload, dict):
        raise ValueError("pad must be an object")
    if "pages" not in payload and isinstance(payload.get("buttons"), list):
        payload = {
            "title": payload.get("title"),
            "pages": [{
                "id": "main",
                "name": "Main",
                "columns": payload.get("columns") or 4,
                "buttons": payload["buttons"],
            }],
        }
    pages = payload.get("pages")
    if not isinstance(pages, list) or not pages or len(pages) > 8:
        raise ValueError("need 1-8 pages")
    clean = {
        "title": str(payload.get("title") or "Spotifast")[:40],
        "pages": [normalize_page(p, i) for i, p in enumerate(pages)],
    }
    ids = [b["id"] for p in clean["pages"] for b in p["buttons"]]
    if len(ids) != len(set(ids)):
        raise ValueError("button ids must be unique")
    pids = [p["id"] for p in clean["pages"]]
    if len(pids) != len(set(pids)):
        raise ValueError("page ids must be unique")
    tmp = PAD_PATH.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(clean, indent=2) + "\n")
    tmp.replace(PAD_PATH)
    return clean


def spotifast_now():
    now = time.monotonic()
    with lock:
        if now_cache["body"] is not None and now - now_cache["at"] < 0.4:
            return now_cache["body"]
    try:
        proc = subprocess.run(
            ["spotifast", "now-playing", "--raw"],
            check=True,
            capture_output=True,
            text=True,
            timeout=3,
        )
    except (subprocess.SubprocessError, FileNotFoundError):
        body = {"ok": False, "state": "offline", "title": "Spotifast isn't running"}
    else:
        parts = proc.stdout.rstrip("\n").split("\t")
        if len(parts) < 12:
            body = {"ok": False, "state": "offline", "title": "Spotifast returned an unexpected line"}
        else:
            art = parts[9] if urlparse(parts[9]).hostname in ART_HOSTS else ""
            body = {
                "ok": True,
                "state": parts[0],
                "title": parts[1],
                "artists": parts[2],
                "album": parts[3],
                "position_ms": int(parts[4] or 0),
                "duration_ms": int(parts[5] or 0),
                "volume": int(parts[6] or 0),
                "shuffle": parts[7] == "on",
                "repeat": parts[8],
                "art": "/art?u=" + urllib.parse.quote(art, safe="") if art else "",
                "saved": parts[10] in ("yes", "true", "saved"),
                "device": parts[11],
            }
    with lock:
        now_cache["at"] = time.monotonic()
        now_cache["body"] = body
    return body


def seek_to(seconds):
    seconds = int(seconds)
    if seconds < 0 or seconds > 60 * 60:
        raise ValueError("bad position")
    subprocess.run(
        ["spotifast", "seek-to", str(seconds)],
        check=True,
        capture_output=True,
        text=True,
        timeout=4,
    )
    with lock:
        now_cache["at"] = 0


lyric_cache = {}


def _lrc_lines(text):
    lines = []
    for raw in (text or "").splitlines():
        raw = raw.strip()
        if not raw.startswith("["):
            continue
        stamp, _, rest = raw.partition("]")
        bits = stamp[1:].split(":")
        if len(bits) < 2:
            continue
        try:
            mins = int(bits[0])
            sec = float(bits[1])
        except ValueError:
            continue
        lines.append({"at_ms": int((mins * 60 + sec) * 1000), "text": rest.strip()})
    lines.sort(key=lambda row: row["at_ms"])
    return [row for row in lines if row["text"]]


def _lrclib(url, query):
    req = urllib.request.Request(
        url + "?" + urllib.parse.urlencode(query),
        headers={"User-Agent": "EchoPad/1.0 (local desk pad)"},
    )
    with urllib.request.urlopen(req, timeout=8) as resp:
        return json.loads(resp.read().decode())


def fetch_lyrics(title, artists, album, duration_ms):
    title = (title or "").strip()
    artists = (artists or "").strip()
    album = (album or "").strip()
    duration_s = max(0, int((duration_ms or 0) / 1000))
    key = (title.lower(), artists.lower(), album.lower(), duration_s)
    with lock:
        hit = lyric_cache.get(key)
    if hit:
        return hit
    body = {"ok": False, "title": title, "lines": [], "plain": ""}
    if not title:
        return body
    try:
        got = _lrclib("https://lrclib.net/api/get", {
            "track_name": title,
            "artist_name": artists.split(",")[0].strip(),
            "album_name": album,
            "duration": str(duration_s),
        })
    except Exception:
        got = None
    if not isinstance(got, dict) or not (got.get("syncedLyrics") or got.get("plainLyrics")):
        try:
            found = _lrclib("https://lrclib.net/api/search", {"track_name": title})
        except Exception:
            found = []
        best = None
        best_score = -1
        artist_bits = [part.strip().lower() for part in artists.replace(",", " ").split() if len(part.strip()) > 2]
        for item in found if isinstance(found, list) else []:
            artist = (item.get("artistName") or "").lower()
            if artist_bits and not any(bit in artist for bit in artist_bits):
                continue
            delta = abs(float(item.get("duration") or 0) - duration_s)
            if duration_s and delta > 8:
                continue
            score = 0
            if item.get("syncedLyrics"):
                score += 20
            elif item.get("plainLyrics"):
                score += 5
            if delta <= 3:
                score += 40
            elif delta <= 8:
                score += 15
            score += 12 * sum(1 for bit in artist_bits if bit in artist)
            if (item.get("trackName") or "").lower() == title.lower():
                score += 25
            if score > best_score:
                best, best_score = item, score
        got = best if best_score >= 40 else None
    if isinstance(got, dict):
        lines = _lrc_lines(got.get("syncedLyrics") or "")
        plain = (got.get("plainLyrics") or "").strip()
        if lines or plain:
            last = lines[-1]["at_ms"] if lines else 0
            source_ms = int(float(got.get("duration") or 0) * 1000)
            if lines and source_ms and last < source_ms * 0.5:
                lines = []
            if lines or plain:
                body = {"ok": True, "title": title, "lines": lines, "plain": plain, "source_ms": source_ms}
    with lock:
        lyric_cache[key] = body
    return body


def fetch_art(url):
    host = urlparse(url).hostname
    if urlparse(url).scheme != "https" or host not in ART_HOSTS:
        return None
    with lock:
        hit = art_cache.get(url)
    if hit and time.monotonic() - hit[0] < 600:
        return hit[1], hit[2]
    req = urllib.request.Request(url, headers={"User-Agent": "echo-pad"})
    with urllib.request.urlopen(req, timeout=8) as resp:
        data = resp.read(2_000_000)
        ctype = resp.headers.get("Content-Type", "image/jpeg").split(";")[0]
    if not ctype.startswith("image/"):
        return None
    with lock:
        art_cache[url] = (time.monotonic(), data, ctype)
    return data, ctype


def run_button(item):
    if item["kind"] == "spotifast":
        argv = OPS[item["op"]]
        shell = False
    else:
        argv = item["cmd"]
        shell = True
    subprocess.run(argv, shell=shell, check=True, timeout=8, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        print("%s - %s" % (self.address_string(), fmt % args), flush=True)

    def _send(self, code, body, ctype):
        data = body if isinstance(body, bytes) else body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def _json(self, code, obj):
        self._send(code, json.dumps(obj), "application/json")

    def do_GET(self):
        path = urlparse(self.path).path
        if path in ("/", "/index.html"):
            self._send(200, (ROOT / "desk.html").read_text(), "text/html; charset=utf-8")
            return
        if path == "/edit":
            self._send(200, (ROOT / "edit.html").read_text(), "text/html; charset=utf-8")
            return
        if path == "/api/pad":
            self._json(200, load_pad())
            return
        if path == "/api/now":
            self._json(200, spotifast_now())
            return
        if path == "/api/lyrics":
            now = spotifast_now()
            if not now.get("ok"):
                self._json(200, {"ok": False, "title": "", "lines": [], "plain": ""})
                return
            self._json(200, fetch_lyrics(now.get("title"), now.get("artists"), now.get("album"), now.get("duration_ms")))
            return
        if path == "/art":
            query = urllib.parse.parse_qs(urlparse(self.path).query)
            url = unquote((query.get("u") or [""])[0])
            try:
                got = fetch_art(url)
            except Exception:
                got = None
            if not got:
                self._send(404, b"", "text/plain")
                return
            data, ctype = got
            self._send(200, data, ctype)
            return
        self._send(404, "no", "text/plain")

    def do_POST(self):
        path = urlparse(self.path).path
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        if path == "/api/pad":
            try:
                saved = save_pad(json.loads(raw.decode() or "{}"))
            except (ValueError, json.JSONDecodeError, TypeError) as exc:
                self._json(400, {"error": str(exc)})
                return
            with lock:
                now_cache["at"] = 0
            self._json(200, saved)
            return
        if path == "/api/seek":
            try:
                seconds = int(float(json.loads(raw.decode() or "{}").get("seconds")))
                seek_to(seconds)
            except (ValueError, json.JSONDecodeError, TypeError, subprocess.SubprocessError):
                self._json(400, {"error": "could not seek"})
                return
            self._json(200, {"ok": True, "seconds": seconds})
            return
        if path.startswith("/press/"):
            bid = unquote(path.removeprefix("/press/"))
            match = next((b for b in all_buttons() if b["id"] == bid), None)
            if not match:
                self._send(404, "unknown", "text/plain")
                return
            try:
                run_button(match)
            except subprocess.SubprocessError:
                self._send(500, "fail", "text/plain")
                return
            with lock:
                now_cache["at"] = 0
            self._send(204, b"", "text/plain")
            return
        self._send(404, "no", "text/plain")


def main():
    httpd = ThreadingHTTPServer((HOST, PORT), Handler)
    print(f"echo pad on http://{HOST}:{PORT}/edit", flush=True)
    httpd.serve_forever()


if __name__ == "__main__":
    main()
