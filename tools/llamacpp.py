#!/usr/bin/env python3
"""llama.cpp-Komponente bauen (#404) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Verwendung (immer mit PYTHONUTF8=1):
  python tools/llamacpp.py fetch [--locked]   die beiden gepinnten Archive (win-cpu-x64, win-vulkan-x64) in den Cache laden
                                              (je Archiv ein eigener neuer Ordner) und gegen das gepinnte sha256 und den
                                              GitHub-Digest prüfen; --locked (release.sh): alles muss gepinnt sein
  python tools/llamacpp.py scan               Archive mit Microsoft Defender prüfen (tools/defender-scan.ps1, Kopien außerhalb
                                              der Defender-Ausnahme) – vor dem ersten Ausführen
  python tools/llamacpp.py build <ziel> --version <v>
                                              <ziel>/llamacpp/ zusammenstellen: cpu/ und vulkan/ (nur llama-server und die
                                              Bibliotheken, die es lädt), leere cuda12/ und cuda13/, llamacpp.json (Build,
                                              Herkunft, Größe), LICENSES.txt
  python tools/llamacpp.py licenses <llamacpp> [--check]
                                              LICENSES.txt erzeugen bzw. prüfen (bricht ab, wenn eine Lizenz fehlt oder im
                                              Archiv eine Lizenzdatei liegt, die tools/llamacpp.json nicht nennt)
  python tools/llamacpp.py content-hash <llamacpp>
                                              Inhalts-Hash der Komponente (SHA-256 über die sortierten Zeilen
                                              `<sha256>  <pfad>` aller Dateien, ohne CUDA-Ordner und ohne .content-sha256/
                                              .source-sha256) – genauso rechnet app/update/llama.rs::content_hash; release.sh
                                              schreibt ihn als `# paneldeck-llamacpp-content-sha256 <hex>` in SHA256SUMS.txt
                                              (#404: das Selbst-Update frischt llama.cpp nur auf, wenn er sich ändert)
  python tools/llamacpp.py zip-content-hash <zip> <präfix>
                                              derselbe Hash über die Dateien unter <präfix> (z. B. paneldeck-<v>/llamacpp/)
                                              eines ZIPs, ohne Auspacken (H18: Gegenprobe in release.sh vor dem Tag)

Exit-Code von scan: 0 sauber · 1 Defender-Treffer · 3 Prüfung nicht möglich (aus tools/defender-scan.ps1) · 4 Fehler im Skript
(fehlendes Archiv, Traceback …) – nie 1, damit release.sh einen Absturz nicht für einen Treffer hält (G15).

Cache: PANELDECK_LLAMACPP_CACHE, sonst E:\\paneldeck-test\\llamacpp-cache (Windows) bzw. ~/.cache/paneldeck-llamacpp.
Lizenztexte: tools/license-extra/llamacpp/ (aus dem Repository von llama.cpp zum gepinnten Commit bzw. aus den Archiven).
"""
import fnmatch
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONF = ROOT / "tools" / "llamacpp.json"
LIC = ROOT / "tools" / "license-extra" / "llamacpp"
UA = "paneldeck-llamacpp-build"
ALLOWED = ("https://github.com/ggml-org/llama.cpp/releases/download/", "https://objects.githubusercontent.com/", "https://release-assets.githubusercontent.com/")
LICENSE_NAMES = ("license", "licence", "copying", "notice")


def cache_dir():
    c = os.environ.get("PANELDECK_LLAMACPP_CACHE")
    if c:
        return pathlib.Path(c)
    if os.name == "nt":
        return pathlib.Path(r"E:\paneldeck-test\llamacpp-cache")
    return pathlib.Path.home() / ".cache" / "paneldeck-llamacpp"


def load():
    return json.loads(CONF.read_text(encoding="utf-8"))


def sha256(b):
    return hashlib.sha256(b).hexdigest()


def archive_path(conf, v):
    return cache_dir() / conf["build"] / f"win-{v['name']}-x64" / v["asset"]


