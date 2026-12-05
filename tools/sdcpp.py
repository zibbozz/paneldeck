#!/usr/bin/env python3
"""stable-diffusion.cpp-Komponente bauen (#483) – nur auf dem Build-Rechner; Paneldeck selbst lädt nie etwas herunter.

Aufbau wie tools/llamacpp.py (#404). Verwendung (immer mit PYTHONUTF8=1):
  python tools/sdcpp.py fetch [--locked] [--platform P]
                                           gepinnte Archive in den Cache laden (je Archiv ein eigener neuer Ordner) und
                                           gegen das gepinnte sha256, den GitHub-Digest und die Größe prüfen; --locked:
                                           alles muss gepinnt sein
  python tools/sdcpp.py scan [--platform P]
                                           Archive mit Microsoft Defender prüfen (tools/defender-scan.ps1) – vor dem ersten
                                           Ausführen

  --platform: windows (Standard: win-cpu-x64, win-vulkan-x64 – die Windows-Komponente), cuda (CUDA-12-Paket und
  CUDA-Laufzeit, #482, zusammen gut 1 GB), linux (CPU, Vulkan), macos (Metal, arm64) oder all. Geladen wird nur, was in
  tools/sdcpp.json mit URL (nur die Releases von leejet/stable-diffusion.cpp) und SHA-256 steht; danach geht alles
  offline aus dem Cache.
  python tools/sdcpp.py build <ziel>       <ziel>/sdcpp/ zusammenstellen: cpu/ und vulkan/ (sd-server, sd-cli und die
                                           Bibliotheken), leere cuda12/ und cuda13/, sdcpp.json (Build, Herkunft, Größe),
                                           LICENSES.txt
  python tools/sdcpp.py licenses <sdcpp> [--check]
                                           LICENSES.txt erzeugen bzw. prüfen
  python tools/sdcpp.py content-hash <sdcpp>
                                           Inhalts-Hash der Komponente (wie tools/llamacpp.py content-hash)

build stellt weiterhin nur die Windows-Komponente zusammen; die Archive für CUDA (#482), Linux und macOS liegen nach
fetch --platform … geprüft im Cache für die Pakete der anderen Plattformen.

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


PLATFORMS = ("windows", "cuda", "linux", "macos", "all")


def assets(conf, platform):
    """Archive einer Plattform: windows = die Varianten der Komponente, sonst aus other_assets (cuda = Windows-Archive
    mit cuda im Namen)."""
    if platform not in PLATFORMS:
        sys.exit(f"--platform: {' | '.join(PLATFORMS)}")
    out = []
    if platform in ("windows", "all"):
        out += conf["variants"]
    for a in conf.get("other_assets", []):
        p = a.get("platform", "windows")
        is_cuda = p == "windows" and "cuda" in a["name"]
        if platform == "all" or (platform == "cuda" and is_cuda) or (platform in ("linux", "macos") and p == platform):
            out.append(a)
    if not out:
        sys.exit(f"keine Archive für --platform {platform} in tools/sdcpp.json")
    return out


def platform_arg(rest):
    if "--platform" in rest:
        i = rest.index("--platform")
        if i + 1 >= len(rest):
            sys.exit("--platform braucht einen Wert")
        return rest[i + 1]
    return "windows"


def archive_path(conf, v):
    # Varianten der Windows-Komponente wie bisher, weitere Archive je in einem eigenen Ordner.
    if v in conf["variants"]:
        return cache_dir() / conf["build"] / f"win-{v['name']}-x64" / v["asset"]
    return cache_dir() / conf["build"] / f"other-{v['name']}" / v["asset"]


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


def fetch(locked, platform="windows"):
    conf = load()
    for v in assets(conf, platform):
        if locked and not (v.get("sha256") and v.get("upstream_sha256")):
            sys.exit(f"{v['name']}: sha256 fehlt in tools/sdcpp.json")
        if not v["url"].endswith("/" + v["asset"]):
            sys.exit(f"{v['name']}: URL passt nicht zum Archivnamen {v['asset']}")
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


def scan(platform="windows"):
    conf = load()
    files = [archive_path(conf, v) for v in assets(conf, platform)]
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


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd, rest = a[0], a[1:]
    if cmd == "fetch":
        fetch("--locked" in rest, platform_arg(rest))
    elif cmd == "scan":
        platform = platform_arg(rest)
        common.scan_exit(lambda: scan(platform))
    elif cmd == "build":
        build(rest[0])
    elif cmd == "content-hash":
        print(common.content_hash(rest[0]))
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
