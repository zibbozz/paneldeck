#!/usr/bin/env python3
"""PDFium für die PDF-Ansicht (#523) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Quelle: die V8-Builds einer gepinnten Woche von github.com/bblanchon/pdfium-binaries (tools/pdfium.json). Die App lädt
die Bibliothek nur per absolutem Pfad aus ihrem Programmordner und nur, wenn ihr SHA-256 zu files[<plattform>].sha256
passt (src/pdf/engine.rs, eingebaut per include_str). Ein leerer Hash heißt: nicht gepinnt, nichts wird geladen.

Verwendung (immer mit PYTHONUTF8=1):
  python tools/pdfium.py fetch [<plattform> ...] [--update-files]
        Archive in den Cache laden (je Plattform ein eigener neuer Ordner), gegen den gepinnten GitHub-Digest und die
        Größe prüfen, die Bibliothek sicher auspacken und ihren SHA-256 zeigen; --update-files trägt ihn in
        tools/pdfium.json → files ein (danach neu bauen: der Pin ist in die .exe eingebaut)
  python tools/pdfium.py stage <plattform> <ordner>
        Bibliothek (gegen files[].sha256 geprüft) und LICENSE-PDFium.txt nach <ordner> kopieren – z. B. neben
        paneldeck.exe (Installer/ZIP) oder nach target/release für eigene Tests
  python tools/pdfium.py pin <build>
        archives[] (URL, Größe, Digest) für einen neuen Build aus der GitHub-API holen (gh api), files[].sha256 leeren –
        bei jedem Paneldeck-Release erneuern (Entscheidung M)
  python tools/pdfium.py selftest
        Prüfungen ohne Netz (Aufbau von tools/pdfium.json, Quellen, Plattformnamen wie in src/pdf/engine.rs)

Cache: PANELDECK_PDFIUM_CACHE, sonst E:\\paneldeck-test\\pdfium-cache (Windows) bzw. ~/.cache/paneldeck-pdfium.
"""
import hashlib
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONF = ROOT / "tools" / "pdfium.json"
UA = "paneldeck-pdfium-build"
REPO = "bblanchon/pdfium-binaries"
ALLOWED = (f"https://github.com/{REPO}/releases/download/", "https://objects.githubusercontent.com/", "https://release-assets.githubusercontent.com/")
PLATFORMS = {
    "windows-x64": ("pdfium-v8-win-x64.tgz", "bin/pdfium.dll", "pdfium.dll"),
    "linux-x64": ("pdfium-v8-linux-x64.tgz", "lib/libpdfium.so", "libpdfium.so"),
    "linux-arm64": ("pdfium-v8-linux-arm64.tgz", "lib/libpdfium.so", "libpdfium.so"),
    "macos-arm64": ("pdfium-v8-mac-arm64.tgz", "lib/libpdfium.dylib", "libpdfium-arm64.dylib"),   # je Architektur: das Universal-Bündel trägt beide
    "macos-x64": ("pdfium-v8-mac-x64.tgz", "lib/libpdfium.dylib", "libpdfium-x86_64.dylib"),   # je Architektur: das Universal-Bündel trägt beide
}


def sha256(b):
    return hashlib.sha256(b).hexdigest()


def cache_dir():
    c = os.environ.get("PANELDECK_PDFIUM_CACHE")
    if c:
        return pathlib.Path(c)
    # Build-Rechner des Projekts; sonst (z. B. Windows-Runner von GitHub Actions ohne Laufwerk E:) der Cache im Profil.
    if os.name == "nt" and pathlib.Path(r"E:\paneldeck-test").is_dir():
        return pathlib.Path(r"E:\paneldeck-test\pdfium-cache")
    return pathlib.Path.home() / ".cache" / "paneldeck-pdfium"


def load():
    return json.loads(CONF.read_text(encoding="utf-8"))


