#!/usr/bin/env python3
"""Sprachpaket bauen (#368) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Verwendung (immer mit PYTHONUTF8=1):
  python tools/langpack.py pin [name …]        neueste Version + URL je Werkzeug aus der offiziellen Quelle eintragen
                                               (GitHub-Releases des Projekts, nodejs.org, windows.php.net, registry.npmjs.org);
                                               SHA-256 wird beim nächsten fetch neu ermittelt – Änderungen von Hand prüfen
  python tools/langpack.py fetch [name …]      Archive in den Cache laden (je Archiv ein eigener neuer Ordner), gegen die
                                               Prüfsummen des Projekts prüfen (SHASUMS256.txt, .sha256, npm-Integrity) und
                                               gegen das gepinnte sha256; leeres sha256 wird eingetragen
  python tools/langpack.py scan                Cache mit Microsoft Defender prüfen (vor dem ersten Ausführen)
  python tools/langpack.py build <ziel> --version <v> [--paneldeck-ls <exe>]
                                               <ziel>/langpack/ zusammenstellen: tools/<name>/ (ausgepackt, ohne Installer),
                                               tool.json, LICENSE/NOTICE je Werkzeug, pack.json (mit Größe), LICENSES.txt
  python tools/langpack.py content-hash <langpack>
                                               Inhalts-Hash des Pakets (SHA-256 über die sortierten Zeilen "<sha256>  <pfad>" aller Dateien, ohne
                                               .content-sha256/.source-sha256) – genauso rechnet app/update/pack.rs::content_hash; release.sh
                                               schreibt ihn als Kommentarzeile "# paneldeck-langpack-content-sha256 <hex>" in SHA256SUMS.txt
  python tools/langpack.py licenses <langpack> [--check]
                                               LICENSES.txt aus den tool.json erzeugen bzw. prüfen

Cache: PANELDECK_LANGPACK_CACHE, sonst E:\\paneldeck-test\\langpack-cache (Windows) bzw. ~/.cache/paneldeck-langpack.
npm-Pakete: das Archiv wird gegen die Integrity der Registry geprüft, die Abhängigkeiten installiert das npm aus dem
gecachten Node.js (`--ignore-scripts`, nur registry.npmjs.org; npm prüft jede Integrity selbst).
"""
import hashlib
import base64
import io
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONF = ROOT / "tools" / "langpack.json"
UA = "paneldeck-langpack-build"
REGISTRY = "https://registry.npmjs.org"
# fetch --locked (release.sh): nichts nachtragen, alles muss gepinnt sein
LOCKED = False


def cache_dir():
    c = os.environ.get("PANELDECK_LANGPACK_CACHE")
    if c:
        return pathlib.Path(c)
    if os.name == "nt":
        return pathlib.Path(r"E:\paneldeck-test\langpack-cache")
    return pathlib.Path.home() / ".cache" / "paneldeck-langpack"


def content_hash(pack):
    """Inhalts-Hash eines Paketordners (siehe Kopf der Datei): unabhängig von Zeitstempeln und Reihenfolge."""
    pack = pathlib.Path(pack)
    lines = []
    for p in pack.rglob("*"):
        if p.is_file() and not p.is_symlink():
            rel = p.relative_to(pack).as_posix()
            if rel in (".content-sha256", ".source-sha256"):
                continue
            lines.append((rel.encode("utf-8"), hashlib.sha256(p.read_bytes()).hexdigest() if p.stat().st_size < (256 << 20) else file_sha256(p), rel))
    lines.sort(key=lambda x: x[0])
    return hashlib.sha256("".join(f"{h}  {rel}\n" for _, h, rel in lines).encode("utf-8")).hexdigest()


