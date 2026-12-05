#!/usr/bin/env python3
"""stable-diffusion.cpp-Komponente bauen (#483) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Aufbau wie tools/llamacpp.py (#404). Verwendung (immer mit PYTHONUTF8=1):
  python tools/sdcpp.py fetch [--locked]   die beiden gepinnten Archive (win-cpu-x64, win-vulkan-x64) in den Cache laden (je
                                           Archiv ein eigener neuer Ordner) und gegen das gepinnte sha256 und den
                                           GitHub-Digest prüfen; --locked: alles muss gepinnt sein
  python tools/sdcpp.py scan               Archive mit Microsoft Defender prüfen (tools/defender-scan.ps1) – vor dem ersten
                                           Ausführen
  python tools/sdcpp.py build <ziel>       <ziel>/sdcpp/ zusammenstellen: cpu/ und vulkan/ (sd-server, sd-cli und die
                                           Bibliotheken), leere cuda12/ und cuda13/, sdcpp.json (Build, Herkunft, Größe),
                                           LICENSES.txt
  python tools/sdcpp.py licenses <sdcpp> [--check]
                                           LICENSES.txt erzeugen bzw. prüfen
  python tools/sdcpp.py content-hash <sdcpp>
                                           Inhalts-Hash der Komponente (wie tools/llamacpp.py content-hash: ohne die
                                           CUDA-Ordner und ohne die Markerdatei .content-sha256)
  python tools/sdcpp.py zip-content-hash <zip> <präfix>
                                           derselbe Hash über die Dateien unter <präfix> eines ZIPs (ohne Auspacken),
                                           Gegenprobe von tools/release.sh am Full-ZIP (paneldeck-<v>/sdcpp/)
  python tools/sdcpp.py selftest           Prüfungen ohne Netz (Pins, Quellen, Lizenztexte, Inhalts-Hash Ordner = ZIP)

tools/release.sh baut die Komponente in der Stufe `sdcpp` (Komponenten-Cache sd-<schlüssel>) und legt sie in den
Full-Installer (Komponente „stable-diffusion.cpp“, angehakt) und das Full-ZIP (paneldeck-<v>/sdcpp/); Lite-Installer und
kleines ZIP bleiben ohne. Die weiteren gepinnten Archive (other_assets: CUDA-Build und -Laufzeit, Linux, macOS) lädt dieses
Skript nicht; sie stehen mit Prüfsumme in tools/sdcpp.json für spätere Schritte (das CUDA-Paket enthält sd.cpp in 3.10.0
noch nicht, siehe sdcpp_note in tools/cudapack.json).

Exit-Code von scan: 0 sauber · 1 Defender-Treffer · 3 Prüfung nicht möglich · 4 Fehler im Skript (G15 wie bei llama.cpp).

Cache: PANELDECK_SDCPP_CACHE, sonst E:\\paneldeck-test\\sdcpp-cache (Windows) bzw. ~/.cache/paneldeck-sdcpp.
Lizenztexte: tools/license-extra/sdcpp/ (aus dem Repository von stable-diffusion.cpp zum gepinnten Commit und den
Repositorys der Untermodule zu ihren gepinnten Commits).
"""
import fnmatch
import json
import os
import pathlib
import shutil
import subprocess
import sys
import urllib.request
import zipfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import llamacpp as common  # noqa: E402  (gemeinsame Helfer: sha256, safe_member, content_hash, scan_exit …)

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONF = ROOT / "tools" / "sdcpp.json"
LIC = ROOT / "tools" / "license-extra" / "sdcpp"
UA = "paneldeck-sdcpp-build"
ALLOWED = ("https://github.com/leejet/stable-diffusion.cpp/releases/download/", "https://objects.githubusercontent.com/", "https://release-assets.githubusercontent.com/")
# Optionen, ohne die Paneldeck sd-server nicht startet (wie src/imagegen/program.rs REQUIRED_FLAGS).
REQUIRED_FLAGS = ("--listen-ip", "--listen-port", "--api-key-file", "--no-media-view", "--dgl-dir", "--output-dir", "--model-dir")


def cache_dir():
    c = os.environ.get("PANELDECK_SDCPP_CACHE")
    if c:
        return pathlib.Path(c)
    if os.name == "nt":
        return pathlib.Path(r"E:\paneldeck-test\sdcpp-cache")
    return pathlib.Path.home() / ".cache" / "paneldeck-sdcpp"


def load():
    return json.loads(CONF.read_text(encoding="utf-8"))


def archive_path(conf, v):
    return cache_dir() / conf["build"] / f"win-{v['name']}-x64" / v["asset"]


def get(url):
    if not url.startswith(ALLOWED[0]):
        sys.exit(f"Quelle nicht erlaubt (nur die Releases von leejet/stable-diffusion.cpp): {url}")
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=300) as r:
        if not r.geturl().startswith(ALLOWED):
            sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {r.geturl()}")
        return r.read()


