#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Download the official libwebp Windows tools (cwebp.exe + gif2webp.exe) into ../tools/.

Run from anywhere:
    python scripts/fetch_tools.py

Downloads the latest stable libwebp Windows x64 zip from Google's official release
storage and extracts only cwebp.exe and gif2webp.exe. No third-party mirrors.
"""
import io
import os
import re
import sys
import urllib.request
import zipfile

BASE = "https://storage.googleapis.com/downloads.webmproject.org/releases/webp/"
INDEX_URL = BASE + "index.html"
WANTED = {"cwebp.exe", "gif2webp.exe"}


def main():
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    out_dir = os.path.join(root, "tools")
    os.makedirs(out_dir, exist_ok=True)
    if WANTED.issubset({f.lower() for f in os.listdir(out_dir)}):
        print("tools already present in:", out_dir)
        return

    print("Fetching release index:", INDEX_URL)
    req = urllib.request.Request(INDEX_URL, headers={"User-Agent": "webp-forge-setup"})
    html = urllib.request.urlopen(req, timeout=30).read().decode("utf-8", "ignore")
    links = re.findall(r'href="([^"]+)"', html)
    cands = [l for l in links
             if l.lower().endswith(".zip") and "win" in l.lower()
             and ("x64" in l.lower() or "x86_64" in l.lower())
             and "-rc" not in l.lower() and "no-wic" not in l.lower()]
    if not cands:
        raise SystemExit("No Windows x64 libwebp zip found on the official release page.")

    def ver_key(u):
        m = re.search(r"libwebp-(\d+(?:\.\d+)+)-", u)
        return tuple(int(x) for x in m.group(1).split(".")) if m else (0,)

    url = max(cands, key=ver_key)
    if url.startswith("//"):
        url = "https:" + url
    elif url.startswith("/"):
        url = "https://storage.googleapis.com" + url
    elif not url.startswith("http"):
        url = BASE + url
    print("Downloading:", os.path.basename(url))
    req = urllib.request.Request(url, headers={"User-Agent": "webp-forge-setup"})
    data = urllib.request.urlopen(req, timeout=120).read()
    print(f"  {len(data) / 1048576:.2f} MB downloaded")

    extracted = []
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        for name in z.namelist():
            base = os.path.basename(name)
            if base.lower() in WANTED:
                target = os.path.join(out_dir, base.lower())
                with open(target, "wb") as f:
                    f.write(z.read(name))
                extracted.append(base.lower())
                print("  extracted ->", os.path.relpath(target, root), f"({os.path.getsize(target) / 1024:.0f} KB)")
    missing = WANTED - set(extracted)
    if missing:
        raise SystemExit("Missing tools in archive: " + ", ".join(sorted(missing)))
    print("Done. Tools are in:", out_dir)


if __name__ == "__main__":
    main()