def file_sha256(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def load():
    return json.loads(CONF.read_text(encoding="utf-8"))


def save(conf):
    # eine Zeile je Werkzeug (wie von Hand gepflegt)
    lines = ["{", f'  "format": {conf["format"]},', f'  "comment": {json.dumps(conf["comment"], ensure_ascii=False)},', '  "tools": [']
    tools = conf["tools"]
    for i, t in enumerate(tools):
        lines.append("    " + json.dumps(t, ensure_ascii=False) + ("," if i + 1 < len(tools) else ""))
    lines += ["  ]", "}", ""]
    CONF.write_text("\n".join(lines), encoding="utf-8", newline="\n")


def get(url, accept=None):
    allowed = ("https://api.github.com/", "https://github.com/", "https://objects.githubusercontent.com/", "https://release-assets.githubusercontent.com/",
               "https://raw.githubusercontent.com/", "https://nodejs.org/", "https://windows.php.net/", "https://downloads.php.net/", REGISTRY + "/", "https://download.eclipse.org/")
    if not url.startswith(allowed):
        sys.exit(f"Quelle nicht erlaubt (nur offizielle Upstream-Quellen): {url}")
    headers = {"User-Agent": UA, **({"Accept": accept} if accept else {})}
    if url.startswith("https://api.github.com/") and gh_token():
        headers["Authorization"] = "Bearer " + gh_token()
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=120) as r:
        final = r.geturl()
        if not final.startswith(allowed):
            sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {final}")
        return r.read()


_TOKEN = None


def gh_token():
    """Token von `gh` (falls angemeldet) gegen die Ratengrenze der GitHub-API; wird nie gespeichert oder ausgegeben."""
    global _TOKEN
    if _TOKEN is None:
        _TOKEN = os.environ.get("GITHUB_TOKEN", "")
        if not _TOKEN:
            for gh in ("gh", r"C:\Program Files\GitHub CLI\gh.exe"):
                try:
                    _TOKEN = subprocess.run([gh, "auth", "token"], capture_output=True, text=True, timeout=20).stdout.strip()
                    break
                except Exception:
                    continue
    return _TOKEN


def get_json(url):
    return json.loads(get(url, "application/vnd.github+json" if "api.github.com" in url else None))


def sha256(b):
    return hashlib.sha256(b).hexdigest()


# ---------------------------------------------------------------------------------------------------------------- pin

def pin_one(t):
    s = t["source"]
    kind = s["type"]
    old = t.get("version", "")
    if kind == "github":
        rel = get_json(f"https://api.github.com/repos/{s['repo']}/releases/latest")
        assets = rel["assets"]
        a = next((a for a in assets if re.search(s["asset"], a["name"])), None)
        if not a:
            sys.exit(f"{t['name']}: kein Asset passt zu {s['asset']} in {rel['tag_name']}")
        t["version"] = rel["tag_name"].lstrip("v")
        t["url"] = a["browser_download_url"]
        if s.get("checksum_asset"):
            c = next((c for c in assets if re.search(s["checksum_asset"], c["name"])), None)
            t["checksum_url"] = c["browser_download_url"] if c else ""
        if (a.get("digest") or "").startswith("sha256:"):
            t["upstream_sha256"] = a["digest"][7:]
    elif kind == "nodejs":
        idx = get_json("https://nodejs.org/dist/index.json")
        v = next(r["version"] for r in idx if r["version"].startswith(f"v{s['major']}.") and "win-x64-zip" in r["files"])
        t["version"] = v.lstrip("v")
        t["url"] = f"https://nodejs.org/dist/{v}/node-{v}-win-x64.zip"
        t["checksum_url"] = f"https://nodejs.org/dist/{v}/SHASUMS256.txt"
    elif kind == "php":
        rel = get_json("https://windows.php.net/downloads/releases/releases.json")
        b = rel[s["branch"]]
        z = b[s["flavor"]]["zip"]
        t["version"] = b["version"]
        t["url"] = "https://windows.php.net/downloads/releases/" + z["path"]
        t["upstream_sha256"] = z["sha256"]
    elif kind == "npm":
        meta = get_json(f"{REGISTRY}/{s['package'].replace('/', '%2f')}/latest")
        t["version"] = meta["version"]
        t["url"] = meta["dist"]["tarball"]
        t["integrity"] = meta["dist"].get("integrity", "")
    elif kind == "url":
        print(f"{t['name']}: von Hand pinnen (Seite {s.get('page')}); url, version, sha256 eintragen")
        return
    elif kind == "build":
        return
    if t["version"] != old:
        t["sha256"] = ""
    print(f"{t['name']}: {old or '-'} -> {t['version']}")


