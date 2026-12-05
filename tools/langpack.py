#!/usr/bin/env python3
"""Sprachpaket bauen (#368) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Verwendung (immer mit PYTHONUTF8=1):
  python tools/langpack.py pin [name …]        neueste Version + URL je Werkzeug aus der offiziellen Quelle eintragen
                                               (GitHub-Releases des Projekts, nodejs.org, windows.php.net, registry.npmjs.org);
                                               SHA-256 wird beim nächsten fetch neu ermittelt – Änderungen von Hand prüfen
  python tools/langpack.py fetch [name …]      Archive in den Cache laden (je Archiv ein eigener neuer Ordner), gegen die
                                               Prüfsummen des Projekts prüfen (SHASUMS256.txt, .sha256, npm-Integrity) und
                                               gegen das gepinnte sha256; leeres sha256 wird eingetragen
  python tools/langpack.py lock [name …]       npm-Werkzeuge: tools/langpack-locks/<name>/package.json (exakte Versionen aus
                                               langpack.json) und package-lock.json erzeugen bzw. abgleichen (npm aus dem gecachten
                                               Node.js, `install --package-lock-only --ignore-scripts`, nur registry.npmjs.org);
                                               danach von Hand prüfen und einchecken
  python tools/langpack.py scan                Archive im Cache mit Microsoft Defender prüfen (vor dem ersten Ausführen):
                                               tools/defender-scan.ps1 scannt Kopien außerhalb der Defender-Ausnahme (%TEMP%)
  python tools/langpack.py scan-pack <langpack>
                                               fertiges Paket (samt npm-Abhängigkeiten) als ZIP in %TEMP% mit Defender prüfen
  python tools/langpack.py build <ziel> [--version <v>]
                                               <ziel>/langpack/ zusammenstellen: tools/<name>/ (ausgepackt, ohne Installer),
                                               tool.json, LICENSE/NOTICE je Werkzeug, pack.json (Paketkennung, Größe), LICENSES.txt.
                                               --version nur für die Ausgabe: das Paket hängt nicht von der Programmversion ab
                                               (gleiches langpack.json + gleiche Lockfiles = gleicher Inhalts-Hash)
  python tools/langpack.py content-hash <langpack>
                                               Inhalts-Hash des Pakets (SHA-256 über die sortierten Zeilen "<sha256>  <pfad>" aller Dateien, ohne
                                               .content-sha256/.source-sha256) – genauso rechnet app/update/pack.rs::content_hash; release.sh
                                               schreibt ihn als Kommentarzeile "# paneldeck-langpack-content-sha256 <hex>" in SHA256SUMS.txt
  python tools/langpack.py zip-content-hash <zip> <präfix>
                                               derselbe Hash über die Einträge unter <präfix> (z. B. paneldeck-3.5.0/langpack/) eines ZIPs,
                                               ohne Auspacken (Gegenprobe des Full-ZIPs in release.sh)
  python tools/langpack.py licenses <langpack> [--check]
                                               LICENSES.txt aus den tool.json erzeugen bzw. prüfen
  python tools/langpack.py selftest            Prüfungen ohne Netz (Inhalts-Hash unabhängig von --version, Lockfile-Prüfung,
                                               Pfadlängen, sichere ZIP-Pfade); release.sh ruft das vor dem Bauen auf

Cache: PANELDECK_LANGPACK_CACHE, sonst E:\\paneldeck-test\\langpack-cache (Windows) bzw. ~/.cache/paneldeck-langpack.
npm-Pakete: das Archiv wird gegen die Integrity der Registry geprüft; die Abhängigkeiten kommen aus dem eingecheckten
Lockfile (tools/langpack-locks/<name>/package-lock.json, jede `resolved`-Adresse auf registry.npmjs.org, jede mit `integrity`)
über `npm ci --ignore-scripts --omit=dev` mit dem npm aus dem gecachten Node.js – ohne Benutzer-/globale .npmrc und ohne
npm_config_*-Variablen der Umgebung (eine `@scope:registry=` könnte sonst --registry überstimmen).
Das eigene paneldeck-ls gehört seit 3.5.0 nicht mehr ins Paket, sondern neben paneldeck.exe (Grundpaket, alle vier Release-Dateien).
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
LOCKS = ROOT / "tools" / "langpack-locks"
EXTRA = ROOT / "tools" / "langpack-extra"  # eigene Startdateien einzelner Werkzeuge (#445)
UA = "paneldeck-langpack-build"
REGISTRY = "https://registry.npmjs.org"
# fetch --locked (release.sh): nichts nachtragen, alles muss gepinnt sein
LOCKED = False
# Längster erlaubter Pfad relativ zu langpack\ (H14): Installationsordner und Explorer-Auspacken nutzen kein \\?\ – mit
# C:\Users\<langer Name>\AppData\Local\Programs\Paneldeck\langpack\ bzw. …\Downloads\paneldeck-<v>-windows-x64-full\paneldeck-<v>\langpack\
# bleibt so Reserve bis MAX_PATH (260).
MAX_REL_PATH = 170
# Format von pack.json (Kompatibilität mit der App, src/lsp/langpack.rs PACK_FORMAT); `version` ist eine eigene Paketkennung.
PACK_FORMAT = 1


def cache_dir():
    c = os.environ.get("PANELDECK_LANGPACK_CACHE")
    if c:
        # absolut: node.exe/npm-cli.js aus dem Cache laufen mit cwd = Werkzeug-Ordner (npm_install)
        return pathlib.Path(c).resolve()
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


def zip_content_hash(zip_file, prefix):
    """Derselbe Inhalts-Hash über die Dateien unter `prefix` eines ZIPs (ohne Auspacken, eine Datei zur Zeit)."""
    lines = []
    with zipfile.ZipFile(zip_file) as z:
        for i in z.infolist():
            if i.is_dir() or not i.filename.startswith(prefix):
                continue
            rel = i.filename[len(prefix):]
            if not rel or rel in (".content-sha256", ".source-sha256"):
                continue
            h = hashlib.sha256()
            with z.open(i) as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            lines.append((rel.encode("utf-8"), h.hexdigest(), rel))
    if not lines:
        sys.exit(f"{zip_file}: keine Dateien unter {prefix}")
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
    if LOCKED and t["source"]["type"] == "npm":
        check_lock_files(t)  # Lockfile eingecheckt und passend (K2), bevor irgendetwas geladen wird
    p = archive_path(t)
    if p.is_file():
        data = p.read_bytes()
        try:
            verify_archive(t, data)
        except SystemExit:
            # kaputte bzw. falsche Datei im Cache: löschen, damit der nächste Lauf neu lädt (G11); Abbruch bleibt
            p.unlink(missing_ok=True)
            print(f"{t['name']}: {p.name} im Cache verworfen – beim nächsten fetch neu laden")
            raise
    else:
        prepare_archive_dir(p.parent)
        data = get(t["url"])
        # erst in eine Teildatei, prüfen, dann umbenennen: ein Abbruch oder eine falsche Datei bleibt nie als Archiv liegen (G11)
        part = p.with_name(p.name + ".part")
        part.write_bytes(data)
        try:
            verify_archive(t, data)
        except SystemExit:
            part.unlink(missing_ok=True)
            raise
        part.replace(p)
    fetch_license(t)
    print(f"{t['name']} {t['version']}: ok ({t['verified']}), {len(data) // 1024} KB")


def prepare_archive_dir(d):
    """Ordner für ein neues Archiv: neu anlegen, oder einen vorhandenen nur weiterverwenden, wenn darin höchstens Reste
    eigener Läufe liegen (licenses/, x/, x.tmp*/, *.part) – die Reste (außer licenses/) werden entfernt."""
    if d.is_dir():
        for e in d.iterdir():
            if e.name == "licenses" and e.is_dir():
                continue
            if e.is_dir() and (e.name == "x" or e.name.startswith("x.tmp") or e.name == "x.inner"):
                shutil.rmtree(e)
            elif e.is_file() and e.name.endswith(".part"):
                e.unlink()
            else:
                sys.exit(f"{d}: unerwartete Datei {e.name} im Cache-Ordner – Ordner prüfen und von Hand löschen")
    d.mkdir(parents=True, exist_ok=True)


def verify_archive(t, data):
    """Archiv gegen die Prüfsummen des Projekts und das gepinnte sha256 prüfen (Abbruch per sys.exit); trägt ein leeres sha256 ein."""
    h = sha256(data)
    # Prüfsummen des Projekts
    checked = []
    if t.get("checksum_url"):
        sums = get(t["checksum_url"]).decode("utf-8", "replace")
        fname = archive_path(t).name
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


def npm_package_json(t):
    """package.json eines npm-Werkzeugs: nur exakte Versionen (Hauptpaket aus langpack.json, `extra` als `name@x.y.z`)."""
    deps = {t["source"]["package"]: t["version"]}
    for spec in t["source"].get("extra", []):
        i = spec.rfind("@")
        name, ver = (spec[:i], spec[i + 1:]) if i > 0 else (spec, "")
        if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", ver):
            sys.exit(f"{t['name']}: Zusatzpaket ohne exakte Version: {spec} (in langpack.json als name@x.y.z eintragen)")
        deps[name] = ver
    return {"name": "paneldeck-langpack-" + t["name"].replace("@", "").replace("/", "-"), "private": True, "dependencies": deps}


def check_lock(t, pkg_json, lock):
    """Lockfile eines npm-Werkzeugs prüfen (K2): passt zu package.json und langpack.json, jede Abhängigkeit kommt von
    registry.npmjs.org und hat eine Integrity. Gibt die Fehler zurück (leer = in Ordnung)."""
    errs = []
    want = npm_package_json(t)
    if pkg_json != want:
        errs.append(f"package.json passt nicht zu langpack.json (erwartet {json.dumps(want['dependencies'])})")
    if lock.get("lockfileVersion") not in (2, 3):
        errs.append(f"lockfileVersion {lock.get('lockfileVersion')} (erwartet 3)")
    pk = lock.get("packages") or {}
    root = pk.get("", {})
    if root.get("dependencies") != want["dependencies"] or root.get("devDependencies") or root.get("optionalDependencies"):
        errs.append("Wurzel des Lockfiles passt nicht zu package.json")
    main = pk.get("node_modules/" + t["source"]["package"], {})
    if main.get("version") != t["version"]:
        errs.append(f"{t['source']['package']}: Version {main.get('version')} im Lockfile, gepinnt {t['version']}")
    if t.get("integrity") and main.get("integrity") != t["integrity"]:
        errs.append(f"{t['source']['package']}: Integrity im Lockfile ≠ langpack.json")
    for k, v in pk.items():
        if not k:
            continue
        if not k.startswith("node_modules/") or ".." in k.split("/") or "\\" in k:
            errs.append(f"{k}: unerwarteter Eintrag")
        elif v.get("link"):
            errs.append(f"{k}: Verweis (link) statt Paket")
        elif v.get("inBundle"):
            continue  # steckt im Tarball des übergeordneten Pakets (dessen Integrity gilt)
        elif not str(v.get("resolved", "")).startswith(REGISTRY + "/"):
            errs.append(f"{k}: resolved nicht auf {REGISTRY}/: {v.get('resolved')}")
        elif not re.fullmatch(r"sha512-[A-Za-z0-9+/]+={0,2}", str(v.get("integrity", ""))):
            errs.append(f"{k}: keine sha512-Integrity")
    return errs


def check_lock_files(t):
    """Eingecheckte package.json + package-lock.json eines npm-Werkzeugs lesen und prüfen (Abbruch bei Fehlern)."""
    d = LOCKS / t["name"]
    try:
        pkg_json = json.loads((d / "package.json").read_text(encoding="utf-8"))
        lock = json.loads((d / "package-lock.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        sys.exit(f"{t['name']}: Lockfile fehlt/unlesbar in {d} ({e}) – python tools/langpack.py lock {t['name']}")
    errs = check_lock(t, pkg_json, lock)
    if errs:
        sys.exit(f"{t['name']}: Lockfile {d / 'package-lock.json'} abgelehnt:\n  " + "\n  ".join(errs[:20]))
    return d


def npm_base(conf):
    """npm aus dem gecachten Node.js: (node.exe, npm-cli.js, Argumente gegen fremde Konfiguration, Umgebung)."""
    node = next(x for x in conf["tools"] if x["name"] == "node")
    nd = extracted(node)
    node_exe = next(nd.rglob("node.exe"))
    npm_cli = next(nd.rglob("npm-cli.js"))
    cache = cache_dir()
    cache.mkdir(parents=True, exist_ok=True)
    user, glob = cache / "npm-empty-user.npmrc", cache / "npm-empty-global.npmrc"  # npm lehnt dieselbe Datei für beide ab
    for f in (user, glob):
        f.write_bytes(b"")
    # keine Benutzer-/globale .npmrc (eine `@scope:registry=` überstimmt --registry), eigener npm-Cache im Build-Cache
    args = ["--ignore-scripts", "--no-audit", "--no-fund", "--registry", REGISTRY + "/", "--userconfig", str(user), "--globalconfig", str(glob), "--cache", str(cache / "npm-cache")]
    env = {k: v for k, v in os.environ.items() if not k.lower().startswith("npm_") and k.upper() not in ("NODE_OPTIONS", "NODE_PATH", "NODE_EXTRA_CA_CERTS")}
    env["npm_config_update_notifier"] = "false"
    return node_exe, npm_cli, args, env


def npm_install(t, conf, dest):
    """npm-Werkzeug samt Abhängigkeiten nach dest installieren: genau das eingecheckte Lockfile (`npm ci`), ohne Skripte."""
    locks = check_lock_files(t)
    node_exe, npm_cli, args, env = npm_base(conf)
    # absolut: mit cwd=dest und relativem --prefix löste npm den Pfad doppelt auf (dist/x/dist/x) und fand kein
    # package-lock.json (EUSAGE) – release.sh ruft `build "dist/langpack-$V"` relativ auf
    dest = pathlib.Path(dest).resolve()
    dest.mkdir(parents=True, exist_ok=True)
    for f in ("package.json", "package-lock.json"):
        shutil.copyfile(locks / f, dest / f)
    cmd = [str(node_exe), str(npm_cli), "ci", "--omit=dev", "--prefix", str(dest)] + args
    subprocess.run(cmd, check=True, cwd=dest, env=env)
    # npm ci schreibt das Lockfile nicht um; zur Sicherheit gegenprüfen
    if (dest / "package-lock.json").read_bytes() != (locks / "package-lock.json").read_bytes():
        sys.exit(f"{t['name']}: npm ci hat package-lock.json verändert")
    got = json.loads((dest / "node_modules" / t["source"]["package"] / "package.json").read_text(encoding="utf-8")).get("version")
    if got != t["version"]:
        sys.exit(f"{t['name']}: installiert {got}, gepinnt {t['version']}")


def lock(names):
    """tools/langpack-locks/<name>/ für npm-Werkzeuge erzeugen bzw. mit langpack.json abgleichen (Netz: nur registry.npmjs.org)."""
    conf = load()
    for t in conf["tools"]:
        if t["source"]["type"] != "npm" or (names and t["name"] not in names):
            continue
        if not t.get("version"):
            print(f"{t['name']}: nicht gepinnt – übersprungen")
            continue
        d = LOCKS / t["name"]
        d.mkdir(parents=True, exist_ok=True)
        (d / "package.json").write_text(json.dumps(npm_package_json(t), indent=2) + "\n", encoding="utf-8", newline="\n")
        node_exe, npm_cli, args, env = npm_base(conf)
        subprocess.run([str(node_exe), str(npm_cli), "install", "--package-lock-only", "--omit=dev", "--prefix", str(d)] + args, check=True, cwd=d, env=env)
        shutil.rmtree(d / "node_modules", ignore_errors=True)
        lockf = d / "package-lock.json"
        lockf.write_bytes(lockf.read_bytes().replace(b"\r\n", b"\n"))
        errs = check_lock(t, json.loads((d / "package.json").read_text(encoding="utf-8")), json.loads(lockf.read_text(encoding="utf-8")))
        if errs:
            sys.exit(f"{t['name']}: neues Lockfile abgelehnt:\n  " + "\n  ".join(errs[:20]))
        n = len(json.loads(lockf.read_text(encoding="utf-8"))["packages"]) - 1
        print(f"{t['name']}: {lockf.relative_to(ROOT)} ({n} Pakete) – Änderungen von Hand prüfen")


def safe_member(base, name):
    """Liegt der ZIP-Eintrag `name` sicher unter `base`? Per Pfadvergleich (is_relative_to), nicht per Textanfang:
    `x.tmp-evil` beginnt auch mit `x.tmp` (H12)."""
    if not name or name.startswith(("/", "\\")) or ":" in name:
        return False
    return (base / name).resolve().is_relative_to(base.resolve())


_EXTRACTED = {}


def extracted(t):
    """Archiv auspacken (ZIP/tgz; .exe/.phar unverändert) nach <cache>/<name>/<version>/x/ – je Lauf einmal frisch aus dem
    gegen das gepinnte sha256 geprüften Archiv (ein vorhandenes x/ wird nie ungeprüft weiterverwendet, H12)."""
    p = archive_path(t)
    if p in _EXTRACTED:
        return _EXTRACTED[p]
    if not t.get("sha256") or not p.is_file() or file_sha256(p) != t["sha256"]:
        sys.exit(f"{t['name']}: Archiv {p} fehlt oder passt nicht zum gepinnten sha256 (fetch)")
    out = p.parent / "x"
    tmp = p.parent / "x.tmp"
    for d in (out, tmp, p.parent / "x.inner"):
        shutil.rmtree(d, ignore_errors=True)
        if d.exists():
            sys.exit(f"{d} lässt sich nicht löschen")
    tmp.mkdir()
    n = p.name.lower()
    if n.endswith(".zip"):
        with zipfile.ZipFile(p) as z:
            for i in z.infolist():
                if not safe_member(tmp, i.filename):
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
    _EXTRACTED[p] = out
    return out


# ---------------------------------------------------------------------------------------------------------------- build

LICENSE_NAMES = re.compile(r"^(licen[cs]e|copying|notice|copyright|third.?party)", re.I)


def tool_json(t, main_sha, command=None):
    return {"format": 1, "name": t["name"], "version": t.get("version", ""), "license": t["license"], "source_url": t["source_url"], "kind": t["kind"], "languages": t["languages"],
            "command": command or t["command"], "args": t.get("args", []), "runtime": t.get("runtime", "none"), "version_args": t.get("version_args", []), "sha256": main_sha, "license_group": t["license_group"],
            **({"shared": t["shared"]} if t.get("shared") else {})}


def dir_size(d):
    return sum(f.stat().st_size for f in pathlib.Path(d).rglob("*") if f.is_file())


def pack_id(conf, names):
    """Eigene Kennung des Pakets (W4, `pack.json` → `version`): abgeleitet aus den Einträgen der enthaltenen Werkzeuge in
    langpack.json und ihren Lockfiles – unabhängig von der Paneldeck-Version und vom Kommentar in langpack.json."""
    h = hashlib.sha256()
    for t in sorted((t for t in conf["tools"] if t["name"] in names), key=lambda t: t["name"]):
        h.update(json.dumps({k: v for k, v in t.items() if k != "verified"}, sort_keys=True, ensure_ascii=False).encode("utf-8") + b"\n")
        if t["source"]["type"] == "npm":
            for f in ("package.json", "package-lock.json"):
                h.update((LOCKS / t["name"] / f).read_bytes())
        if t.get("launcher"):
            h.update((EXTRA / t["launcher"]).read_bytes())
    return "lp-" + h.hexdigest()[:16]


def longest_path(pack):
    """Längster Pfad (Datei oder Ordner) relativ zu `pack`, mit Windows-Trennern gezählt."""
    return max((str(p.relative_to(pack)).replace("/", "\\") for p in pathlib.Path(pack).rglob("*")), key=len, default="")


def lock_without_name(t):
    """Lockfile und package.json eines Werkzeugs ohne den Namen des Wurzelpakets (der heißt je Werkzeug anders)."""
    out = []
    for f in ("package.json", "package-lock.json"):
        j = json.loads((LOCKS / t["name"] / f).read_text(encoding="utf-8"))
        j.pop("name", None)
        if "packages" in j:
            j["packages"][""].pop("name", None)
        out.append(j)
    return out


def check_shared(t, conf):
    """Werkzeuge mit demselben `shared`-Ordner müssen dasselbe npm-Paket in derselben Version mit demselben Lockfile
    haben (#420) – sonst gäbe es für einen Teil der Werkzeuge die falschen Dateien."""
    for o in conf["tools"]:
        if o is t or o.get("shared") != t.get("shared"):
            continue
        if o["source"] != t["source"] or o.get("version") != t.get("version") or o.get("sha256") != t.get("sha256"):
            sys.exit(f"{t['name']}: shared {t['shared']}: {o['name']} hat ein anderes Paket/eine andere Version")
        if lock_without_name(o) != lock_without_name(t):
            sys.exit(f"{t['name']}: shared {t['shared']}: das Lockfile von {o['name']} weicht ab")


def build(out, version=None, only=None, conf=None):
    conf = conf or load()
    # absolut (release.sh übergibt "dist/langpack-$V"): npm läuft mit cwd im Werkzeug-Ordner
    pack = pathlib.Path(out).resolve() / "langpack"
    shutil.rmtree(pack, ignore_errors=True)
    (pack / "tools").mkdir(parents=True)
    sizes = {}
    for t in conf["tools"]:
        if only and t["name"] not in only:
            continue
        d = pack / "tools" / t["name"]
        if t["source"]["type"] == "build":
            # früher paneldeck-ls: liegt seit 3.5.0 im Grundpaket neben paneldeck.exe (W4), nie im Sprachpaket
            sys.exit(f"{t['name']}: Werkzeuge vom Typ build gehören nicht ins Sprachpaket (paneldeck-ls liegt neben paneldeck.exe)")
        elif not t.get("sha256"):
            print(f"{t['name']}: übersprungen (nicht geladen: fetch)")
            continue
        elif t.get("shared"):
            # eine installierte Kopie für mehrere Werkzeuge (#420): langpack/shared/<name>/, der Werkzeug-Ordner enthält nur
            # tool.json und die Lizenzdateien; `command` gilt relativ zum gemeinsamen Ordner
            check_shared(t, conf)
            if t["source"]["type"] != "npm":
                sys.exit(f"{t['name']}: shared geht nur für npm-Werkzeuge")
            shared_dir = pack / "shared" / t["shared"]
            if not shared_dir.exists():
                npm_install(t, conf, shared_dir)
            d.mkdir(parents=True)
        elif t["source"]["type"] == "npm":
            npm_install(t, conf, d)
        else:
            shutil.copytree(extracted(t), d)
        base = pack / "shared" / t["shared"] if t.get("shared") else d
        main = base / t["command"]
        if not main.is_file():
            sys.exit(f"{t['name']}: Hauptdatei fehlt: {t['command']}")
        command = None
        if t.get("launcher"):
            if t.get("shared"):
                sys.exit(f"{t['name']}: Startdatei (launcher) und gemeinsamer Ordner (shared) zusammen sind nicht möglich")
            # eigene Startdatei (tools/langpack-extra/) vor dem Programm des Werkzeugs, z. B. phpactor unter Windows (#445);
            # die Datei des Werkzeugs bleibt unverändert, `sha256` in tool.json gilt dann der Startdatei
            command = t["launcher"]
            if pathlib.PurePath(command).name != command or not (EXTRA / command).is_file():
                sys.exit(f"{t['name']}: Startdatei {command} fehlt in tools/langpack-extra/")
            shutil.copy2(EXTRA / command, d / command)
            main = d / command
        # Lizenzdateien des Werkzeugs (Paketwurzel bzw. das npm-Paket selbst) an die Wurzel des Werkzeug-Ordners
        if t["source"]["type"] == "npm":
            pkg = base / "node_modules" / t["source"]["package"]
            for f in sorted(pkg.iterdir()):
                if f.is_file() and LICENSE_NAMES.match(f.name):
                    shutil.copy2(f, d / f.name)
        # Lizenz aus dem Repository, wenn das Archiv keine an der Wurzel hat
        if not any(LICENSE_NAMES.match(f.name) for f in d.iterdir() if f.is_file()) and t.get("version") and license_dir(t).is_dir():
            for f in sorted(license_dir(t).iterdir()):
                shutil.copy2(f, d / f.name)
        if not any(LICENSE_NAMES.match(f.name) for f in d.iterdir() if f.is_file()):
            sys.exit(f"{t['name']}: keine LICENSE/NOTICE im Werkzeug-Ordner")
        if t["license_group"] in ("gpl", "epl"):
            (d / "SOURCE.txt").write_text(f"{t['name']} {t.get('version', '')}\nLicense: {t['license']}\nSource code: {t['source_url']}\nThis program is shipped as a separate program; it is not linked into Paneldeck.\n", encoding="utf-8")
        (d / "tool.json").write_text(json.dumps(tool_json(t, sha256(main.read_bytes()), command), indent=2), encoding="utf-8")
        sizes[t["name"]] = dir_size(d)
    # pack.json: `format` = Kompatibilität mit der App, `version` = eigene Paketkennung (nicht die Programmversion, W4)
    (pack / "pack.json").write_text(json.dumps({"format": PACK_FORMAT, "version": pack_id(conf, sizes), "size_bytes": dir_size(pack), "tools": sorted(sizes)}, indent=2), encoding="utf-8")
    (pack / "LICENSES.txt").write_text(licenses_text(pack), encoding="utf-8")
    total = dir_size(pack)
    for n, s in sorted(sizes.items(), key=lambda x: -x[1]):
        print(f"  {n:32} {s / 1048576:8.1f} MB")
    lp = longest_path(pack)
    if len(lp) > MAX_REL_PATH:
        sys.exit(f"Pfad zu lang ({len(lp)} > {MAX_REL_PATH} Zeichen relativ zu langpack\\): {lp}")
    print(f"Längster Pfad: {len(lp)} Zeichen (höchstens {MAX_REL_PATH}): {lp}")
    print(f"Sprachpaket {json.loads((pack / 'pack.json').read_text(encoding='utf-8'))['version']}: {total / 1048576:.1f} MB in {pack}" + (f" (für Paneldeck {version}; die Version fließt nicht ins Paket)" if version else ""))


# ---------------------------------------------------------------------------------------------------------------- Defender

def defender(files):
    """tools/defender-scan.ps1: kopiert jede Datei in einen frischen Ordner unter %TEMP% (außerhalb der Defender-Ausnahme
    E:\\paneldeck-test) und scannt dort. Exit 0 sauber · 1 Treffer · 3 Prüfung nicht möglich."""
    ps = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "tools" / "defender-scan.ps1")] + [str(f) for f in files]
    return subprocess.run(ps).returncode