def save(conf):
    CONF.write_text(json.dumps(conf, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")


def archive(conf, platform):
    for a in conf["archives"]:
        if a["platform"] == platform:
            return a
    sys.exit(f"{platform}: kein Archiv in tools/pdfium.json")


def archive_path(conf, a):
    return cache_dir() / conf["build"].replace("/", "-") / a["platform"] / a["asset"]


def get(url):
    if not url.startswith(ALLOWED[0]):
        sys.exit(f"Quelle nicht erlaubt (nur die Releases von {REPO}): {url}")
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=300) as r:
        if not r.geturl().startswith(ALLOWED):
            sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {r.geturl()}")
        return r.read()


def verify(a, data):
    h = sha256(data)
    if h != a["sha256"]:
        sys.exit(f"{a['asset']}: SHA-256 {h} passt nicht zum gepinnten Digest {a['sha256']}")
    if a.get("size") and len(data) != a["size"]:
        sys.exit(f"{a['asset']}: Größe {len(data)} statt {a['size']}")


def member(data, name):
    """Eine Datei aus dem Archiv lesen (nur reguläre Dateien, kein Auspacken auf die Platte)."""
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as t:
        for m in t.getmembers():
            n = m.name[2:] if m.name.startswith("./") else m.name
            if n == name:
                if not m.isreg():
                    sys.exit(f"{name}: keine reguläre Datei im Archiv")
                return t.extractfile(m).read()
    sys.exit(f"{name} fehlt im Archiv")


def license_text(data):
    """LICENSE-PDFium.txt: die Lizenz von pdfium-binaries und alle Lizenztexte aus licenses/ des Archivs (PDFium und die
    eingebauten Bibliotheken) in einer Datei, jede mit Überschrift."""
    parts = [("pdfium-binaries (LICENSE)", member(data, "LICENSE"))]
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as t:
        for m in sorted(t.getmembers(), key=lambda m: m.name):
            n = m.name[2:] if m.name.startswith("./") else m.name
            if m.isreg() and n.startswith("licenses/") and "/" not in n[len("licenses/"):] and m.size <= 1 << 20:
                parts.append((n, t.extractfile(m).read()))
    if len(parts) < 2:
        sys.exit("licenses/ fehlt im Archiv")
    out = []
    for name, body in parts:
        out.append(f"===== {name} =====\n".encode() + body.rstrip() + b"\n\n")
    return b"".join(out)


def fetch(platforms, update):
    conf = load()
    for pf in platforms or [a["platform"] for a in conf["archives"]]:
        a = archive(conf, pf)
        p = archive_path(conf, a)
        if p.is_file():
            data = p.read_bytes()
        else:
            p.parent.mkdir(parents=True, exist_ok=True)
            other = [f.name for f in p.parent.iterdir() if f.name != p.name + ".part"]
            if other:
                sys.exit(f"{p.parent} enthält schon anderes ({', '.join(other)}) – Ordner prüfen und leeren")
            data = get(a["url"])
            verify(a, data)
            part = p.with_name(p.name + ".part")
            part.write_bytes(data)
            part.replace(p)
        verify(a, data)
        lib = member(data, a["member"])
        h = sha256(lib)
        pinned = conf["files"][pf]["sha256"]
        state = "pinned" if pinned == h else ("NOT PINNED" if not pinned else f"MISMATCH (pinned {pinned})")
        print(f"{pf}: {a['member']} {len(lib) // 1024} KB sha256 {h} – {state}")
        if update and pinned != h:
            conf["files"][pf]["sha256"] = h
    if update:
        save(conf)
        print("tools/pdfium.json aktualisiert – neu bauen, der Pin ist in die .exe eingebaut")


def stage(pf, out):
    conf = load()
    a = archive(conf, pf)
    p = archive_path(conf, a)
    if not p.is_file():
        sys.exit(f"{a['asset']} fehlt im Cache – zuerst: python tools/pdfium.py fetch {pf}")
    data = p.read_bytes()
    verify(a, data)
    lib = member(data, a["member"])
    want = conf["files"][pf]["sha256"]
    if not want or sha256(lib) != want:
        sys.exit(f"{pf}: Bibliothek passt nicht zu files[].sha256 – zuerst fetch --update-files")
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / conf["files"][pf]["file"]).write_bytes(lib)
    (out / "LICENSE-PDFium.txt").write_bytes(license_text(data))
    print(f"{pf}: {conf['files'][pf]['file']} und LICENSE-PDFium.txt nach {out}")


def pin(build):
    gh = shutil.which("gh") or r"C:\Program Files\GitHub CLI\gh.exe"
    tag = build if build.startswith("chromium/") else f"chromium/{build}"
    raw = subprocess.run([gh, "api", f"repos/{REPO}/releases/tags/{tag}"], check=True, capture_output=True, text=True).stdout
    rel = json.loads(raw)
    assets = {x["name"]: x for x in rel["assets"]}
    conf = load()
    conf["build"] = tag
    conf["release"] = rel.get("name", tag)
    for a in conf["archives"]:
        x = assets.get(a["asset"])
        if not x or not str(x.get("digest", "")).startswith("sha256:"):
            sys.exit(f"{a['asset']}: fehlt im Release oder ohne Digest")
        a["url"] = f"https://github.com/{REPO}/releases/download/{tag}/{a['asset']}"
        a["size"] = x["size"]
        a["sha256"] = x["digest"].split(":", 1)[1]
    for f in conf["files"].values():
        f["sha256"] = ""
    save(conf)
    print(f"{tag} gepinnt – jetzt: python tools/pdfium.py fetch --update-files")


def selftest():
    conf = load()
    assert conf["build"].startswith("chromium/"), "build"
    seen = set()
    for a in conf["archives"]:
        pf = a["platform"]
        assert pf in PLATFORMS, pf
        asset, mem, file = PLATFORMS[pf]
        assert a["asset"] == asset and a["member"] == mem, pf
        assert a["url"] == f"https://github.com/{REPO}/releases/download/{conf['build']}/{asset}", a["url"]
        assert len(a["sha256"]) == 64 and int(a["sha256"], 16) >= 0, pf
        assert conf["files"][pf]["file"] == file, pf
        h = conf["files"][pf]["sha256"]
        assert h == "" or (len(h) == 64 and int(h, 16) >= 0), pf
        seen.add(pf)
    assert seen == set(conf["files"]), "files und archives passen nicht zusammen"
    engine = (ROOT / "src" / "pdf" / "engine.rs").read_text(encoding="utf-8")
    for pf in seen:
        assert f'"{pf}"' in engine, f"{pf} fehlt in src/pdf/engine.rs platform()"
    pinned = [pf for pf in seen if conf["files"][pf]["sha256"]]
    print(f"selftest ok ({conf['build']}, {len(seen)} Plattformen, gepinnte Bibliotheken: {', '.join(sorted(pinned)) or 'keine'})")


def main():
    a = sys.argv[1:]
    if not a:
        sys.exit(__doc__)
    cmd, rest = a[0], a[1:]
    if cmd == "fetch":
        fetch([x for x in rest if not x.startswith("--")], "--update-files" in rest)
    elif cmd == "stage" and len(rest) == 2:
        stage(rest[0], rest[1])
    elif cmd == "pin" and len(rest) == 1:
        pin(rest[0])
    elif cmd == "selftest":
        selftest()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