# ---------------------------------------------------------------------------------------------------------------- fetch

def archive_path(t):
    name = t["url"].rsplit("/", 1)[-1].split("?")[0]
    return cache_dir() / t["name"] / t["version"] / name


def fetch_one(t, conf):
    if t["source"]["type"] == "build":
        return
    if not t.get("url") or not t.get("version"):
        if LOCKED and t.get("optional"):
            print(f"{t['name']}: nicht gepinnt, optional – wird im Sprachpaket ausgelassen")
            return
        if LOCKED:
            sys.exit(f"{t['name']}: nicht gepinnt – vor dem Release pinnen (pin + fetch, dann von Hand prüfen)")
        print(f"{t['name']}: nicht gepinnt (python tools/langpack.py pin {t['name']})")
        return
    if LOCKED and not t.get("sha256"):
        sys.exit(f"{t['name']}: sha256 fehlt in tools/langpack.json")
    p = archive_path(t)
    if p.is_file():
        data = p.read_bytes()
    else:
        p.parent.mkdir(parents=True, exist_ok=False)  # je Archiv ein eigener neuer Ordner
        data = get(t["url"])
        p.write_bytes(data)
    h = sha256(data)
    # Prüfsummen des Projekts
    checked = []
    if t.get("checksum_url"):
        sums = get(t["checksum_url"]).decode("utf-8", "replace")
        fname = p.name
        want, inner = None, None
        for line in sums.splitlines():
            parts = line.split()
            if len(parts) >= 2 and parts[-1].lstrip("*").endswith(fname):
                want = parts[0].lower()
            elif len(parts) >= 2 and re.fullmatch(r"[0-9a-fA-F]{64}", parts[0]) and want is None and len(sums.splitlines()) == 1:
                # Prüfsumme einer Datei im Archiv (z. B. lemminx-win32.sha256 → lemminx-win32.exe)
                inner = (parts[0].lower(), parts[-1].lstrip("*"))
            elif len(parts) == 1 and re.fullmatch(r"[0-9a-fA-F]{64}", parts[0]):
                want = parts[0].lower()
        if want is None and inner and fname.lower().endswith(".zip"):
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                member = next((n for n in z.namelist() if n.rsplit("/", 1)[-1] == inner[1]), None)
                if member is None or sha256(z.read(member)) != inner[0]:
                    sys.exit(f"{t['name']}: SHA-256 von {inner[1]} passt nicht zu {t['checksum_url']}")
            checked.append(f"upstream checksum of {inner[1]} in the archive")
        elif want != h:
            sys.exit(f"{t['name']}: SHA-256 passt nicht zu {t['checksum_url']}")
        else:
            checked.append("upstream checksum file")
    if t.get("upstream_sha256"):
        if t["upstream_sha256"].lower() != h:
            sys.exit(f"{t['name']}: SHA-256 passt nicht zur Angabe des Projekts")
        checked.append("upstream digest")
    if t.get("integrity"):
        algo, b64 = t["integrity"].split("-", 1)
        if base64.b64encode(hashlib.new(algo, data).digest()).decode() != b64:
            sys.exit(f"{t['name']}: npm-Integrity passt nicht")
        checked.append("npm integrity")
    if t.get("sha256"):
        if t["sha256"] != h:
            sys.exit(f"{t['name']}: SHA-256 {h} passt nicht zum gepinnten Wert {t['sha256']}")
    else:
        t["sha256"] = h
        print(f"{t['name']}: sha256 eingetragen {h}")
    t["verified"] = ", ".join(checked) if checked else "pinned sha256 only (no upstream checksum)"
    fetch_license(t)
    print(f"{t['name']} {t['version']}: ok ({t['verified']}), {len(data) // 1024} KB")


def license_dir(t):
    return cache_dir() / t["name"] / t["version"] / "licenses"