def verified_archive(conf, v):
    p = archive_path(conf, v)
    if not p.is_file():
        sys.exit(f"{v['asset']} fehlt im Cache – zuerst: python tools/sdcpp.py fetch")
    data = p.read_bytes()
    common.verify(v, data)
    return p, data


def fetch(locked):
    conf = load()
    for v in conf["variants"]:
        if locked and not (v.get("sha256") and v.get("upstream_sha256")):
            sys.exit(f"{v['name']}: sha256 fehlt in tools/sdcpp.json")
        p = archive_path(conf, v)
        if p.is_file():
            data = p.read_bytes()
        else:
            p.parent.mkdir(parents=True, exist_ok=True)
            other = [f.name for f in p.parent.iterdir() if f.name != p.name + ".part"]
            if other:
                sys.exit(f"{p.parent} enthält schon anderes ({', '.join(other)}) – Ordner prüfen und leeren")
            data = get(v["url"])
            # Erst prüfen, dann schreiben (ein falsches Archiv landet nie im Cache).
            common.verify(v, data)
            part = p.with_name(p.name + ".part")
            part.write_bytes(data)
            part.replace(p)
        common.verify(v, data)
        print(f"{v['asset']}: ok (pinned sha256 = upstream digest), {len(data) // 1024} KB")


def scan():
    conf = load()
    files = [archive_path(conf, v) for v in conf["variants"]]
    for f in files:
        if not f.is_file():
            sys.exit(f"{f} fehlt im Cache – zuerst: python tools/sdcpp.py fetch")
    ps = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "tools" / "defender-scan.ps1")] + [str(f) for f in files]
    return subprocess.run(ps).returncode


def extracted(conf, v):
    """Archiv frisch auspacken (sichere Pfade; nie einen älteren Auspack-Ordner weiterverwenden)."""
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
            if not common.safe_member(tmp, i.filename):
                sys.exit(f"{v['asset']}: unsicherer Pfad im ZIP: {i.filename}")
        z.extractall(tmp)
    tmp.rename(out)
    # Manche Archive haben einen Unterordner: dann ist er die Wurzel.
    entries = list(out.iterdir())
    if len(entries) == 1 and entries[0].is_dir():
        return entries[0]
    return out


def build(out):
    conf = load()
    comp = pathlib.Path(out) / "sdcpp"
    shutil.rmtree(comp, ignore_errors=True)
    comp.mkdir(parents=True)
    for v in conf["variants"]:
        src = extracted(conf, v)
        dst = comp / v["name"]
        dst.mkdir()
        names = sorted(f.name for f in src.iterdir() if f.is_file())
        kept = [n for n in names if any(fnmatch.fnmatch(n.lower(), k.lower()) for k in conf["keep"])]
        for need in ("sd-server.exe", "sd-cli.exe"):
            if need not in kept:
                sys.exit(f"{v['asset']}: {need} fehlt")
        for n in kept:
            shutil.copy2(src / n, dst / n)
        print(f"  {v['name']}: {len(kept)} Dateien, {common.dir_size(dst) / 1048576:.1f} MB")
        # sd-server muss die Optionen kennen, die Paneldeck für den sicheren Start braucht (nur --help, nie ein Modell).
        if os.name == "nt":
            r = subprocess.run([str(dst / "sd-server.exe"), "--help"], capture_output=True, text=True, timeout=60, cwd=dst)
            text = r.stdout + r.stderr
            missing = [f for f in REQUIRED_FLAGS if f not in text]
            if missing:
                sys.exit(f"{v['name']}: sd-server kennt {', '.join(missing)} nicht")
    for c in conf["cuda_dirs"]:
        (comp / c).mkdir()
    (comp / "sdcpp.json").write_text(json.dumps({"format": 1, "build": conf["build"], "release": conf["release"], "commit": conf["commit"], "source_url": conf["source_url"], "variants": [v["name"] for v in conf["variants"]], "size_bytes": common.dir_size(comp)}, indent=2), encoding="utf-8")
    (comp / "LICENSES.txt").write_text(licenses_text(), encoding="utf-8")
    print(f"stable-diffusion.cpp-Komponente: {common.dir_size(comp) / 1048576:.1f} MB in {comp}")


def licenses_text():
    conf = load()
    out = [f"stable-diffusion.cpp {conf['build']} ({conf['release']}) – bundled with Paneldeck", "=" * 60, "",
           "The folders cpu\\ and vulkan\\ contain sd-server, sd-cli and their libraries from the official release archives",
           f"{', '.join(v['asset'] for v in conf['variants'])} of {conf['source_url']} (unchanged).",
           "stable-diffusion.cpp is a separate program; it is not linked into Paneldeck. Licenses of everything inside:", ""]
    for x in conf["licenses"]:
        out += ["", "-" * 78, f"{x['name']} {x['version']} – {x['license']}", f"Source: {x['source_url']}", "-" * 78, ""]
        for f in x["files"]:
            p = LIC / f
            if not p.is_file():
                sys.exit(f"Lizenztext fehlt: tools/license-extra/sdcpp/{f} ({x['name']})")
            out += [p.read_text(encoding="utf-8").strip(), ""]
    return "\n".join(out) + "\n"