SCAN_SCRIPT_ERROR = 4


def scan_exit(f, *args):
    """G15: nur das Ergebnis von defender-scan.ps1 durchreichen (0 sauber, 1 Treffer, 3 nicht möglich); jeder andere Fehler
    (sys.exit mit Text, Traceback, z. B. Platte voll beim Packen) endet mit SCAN_SCRIPT_ERROR – nie mit 1, sonst hielte
    release.sh einen Absturz für einen Treffer (und ließe ihn mit --ignore-defender durch)."""
    import traceback
    try:
        rc = f(*args)
    except SystemExit as e:
        if e.code not in (None, 0):
            print(e.code if isinstance(e.code, str) else f"Abbruch (Exit {e.code})", file=sys.stderr)
        sys.exit(SCAN_SCRIPT_ERROR)
    except BaseException:
        traceback.print_exc()
        sys.exit(SCAN_SCRIPT_ERROR)
    sys.exit(rc)


def scan():
    """Archive im Cache prüfen (W5): nicht den Cache selbst (liegt in der Ausnahme, ein Bedarfsscan dort ist wirkungslos).
    Liefert den Exit-Code von tools/defender-scan.ps1."""
    files = []
    for t in load()["tools"]:
        if t["source"]["type"] == "build" or not t.get("url") or not t.get("sha256"):
            continue
        p = archive_path(t)
        if not p.is_file():
            sys.exit(f"{t['name']}: Archiv fehlt im Cache ({p}) – fetch")
        files.append(p)
    print(f"Defender-Prüfung von {len(files)} Archiven (Kopien unter %TEMP%)")
    return defender(files)