def fetch_license(t):
    """Lizenztext aus dem Repository des Projekts zum Stand des Releases (für Archive ohne LICENSE), einmal je Version."""
    if t["source"]["type"] in ("github", "url") and t["source"].get("repo"):
        repo = t["source"]["repo"]
    elif t["source"]["type"] == "npm" and t.get("source_url", "").startswith("https://github.com/"):
        repo = t["source_url"][len("https://github.com/"):].strip("/")
    else:
        return
    d = license_dir(t)
    # weitere Lizenzdateien (z. B. LICENSE-MIT neben LICENSE-APACHE) direkt aus dem Repository zum Tag
    for extra in t["source"].get("extra_licenses", []):
        if (d / extra).is_file():
            continue
        for tag in (t["version"], "v" + t["version"]):
            try:
                data = get(f"https://raw.githubusercontent.com/{repo}/{tag}/{extra}")
            except Exception:
                continue
            d.mkdir(parents=True, exist_ok=True)
            (d / extra).write_bytes(data)
            print(f"{t['name']}: Lizenz {extra}")
            break
    if any(f.name != "x" for f in d.iterdir()) if d.is_dir() else False:
        return
    info = None
    pkg = t["source"].get("package", "")
    for ref in (t["version"], "v" + t["version"], f"{pkg}@{t['version']}", None):
        try:
            info = get_json(f"https://api.github.com/repos/{repo}/license" + (f"?ref={ref}" if ref else ""))
            if ref is None:
                print(f"{t['name']}: Lizenz vom Standard-Branch (kein Tag zur Version gefunden)")
            break
        except Exception:
            info = None
    if not info:
        print(f"{t['name']}: keine Lizenzdatei im Repository gefunden")
        return
    d.mkdir(parents=True, exist_ok=True)
    (d / info["name"]).write_bytes(get(info["download_url"]))
    print(f"{t['name']}: Lizenz {info['name']} ({info.get('license', {}).get('spdx_id', '?')})")


def npm_install(t, conf, dest):
    """npm-Paket samt Abhängigkeiten nach dest installieren (npm aus dem gecachten Node.js, ohne Skripte)."""
    node = next(x for x in conf["tools"] if x["name"] == "node")
    nd = extracted(node)
    node_exe = next(nd.rglob("node.exe"))
    npm_cli = next(nd.rglob("npm-cli.js"))
    dest.mkdir(parents=True, exist_ok=True)
    (dest / "package.json").write_text(json.dumps({"name": "paneldeck-langpack-" + t["name"].replace("@", "").replace("/", "-"), "private": True}), encoding="utf-8")
    pkgs = [f"{t['source']['package']}@{t['version']}"] + t["source"].get("extra", [])
    cmd = [str(node_exe), str(npm_cli), "install", "--ignore-scripts", "--no-audit", "--no-fund", "--omit=dev", "--registry", REGISTRY + "/", "--prefix", str(dest)] + pkgs
    subprocess.run(cmd, check=True, cwd=dest, env={**os.environ, "npm_config_update_notifier": "false"})


def extracted(t):
    """Archiv auspacken (ZIP/tgz; .exe/.phar unverändert) nach <cache>/<name>/<version>/x/."""
    p = archive_path(t)
    out = p.parent / "x"
    if out.is_dir():
        return out
    tmp = p.parent / "x.tmp"
    shutil.rmtree(tmp, ignore_errors=True)
    tmp.mkdir()
    n = p.name.lower()
    if n.endswith(".zip"):
        with zipfile.ZipFile(p) as z:
            for i in z.infolist():
                target = (tmp / i.filename).resolve()
                if not str(target).startswith(str(tmp.resolve())):
                    sys.exit(f"{t['name']}: unsicherer Pfad im ZIP: {i.filename}")
            z.extractall(tmp)
    elif n.endswith((".tgz", ".tar.gz")):
        with tarfile.open(p) as z:
            z.extractall(tmp, filter="data")
    else:
        shutil.copy2(p, tmp / pathlib.Path(t["command"]).name)  # einzelne Datei: Name wie in command (shfmt_v…_windows_amd64.exe → shfmt.exe)
    # ein einzelner oberster Ordner wird weggelassen (node-v24…/, lua-language-server/…)
    kids = list(tmp.iterdir())
    if len(kids) == 1 and kids[0].is_dir() and not t["source"]["type"] == "npm":
        inner = kids[0]
        inner.rename(p.parent / "x.inner")
        shutil.rmtree(tmp)
        (p.parent / "x.inner").rename(out)
    else:
        tmp.rename(out)
    return out