def get(url):
    if not url.startswith(ALLOWED[0]):
        sys.exit(f"Quelle nicht erlaubt (nur die Releases von ggml-org/llama.cpp): {url}")
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=300) as r:
        if not r.geturl().startswith(ALLOWED):
            sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {r.geturl()}")
        return r.read()


def verify(v, data):
    """Archiv gegen das gepinnte SHA-256, den GitHub-Digest und die Größe prüfen (bricht sonst ab)."""
    h = sha256(data)
    if h != v["sha256"]:
        sys.exit(f"{v['name']}: SHA-256 {h} passt nicht zum gepinnten Wert {v['sha256']}")
    if h != v.get("upstream_sha256", ""):
        sys.exit(f"{v['name']}: SHA-256 passt nicht zum GitHub-Digest")
    if v.get("size") and len(data) != v["size"]:
        sys.exit(f"{v['name']}: Größe {len(data)} statt {v['size']}")
    return h


def verified_archive(conf, v):
    """Archiv aus dem Cache lesen und bei jedem Gebrauch neu prüfen (nie ungeprüft weiterverwenden)."""
    p = archive_path(conf, v)
    if not p.is_file():
        sys.exit(f"{v['asset']} fehlt im Cache – zuerst: python tools/llamacpp.py fetch")
    data = p.read_bytes()
    verify(v, data)
    return p, data


def fetch(locked):
    conf = load()
    for v in conf["variants"]:
        if locked and not (v.get("sha256") and v.get("upstream_sha256")):
            sys.exit(f"{v['name']}: sha256 fehlt in tools/llamacpp.json")
        p = archive_path(conf, v)
        if p.is_file():
            data = p.read_bytes()
        else:
            # Je Archiv ein eigener Ordner, der nur dieses Archiv enthält (ein früherer, abgebrochener Download darf ihn
            # schon angelegt haben – dann ist er leer bzw. enthält nur ein .part).
            p.parent.mkdir(parents=True, exist_ok=True)
            other = [f.name for f in p.parent.iterdir() if f.name != p.name + ".part"]
            if other:
                sys.exit(f"{p.parent} enthält schon anderes ({', '.join(other)}) – Ordner prüfen und leeren")
            data = get(v["url"])
            # Erst prüfen, dann schreiben (ein falsches Archiv landet nie im Cache).
            verify(v, data)
            part = p.with_name(p.name + ".part")
            part.write_bytes(data)
            part.replace(p)
        verify(v, data)
        print(f"{v['asset']}: ok (pinned sha256 = upstream digest), {len(data) // 1024} KB")


SCAN_SCRIPT_ERROR = 4


def scan():
    """Archive prüfen; liefert den Exit-Code von tools/defender-scan.ps1."""
    conf = load()
    files = [archive_path(conf, v) for v in conf["variants"]]
    for f in files:
        if not f.is_file():
            sys.exit(f"{f} fehlt im Cache – zuerst: python tools/llamacpp.py fetch")
    ps = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "tools" / "defender-scan.ps1")] + [str(f) for f in files]
    return subprocess.run(ps).returncode


def scan_exit(f, *args):
    """G15: nur das Ergebnis von defender-scan.ps1 durchreichen; jeder andere Fehler (sys.exit mit Text, Traceback) endet mit
    SCAN_SCRIPT_ERROR statt mit 1 (= Treffer)."""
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


def safe_member(base, name):
    """Liegt der ZIP-Eintrag `name` sicher unter `base`? (kein absoluter Pfad, kein Laufwerk, kein `..` hinaus –
    geprüft per Pfadvergleich, nicht per Textanfang: `x.tmp-evil` beginnt auch mit `x.tmp`)."""
    if not name or name.startswith(("/", "\\")) or ":" in name:
        return False
    base = base.resolve()
    t = (base / name).resolve()
    return t == base or base in t.parents