def scan_pack(pack):
    """Fertiges Paket (samt der von npm ci geholten Abhängigkeiten) als ZIP neben dem Paketordner packen und die Kopie unter
    %TEMP% prüfen (W5); das ZIP wird danach gelöscht. Liefert den Exit-Code von tools/defender-scan.ps1."""
    if not pack:
        sys.exit("scan-pack <langpack>: Ordner des Pakets fehlt")
    pack = pathlib.Path(pack)
    if not (pack / "tools").is_dir():
        sys.exit(f"{pack}: kein Sprachpaket")
    z = pack.parent / "langpack-scan.zip"
    try:
        with zipfile.ZipFile(z, "w", zipfile.ZIP_DEFLATED, compresslevel=1, allowZip64=True) as zf:
            for p in sorted(pack.rglob("*")):
                if p.is_file():
                    zf.write(p, "langpack/" + p.relative_to(pack).as_posix())
        print(f"Defender-Prüfung des fertigen Sprachpakets ({z.stat().st_size // 1048576} MB gepackt)")
        rc = defender([z])
    finally:
        z.unlink(missing_ok=True)
    return rc


# ---------------------------------------------------------------------------------------------------------------- selftest

def selftest():
    """Prüfungen ohne Netz (W4, K2, H12, H14). Baut zwei Mini-Pakete aus selbst erzeugten Archiven in einem Temp-Cache."""
    import tempfile
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="pd-langpack-selftest-"))
    old_cache = os.environ.get("PANELDECK_LANGPACK_CACHE")
    os.environ["PANELDECK_LANGPACK_CACHE"] = str(tmp / "cache")
    fails = []

    def check(name, ok):
        print(("  ok    " if ok else "  FEHL  ") + name)
        if not ok:
            fails.append(name)

    def raises(f):
        try:
            f()
        except SystemExit:
            return True
        return False

    try:
        def tool(name, version, files):
            t = {"name": name, "kind": "server", "languages": ["demo"], "license": "MIT", "license_group": "permissive", "source_url": "https://example.invalid",
                 "source": {"type": "github", "repo": "x/y", "asset": "z"}, "version": version, "url": f"https://github.com/x/y/releases/download/{version}/{name}.zip", "command": f"{name}.exe"}
            p = archive_path(t)
            p.parent.mkdir(parents=True, exist_ok=True)
            with zipfile.ZipFile(p, "w") as zf:
                for n, data in files.items():
                    zf.writestr(f"{name}-{version}/{n}", data)
            t["sha256"] = file_sha256(p)
            return t

        conf = {"format": 1, "comment": "selftest", "tools": [tool("demo", "1.0.0", {"demo.exe": b"MZ demo", "LICENSE": b"MIT demo", "lib/a.txt": b"a"}),
                                                              tool("other", "2.0.0", {"other.exe": b"MZ other", "COPYING": b"GPL? no, MIT"})]}
        b1, b2 = tmp / "b1", tmp / "b2"
        build(b1, "3.5.0", conf=conf)
        build(b2, "3.5.1", conf=conf)
        h1, h2 = content_hash(b1 / "langpack"), content_hash(b2 / "langpack")
        check("gleiches langpack.json, andere --version: gleicher Inhalts-Hash (W4)", h1 == h2)
        pj = json.loads((b1 / "langpack" / "pack.json").read_text(encoding="utf-8"))
        check("pack.json: format = PACK_FORMAT, version = eigene Kennung lp-…", pj["format"] == PACK_FORMAT and pj["version"].startswith("lp-") and "3.5" not in json.dumps(pj))
        check("kein paneldeck-ls im Paket", not (b1 / "langpack" / "tools" / "paneldeck-ls").exists())
        # eigene Startdatei (#445): kommt in den Werkzeug-Ordner, tool.json zeigt darauf, sha256 gilt der Startdatei
        real_extra = EXTRA
        globals()["EXTRA"] = tmp / "extra"
        try:
            EXTRA.mkdir()
            (EXTRA / "run.php").write_bytes(b"<?php // launcher")
            lt = tool("lau", "1.0.0", {"lau.exe": b"MZ lau", "LICENSE": b"MIT"})
            lt["launcher"], lt["runtime"] = "run.php", "php"
            build(tmp / "b5", conf={"format": 1, "comment": "", "tools": [lt]})
            ltj = json.loads((tmp / "b5" / "langpack" / "tools" / "lau" / "tool.json").read_text(encoding="utf-8"))
            check("launcher: tool.json zeigt auf die Startdatei, sha256 = Startdatei, Programm des Werkzeugs bleibt im Ordner",
                  ltj["command"] == "run.php" and ltj["sha256"] == sha256(b"<?php // launcher") and (tmp / "b5" / "langpack" / "tools" / "lau" / "lau.exe").is_file())
            id1 = pack_id({"tools": [lt]}, ["lau"])
            (EXTRA / "run.php").write_bytes(b"<?php // geaendert")
            check("launcher: Paketkennung ändert sich mit der Startdatei", id1 != pack_id({"tools": [lt]}, ["lau"]))
            lt3 = json.loads(json.dumps(lt))
            lt3["launcher"] = "fehlt.php"
            check("launcher: fehlende Startdatei bricht ab", raises(lambda: build(tmp / "b6", conf={"format": 1, "comment": "", "tools": [lt3]})))
        finally:
            globals()["EXTRA"] = real_extra
        # gemeinsame Kopie (#420): zwei Werkzeuge mit `shared` bekommen ein gemeinsames Verzeichnis unter shared/, nur einmal installiert
        shared_tools = [t for t in load()["tools"] if t.get("shared")]
        check("shared: die vscode-Server teilen eine Kopie (gleiches Paket, gleiche Version, gleiches Lockfile)",
              len(shared_tools) == 3 and not raises(lambda: [check_shared(t, load()) for t in shared_tools]))
        installs = []

        def fake_install(t, conf, dest):
            installs.append(t["name"])
            for rel, data in (("node_modules/srvpkg/package.json", "{}"), ("node_modules/srvpkg/LICENSE", "MIT"), ("node_modules/srvpkg/bin/a", "a"), ("node_modules/srvpkg/bin/b", "b")):
                f = pathlib.Path(dest) / rel
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_text(data, encoding="utf-8")

        def npm_tool(name, script):
            return {"name": name, "kind": "server", "languages": [name], "license": "MIT", "license_group": "permissive", "source_url": "https://example.invalid",
                    "source": {"type": "npm", "package": "srvpkg"}, "version": "1.0.0", "sha256": "0" * 64, "runtime": "node", "shared": "srvpkg",
                    "command": f"node_modules/srvpkg/bin/{script}", "args": ["--stdio"]}
        saved_shared = (globals()["npm_install"], globals()["check_shared"], globals()["LOCKS"])
        fake_locks_dir = tmp / "locks7"
        for n in ("sa", "sb"):
            (fake_locks_dir / n).mkdir(parents=True)
            (fake_locks_dir / n / "package.json").write_text("{}", encoding="utf-8")
            (fake_locks_dir / n / "package-lock.json").write_text("{}", encoding="utf-8")
        globals()["npm_install"], globals()["check_shared"], globals()["LOCKS"] = fake_install, (lambda t, c: None), fake_locks_dir
        try:
            build(tmp / "b7", conf={"format": 1, "comment": "", "tools": [npm_tool("sa", "a"), npm_tool("sb", "b")]})
        finally:
            globals()["npm_install"], globals()["check_shared"], globals()["LOCKS"] = saved_shared
        lp7 = tmp / "b7" / "langpack"
        tja, tjb = (json.loads((lp7 / "tools" / n / "tool.json").read_text(encoding="utf-8")) for n in ("sa", "sb"))
        check("shared: einmal installiert, ein gemeinsamer Ordner shared/srvpkg", installs == ["sa"] and (lp7 / "shared" / "srvpkg" / "node_modules" / "srvpkg" / "bin" / "b").is_file()
              and not (lp7 / "tools" / "sa" / "node_modules").exists())
        check("shared: tool.json mit shared, sha256 der gemeinsamen Datei, Lizenz im Werkzeug-Ordner",
              tja["shared"] == tjb["shared"] == "srvpkg" and tja["sha256"] == sha256(b"a") and tjb["sha256"] == sha256(b"b") and (lp7 / "tools" / "sb" / "LICENSE").is_file())
        bad_shared = [npm_tool("sa", "a"), {**npm_tool("sb", "b"), "version": "2.0.0"}]
        check("shared: andere Version im selben Ordner wird abgelehnt", raises(lambda: check_shared(bad_shared[0], {"tools": bad_shared})))
        # Gegenprobe über ein ZIP (wie das Full-ZIP) und Marker-Datei ausgenommen
        (b1 / "langpack" / ".content-sha256").write_text(h1, encoding="utf-8")
        zf_path = tmp / "full.zip"
        with zipfile.ZipFile(zf_path, "w", zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("paneldeck-9.9.9/paneldeck.exe", b"MZ")
            for p in sorted((b1 / "langpack").rglob("*")):
                if p.is_file():
                    zf.write(p, "paneldeck-9.9.9/langpack/" + p.relative_to(b1 / "langpack").as_posix())
        check("Inhalts-Hash aus dem ZIP = aus dem Ordner (.content-sha256 ausgenommen)", zip_content_hash(zf_path, "paneldeck-9.9.9/langpack/") == h1 == content_hash(b1 / "langpack"))
        conf2 = json.loads(json.dumps(conf))
        conf2["tools"][0]["license"] = "Apache-2.0"
        check("Paketkennung ändert sich mit langpack.json", pack_id(conf2, ["demo", "other"]) != pack_id(conf, ["demo", "other"]))
        conf2["tools"][0]["license"] = "MIT"
        conf2["comment"] = "anderer Kommentar"
        conf2["tools"][0]["verified"] = "upstream digest"
        check("… aber nicht mit Kommentar oder `verified`", pack_id(conf2, ["demo", "other"]) == pack_id(conf, ["demo", "other"]))
        # Archiv im Cache verändert: wird nicht verwendet (H12)
        p = archive_path(conf["tools"][0])
        p.write_bytes(p.read_bytes() + b"x")
        _EXTRACTED.clear()
        check("verändertes Archiv im Cache wird abgelehnt", raises(lambda: build(tmp / "b3", conf=conf)))
        # Pfadlänge (H14)
        long = tool("long", "1.0.0", {"long.exe": b"MZ", "LICENSE": b"x", "/".join(["d" * 40] * 5) + "/f.txt": b"x"})
        check("Pfad über 170 Zeichen bricht ab", raises(lambda: build(tmp / "b4", conf={"format": 1, "comment": "", "tools": [long]})))
        # relativer Ausgabeordner wie in release.sh (`build "dist/langpack-$V"`): npm bekommt absolute Pfade für --prefix
        # und cwd (sonst doppelt aufgelöst: kein package-lock.json, EUSAGE). npm selbst wird hier nicht gestartet.
        real_npm = next((t for t in load()["tools"] if t["source"]["type"] == "npm" and t.get("version") and t.get("sha256")), None)
        if real_npm:
            g = globals()
            saved = (g["check_lock_files"], g["npm_base"], subprocess.run, os.getcwd())
            seen = []
            fake_locks = tmp / "fake-locks"
            fake_locks.mkdir()
            for f in ("package.json", "package-lock.json"):
                (fake_locks / f).write_text("{}", encoding="utf-8")

            def fake_run(cmd, check=False, cwd=None, env=None):
                prefix = pathlib.Path(cmd[cmd.index("--prefix") + 1])
                seen.append((prefix.is_absolute(), pathlib.Path(cwd).is_absolute(), (pathlib.Path(cwd) / "package-lock.json").is_file(), prefix == pathlib.Path(cwd)))
                pkgd = prefix / "node_modules" / real_npm["source"]["package"]
                pkgd.mkdir(parents=True, exist_ok=True)
                (pkgd / "package.json").write_text(json.dumps({"version": real_npm["version"]}), encoding="utf-8")
                (pkgd / "LICENSE").write_text("MIT", encoding="utf-8")
                (prefix / real_npm["command"]).parent.mkdir(parents=True, exist_ok=True)
                (prefix / real_npm["command"]).write_text("x", encoding="utf-8")
            try:
                g["check_lock_files"] = lambda t: fake_locks
                g["npm_base"] = lambda conf: (pathlib.Path("node"), pathlib.Path("npm-cli.js"), [], {})
                subprocess.run = fake_run
                os.chdir(tmp)
                ok = not raises(lambda: build("rel-out", conf={"format": 1, "comment": "", "tools": [real_npm]}))
            finally:
                g["check_lock_files"], g["npm_base"], subprocess.run = saved[:3]
                os.chdir(saved[3])
            check("relativer Ausgabeordner: npm ci mit absolutem --prefix und cwd (release.sh)", ok and seen == [(True, True, True, True)] and (tmp / "rel-out" / "langpack" / "tools" / real_npm["name"] / "tool.json").is_file())
        # sichere ZIP-Pfade (H12)
        base = tmp / "x.tmp"
        base.mkdir()
        check("safe_member: normale Pfade", safe_member(base, "a/b.txt") and safe_member(base, "a/./b"))
        check("safe_member: .., absolut, Laufwerk, Nachbarordner mit gleichem Anfang", not any(safe_member(base, n) for n in ("../x", "a/../../x", "/x", "\\x", "C:/x", "../x.tmp-evil/a")))
        # Lockfiles (K2)
        npm = {"name": "srv", "source": {"type": "npm", "package": "srv", "extra": ["plug@1.2.3"]}, "version": "4.0.0", "integrity": "sha512-" + "A" * 86 + "=="}
        pkg = npm_package_json(npm)
        good = {"lockfileVersion": 3, "packages": {"": {"name": pkg["name"], "dependencies": pkg["dependencies"]},
                                                   "node_modules/srv": {"version": "4.0.0", "resolved": REGISTRY + "/srv/-/srv-4.0.0.tgz", "integrity": npm["integrity"]},
                                                   "node_modules/plug": {"version": "1.2.3", "resolved": REGISTRY + "/plug/-/plug-1.2.3.tgz", "integrity": "sha512-" + "B" * 86 + "=="}}}
        check("Lockfile in Ordnung", check_lock(npm, pkg, good) == [])

        def bad(f):
            lk = json.loads(json.dumps(good))
            f(lk)
            return bool(check_lock(npm, pkg, lk))
        check("Lockfile: fremde Registry abgelehnt", bad(lambda lk: lk["packages"]["node_modules/plug"].update(resolved="https://evil.example/plug-1.2.3.tgz")))
        check("Lockfile: Registry-Präfix ohne / abgelehnt", bad(lambda lk: lk["packages"]["node_modules/plug"].update(resolved="https://registry.npmjs.org.evil.example/p.tgz")))
        check("Lockfile: fehlende Integrity abgelehnt", bad(lambda lk: lk["packages"]["node_modules/plug"].pop("integrity")))
        check("Lockfile: andere Version des Hauptpakets abgelehnt", bad(lambda lk: lk["packages"]["node_modules/srv"].update(version="4.0.1")))
        check("Lockfile: Verweis (link) abgelehnt", bad(lambda lk: lk["packages"]["node_modules/plug"].update(link=True)))
        check("Lockfile: Bereich statt exakter Version in der Wurzel abgelehnt", bad(lambda lk: lk["packages"][""]["dependencies"].update(plug="^1.2.3")))
        check("package.json mit Bereich abgelehnt", bool(check_lock(npm, {**pkg, "dependencies": {"srv": "^4.0.0", "plug": "1.2.3"}}, good)))
        check("Zusatzpaket ohne Version abgelehnt", raises(lambda: npm_package_json({**npm, "source": {"type": "npm", "package": "srv", "extra": ["plug"]}})))
        # die eingecheckten Lockfiles passen zu langpack.json
        for t in load()["tools"]:
            if t["source"]["type"] == "npm" and t.get("version"):
                check(f"eingechecktes Lockfile {t['name']}", not raises(lambda: check_lock_files(t)))
    finally:
        if old_cache is None:
            os.environ.pop("PANELDECK_LANGPACK_CACHE", None)
        else:
            os.environ["PANELDECK_LANGPACK_CACHE"] = old_cache
        shutil.rmtree(tmp, ignore_errors=True)
    print(f"selftest: {'FEHLER: ' + ', '.join(fails) if fails else 'alles in Ordnung'}")
    sys.exit(1 if fails else 0)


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
        print("npm-Werkzeuge mit neuer Version: danach `python tools/langpack.py lock <name>` (Lockfile) und von Hand prüfen")
    elif cmd == "lock":
        lock(rest)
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
        scan_exit(scan)
    elif cmd == "scan-pack":
        # ohne Ordner nie das aktuelle Verzeichnis packen: Fehler (Exit 4)
        scan_exit(scan_pack, rest[0] if rest and rest[0] else None)
    elif cmd == "build":
        if "--paneldeck-ls" in rest:
            sys.exit("--paneldeck-ls gibt es nicht mehr: paneldeck-ls.exe liegt seit 3.5.0 neben paneldeck.exe (Grundpaket), nicht im Sprachpaket")
        out = rest[0]
        version = rest[rest.index("--version") + 1] if "--version" in rest else None
        only = rest[rest.index("--only") + 1].split(",") if "--only" in rest else None
        build(out, version, only)
    elif cmd == "content-hash":
        print(content_hash(rest[0]))
    elif cmd == "zip-content-hash":
        print(zip_content_hash(rest[0], rest[1]))
    elif cmd == "selftest":
        selftest()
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