# ---------------------------------------------------------------------------------------------------------------- build

LICENSE_NAMES = re.compile(r"^(licen[cs]e|copying|notice|copyright|third.?party)", re.I)


def tool_json(t, main_sha):
    return {"format": 1, "name": t["name"], "version": t.get("version", ""), "license": t["license"], "source_url": t["source_url"], "kind": t["kind"], "languages": t["languages"],
            "command": t["command"], "args": t.get("args", []), "runtime": t.get("runtime", "none"), "version_args": t.get("version_args", []), "sha256": main_sha, "license_group": t["license_group"]}


def dir_size(d):
    return sum(f.stat().st_size for f in pathlib.Path(d).rglob("*") if f.is_file())


def build(out, version, ls_exe, only=None):
    conf = load()
    pack = pathlib.Path(out) / "langpack"
    shutil.rmtree(pack, ignore_errors=True)
    (pack / "tools").mkdir(parents=True)
    sizes = {}
    for t in conf["tools"]:
        if only and t["name"] not in only:
            continue
        d = pack / "tools" / t["name"]
        if t["source"]["type"] == "build":
            if not ls_exe:
                print(f"{t['name']}: übersprungen (--paneldeck-ls fehlt)")
                continue
            d.mkdir()
            shutil.copy2(ls_exe, d / "paneldeck-ls.exe")
            shutil.copy2(ROOT / "LICENSE", d / "LICENSE")
            t["version"] = version
        elif not t.get("sha256"):
            print(f"{t['name']}: übersprungen (nicht geladen: fetch)")
            continue
        elif t["source"]["type"] == "npm":
            npm_install(t, conf, d)
        else:
            shutil.copytree(extracted(t), d)
        main = d / t["command"]
        if not main.is_file():
            sys.exit(f"{t['name']}: Hauptdatei fehlt: {t['command']}")
        # Lizenzdateien des Werkzeugs (Paketwurzel bzw. das npm-Paket selbst) an die Wurzel des Werkzeug-Ordners
        if t["source"]["type"] == "npm":
            pkg = d / "node_modules" / t["source"]["package"]
            for f in pkg.iterdir():
                if f.is_file() and LICENSE_NAMES.match(f.name):
                    shutil.copy2(f, d / f.name)
        # Lizenz aus dem Repository, wenn das Archiv keine an der Wurzel hat
        if not any(LICENSE_NAMES.match(f.name) for f in d.iterdir() if f.is_file()) and t.get("version") and license_dir(t).is_dir():
            for f in license_dir(t).iterdir():
                shutil.copy2(f, d / f.name)
        if not any(LICENSE_NAMES.match(f.name) for f in d.iterdir() if f.is_file()):
            sys.exit(f"{t['name']}: keine LICENSE/NOTICE im Werkzeug-Ordner")
        if t["license_group"] in ("gpl", "epl"):
            (d / "SOURCE.txt").write_text(f"{t['name']} {t.get('version', '')}\nLicense: {t['license']}\nSource code: {t['source_url']}\nThis program is shipped as a separate program; it is not linked into Paneldeck.\n", encoding="utf-8")
        (d / "tool.json").write_text(json.dumps(tool_json(t, sha256(main.read_bytes())), indent=2), encoding="utf-8")
        sizes[t["name"]] = dir_size(d)
    (pack / "pack.json").write_text(json.dumps({"format": 1, "version": version, "size_bytes": dir_size(pack), "tools": sorted(sizes)}, indent=2), encoding="utf-8")
    (pack / "LICENSES.txt").write_text(licenses_text(pack), encoding="utf-8")
    total = dir_size(pack)
    for n, s in sorted(sizes.items(), key=lambda x: -x[1]):
        print(f"  {n:32} {s / 1048576:8.1f} MB")
    print(f"Sprachpaket: {total / 1048576:.1f} MB in {pack}")