def extracted(conf, v):
    """Archiv frisch auspacken nach <cache>/<build>/win-<name>-x64/x/ (sichere Pfade). Das Archiv wird vorher neu
    geprüft und ein älterer Auspack-Ordner nie weiterverwendet (er könnte verändert sein)."""
    p, _ = verified_archive(conf, v)
    out = p.parent / "x"
    tmp = p.parent / "x.tmp"
    shutil.rmtree(out, ignore_errors=True)
    shutil.rmtree(tmp, ignore_errors=True)
    if out.exists() or tmp.exists():
        sys.exit(f"{out} bzw. {tmp} ließ sich nicht entfernen")
    tmp.mkdir()
    with zipfile.ZipFile(p) as z:
        for i in z.infolist():
            if not safe_member(tmp, i.filename):
                sys.exit(f"{v['asset']}: unsicherer Pfad im ZIP: {i.filename}")
        z.extractall(tmp)
    tmp.rename(out)
    return out


def is_license(name):
    return name.lower().startswith(LICENSE_NAMES)


def is_cuda(rel):
    """Liegt der relative Pfad (mit /) in einem CUDA-Ordner des Nutzers (erster Teil beginnt mit cuda)?"""
    return rel.split("/", 1)[0].lower().startswith("cuda")


def content_hash(comp):
    """Inhalts-Hash der Komponente (siehe Kopf): unabhängig von Zeitstempeln, Reihenfolge und den CUDA-Ordnern."""
    comp = pathlib.Path(comp)
    lines = []
    for p in comp.rglob("*"):
        if p.is_file() and not p.is_symlink():
            rel = p.relative_to(comp).as_posix()
            if rel in (".content-sha256", ".source-sha256") or is_cuda(rel):
                continue
            h = hashlib.sha256()
            with open(p, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            lines.append((rel.encode("utf-8"), h.hexdigest(), rel))
    lines.sort(key=lambda x: x[0])
    return hashlib.sha256("".join(f"{h}  {rel}\n" for _, h, rel in lines).encode("utf-8")).hexdigest()


def zip_content_hash(zip_file, prefix):
    """Derselbe Inhalts-Hash wie content_hash über die Dateien unter `prefix` eines ZIPs (ohne Auspacken, ohne CUDA-Ordner
    und Markerdateien; H18)."""
    lines = []
    with zipfile.ZipFile(zip_file) as z:
        for i in z.infolist():
            if i.is_dir() or not i.filename.startswith(prefix):
                continue
            rel = i.filename[len(prefix):]
            if not rel or rel in (".content-sha256", ".source-sha256") or is_cuda(rel):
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


def dir_size(d):
    return sum(f.stat().st_size for f in pathlib.Path(d).rglob("*") if f.is_file())


def build(out, version):
    conf = load()
    comp = pathlib.Path(out) / "llamacpp"
    shutil.rmtree(comp, ignore_errors=True)
    comp.mkdir(parents=True)
    in_archive = {x["in_archive"] for x in conf["licenses"] if x.get("in_archive")}
    for v in conf["variants"]:
        src = extracted(conf, v)
        dst = comp / v["name"]
        dst.mkdir()
        names = sorted(f.name for f in src.iterdir() if f.is_file())
        # Jede Lizenzdatei des Archivs muss in tools/llamacpp.json stehen (sonst fehlt sie in LICENSES.txt).
        for n in names:
            if is_license(n) and n not in in_archive:
                sys.exit(f"{v['asset']}: Lizenzdatei {n} steht nicht in tools/llamacpp.json (licenses[].in_archive)")
        kept = [n for n in names if any(fnmatch.fnmatch(n.lower(), k.lower()) for k in conf["keep"])]
        if "llama-server.exe" not in kept:
            sys.exit(f"{v['asset']}: llama-server.exe fehlt")
        for need in ("llama-fit-params.exe", "llama-fit-params-impl.dll"):
            if need not in kept:
                sys.exit(f"{v['asset']}: {need} fehlt (genaue Speicher-Vorschau, #409)")
        for n in kept:
            shutil.copy2(src / n, dst / n)
        print(f"  {v['name']}: {len(kept)} Dateien, {dir_size(dst) / 1048576:.1f} MB")
        # Prüfen, dass nichts fehlt, was llama-server zum Start braucht (nur --version, nie ein Modell).
        if os.name == "nt":
            r = subprocess.run([str(dst / "llama-server.exe"), "--version"], capture_output=True, text=True, timeout=60, cwd=dst)
            if r.returncode != 0 or conf["build"].lstrip("b") not in (r.stdout + r.stderr):
                sys.exit(f"{v['name']}: llama-server --version scheitert im zusammengestellten Ordner:\n{r.stdout}{r.stderr}")
        # llama-fit-params (#409) muss die Optionen kennen, die Paneldeck braucht (nur --help, nie ein Modell).
        if os.name == "nt":
            r = subprocess.run([str(dst / "llama-fit-params.exe"), "--help"], capture_output=True, text=True, timeout=60, cwd=dst)
            text = r.stdout + r.stderr
            missing = [f for f in ("--fit-print", "--fit-target", "--fit-ctx", "--log-jsonl") if f not in text]
            if missing:
                sys.exit(f"{v['name']}: llama-fit-params kennt {', '.join(missing)} nicht (zu alt für #409)")
    # Leere Ordner für selbst ausgepackte CUDA-Builds (bleiben bei Updates erhalten).
    for c in conf["cuda_dirs"]:
        (comp / c).mkdir()
    # Ohne Paneldeck-Version: llamacpp.json gehört zum Inhalts-Hash (content-hash), der sich nur mit llama.cpp selbst ändern soll.
    (comp / "llamacpp.json").write_text(json.dumps({"format": 1, "build": conf["build"], "release": conf["release"], "commit": conf["commit"], "source_url": conf["source_url"], "variants": [v["name"] for v in conf["variants"]], "size_bytes": dir_size(comp)}, indent=2), encoding="utf-8")
    (comp / "LICENSES.txt").write_text(licenses_text(), encoding="utf-8")
    print(f"llama.cpp-Komponente: {dir_size(comp) / 1048576:.1f} MB in {comp}")


def licenses_text():
    conf = load()
    out = [f"llama.cpp {conf['build']} ({conf['release']}) – bundled with Paneldeck", "=" * 60, "",
           "The folders cpu\\ and vulkan\\ contain llama-server and its libraries from the official release archives",
           f"{', '.join(v['asset'] for v in conf['variants'])} of {conf['source_url']} (unchanged).",
           "llama.cpp is a separate program; it is not linked into Paneldeck. Licenses of everything inside:", ""]
    for x in conf["licenses"]:
        out += ["", "-" * 78, f"{x['name']} {x['version']} – {x['license']}", f"Source: {x['source_url']}", "-" * 78, ""]
        for f in x["files"]:
            p = LIC / f
            if not p.is_file():
                sys.exit(f"Lizenztext fehlt: tools/license-extra/llamacpp/{f} ({x['name']})")
            out += [p.read_text(encoding="utf-8").strip(), ""]
    return "\n".join(out) + "\n"


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd, rest = a[0], a[1:]
    if cmd == "fetch":
        fetch("--locked" in rest)
    elif cmd == "scan":
        scan_exit(scan)
    elif cmd == "build":
        build(rest[0], rest[rest.index("--version") + 1])
    elif cmd == "content-hash":
        print(content_hash(rest[0]))
    elif cmd == "zip-content-hash":
        print(zip_content_hash(rest[0], rest[1]))
    elif cmd == "licenses":
        d = pathlib.Path(rest[0])
        text = licenses_text()
        f = d / "LICENSES.txt"
        if "--check" in rest:
            if not f.is_file() or f.read_text(encoding="utf-8") != text:
                sys.exit("LICENSES.txt der llama.cpp-Komponente ist veraltet: python tools/llamacpp.py licenses <llamacpp>")
            print("LICENSES.txt aktuell")
        else:
            f.write_text(text, encoding="utf-8")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