def check_conf(conf):
    """Konfiguration prüfen (ohne Netz): Pins vollständig, nur die Releases von stable-diffusion.cpp, Lizenztexte vorhanden."""
    errs = []
    for k in ("build", "release", "commit", "source_url", "variants", "keep", "cuda_dirs", "licenses"):
        if not conf.get(k):
            errs.append(f"{k} fehlt")
    names = [v.get("name") for v in conf.get("variants", [])]
    if sorted(names) != ["cpu", "vulkan"]:
        errs.append(f"variants müssen genau cpu und vulkan sein (sind {names})")
    for v in conf.get("variants", []) + conf.get("other_assets", []):
        for k in ("name", "asset", "url", "size", "sha256", "upstream_sha256"):
            if not v.get(k):
                errs.append(f"{v.get('name', '?')}: {k} fehlt")
        if v.get("url") and not v["url"].startswith(ALLOWED[0]):
            errs.append(f"{v.get('name')}: Quelle nicht erlaubt: {v['url']}")
        if v.get("url") and v.get("asset") and not v["url"].endswith("/" + v["asset"]):
            errs.append(f"{v.get('name')}: URL passt nicht zum Asset")
        if v.get("sha256") and (len(v["sha256"]) != 64 or v["sha256"] != v.get("upstream_sha256")):
            errs.append(f"{v.get('name')}: sha256 ungültig oder ungleich dem GitHub-Digest")
        if v.get("url") and conf.get("build") and f"/download/{conf['build']}/" not in v["url"]:
            errs.append(f"{v.get('name')}: Archiv gehört nicht zum gepinnten Build {conf['build']}")
    for need in ("sd-server.exe", "sd-cli.exe"):
        if need not in conf.get("keep", []):
            errs.append(f"keep muss {need} enthalten")
    for c in conf.get("cuda_dirs", []):
        if not common.is_cuda(c):
            errs.append(f"cuda_dirs: {c} beginnt nicht mit cuda (gehörte sonst zum Inhalts-Hash)")
    for x in conf.get("licenses", []):
        for f in x.get("files", []):
            if not (LIC / f).is_file():
                errs.append(f"Lizenztext fehlt: tools/license-extra/sdcpp/{f}")
    return errs


def selftest():
    import tempfile
    conf = load()
    errs = check_conf(conf)
    assert not errs, errs
    assert licenses_text().startswith(f"stable-diffusion.cpp {conf['build']}")
    # Inhalts-Hash: Ordner und daraus gebautes ZIP ergeben denselben Wert; CUDA-Ordner und Marker zählen nicht
    with tempfile.TemporaryDirectory() as t:
        r = pathlib.Path(t) / "sdcpp"
        for d in ("cpu", "vulkan", *conf["cuda_dirs"]):
            (r / d).mkdir(parents=True)
        (r / "cpu" / "sd-server.exe").write_bytes(b"MZ cpu")
        (r / "vulkan" / "sd-server.exe").write_bytes(b"MZ vulkan")
        (r / "sdcpp.json").write_text("{}", encoding="utf-8")
        h = common.content_hash(r)
        assert len(h) == 64
        (r / ".content-sha256").write_text(h, encoding="utf-8")
        (r / conf["cuda_dirs"][0] / "own.dll").write_bytes(b"user")
        assert common.content_hash(r) == h, "Marker und CUDA-Ordner zählen nicht"
        zp = pathlib.Path(t) / "full.zip"
        with zipfile.ZipFile(zp, "w") as z:
            for p in sorted(r.rglob("*")):
                if p.is_file():
                    z.write(p, "paneldeck-9.9.9/sdcpp/" + p.relative_to(r).as_posix())
        assert common.zip_content_hash(zp, "paneldeck-9.9.9/sdcpp/") == h
        (r / "LICENSES.txt").write_text("x", encoding="utf-8")
        assert common.content_hash(r) != h
    print("sdcpp selftest ok")


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd, rest = a[0], a[1:]
    if cmd == "fetch":
        fetch("--locked" in rest)
    elif cmd == "scan":
        common.scan_exit(scan)
    elif cmd == "build":
        build(rest[0])
    elif cmd == "content-hash":
        print(common.content_hash(rest[0]))
    elif cmd == "zip-content-hash":
        print(common.zip_content_hash(rest[0], rest[1]))
    elif cmd == "selftest":
        selftest()
    elif cmd == "licenses":
        d = pathlib.Path(rest[0])
        text = licenses_text()
        f = d / "LICENSES.txt"
        if "--check" in rest:
            if not f.is_file() or f.read_text(encoding="utf-8") != text:
                sys.exit("LICENSES.txt der stable-diffusion.cpp-Komponente ist veraltet: python tools/sdcpp.py licenses <sdcpp>")
            print("LICENSES.txt aktuell")
        else:
            d.mkdir(parents=True, exist_ok=True)
            f.write_text(text, encoding="utf-8")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