# ---------------------------------------------------------------------------------------------------------------- licenses

GROUPS = [("permissive", "Permissive licenses (MIT, Apache-2.0, BSD, ISC)"), ("gpl", "GPL / LGPL – separate programs, not linked into Paneldeck (source code links below)"), ("epl", "Eclipse Public License 2.0 (source code links below)"), ("other", "Other licenses (PHP License, Node.js)")]


def licenses_text(pack):
    pack = pathlib.Path(pack)
    tools = []
    for tj in sorted((pack / "tools").glob("*/tool.json")):
        t = json.loads(tj.read_text(encoding="utf-8"))
        texts = []
        for f in sorted(tj.parent.iterdir()):
            if f.is_file() and LICENSE_NAMES.match(f.name):
                texts.append((f.name, f.read_text(encoding="utf-8", errors="replace").strip()))
        tools.append((t, texts))
    out = ["Paneldeck language pack – licenses of the bundled tools", "=" * 56, "", "Every tool lives in its own folder under tools\\<name>\\ together with its LICENSE/NOTICE files.", ""]
    for gid, title in GROUPS:
        group = [x for x in tools if x[0].get("license_group", "other") == gid]
        if not group:
            continue
        out += ["", "#" * 78, f"# {title}", "#" * 78, ""]
        for t, texts in group:
            out += [f"## {t['name']} {t.get('version', '')}", f"License: {t['license']}", f"Source: {t['source_url']}", ""]
            for fn, txt in texts:
                out += [f"--- {fn} ---", txt, ""]
    return "\n".join(out) + "\n"


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd, rest = a[0], a[1:]
    if cmd == "pin":
        conf = load()
        failed = []
        for t in conf["tools"]:
            if not rest or t["name"] in rest:
                try:
                    pin_one(t)
                except (SystemExit, Exception) as e:  # ein Werkzeug ohne passendes Release hält die anderen nicht auf
                    failed.append(f"{t['name']}: {e}")
        save(conf)
        for f in failed:
            print("NICHT GEPINNT", f)
    elif cmd == "fetch":
        global LOCKED
        LOCKED = "--locked" in rest
        rest = [r for r in rest if r != "--locked"]
        conf = load()
        for t in conf["tools"]:
            if not rest or t["name"] in rest:
                fetch_one(t, conf)
                save(conf)  # nach jedem Werkzeug: eingetragene Prüfsummen gehen bei einem späteren Abbruch nicht verloren
    elif cmd == "scan":
        mp = pathlib.Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Windows Defender" / "MpCmdRun.exe"
        r = subprocess.run([str(mp), "-Scan", "-ScanType", "3", "-File", str(cache_dir()), "-DisableRemediation"], capture_output=True, text=True)
        print(r.stdout.strip())
        sys.exit(0 if r.returncode == 0 else 1)
    elif cmd == "build":
        out = rest[0]
        version = rest[rest.index("--version") + 1]
        ls = rest[rest.index("--paneldeck-ls") + 1] if "--paneldeck-ls" in rest else None
        only = rest[rest.index("--only") + 1].split(",") if "--only" in rest else None
        build(out, version, ls, only)
    elif cmd == "content-hash":
        print(content_hash(rest[0]))
    elif cmd == "licenses":
        pack = pathlib.Path(rest[0])
        text = licenses_text(pack)
        f = pack / "LICENSES.txt"
        if "--check" in rest:
            if not f.is_file() or f.read_text(encoding="utf-8") != text:
                sys.exit("LICENSES.txt des Sprachpakets ist veraltet: python tools/langpack.py licenses <langpack>")
            print("LICENSES.txt aktuell")
        else:
            f.write_text(text, encoding="utf-8")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
