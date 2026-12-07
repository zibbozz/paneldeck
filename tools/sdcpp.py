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
  python tools/sdcpp.py selftest           Prüfungen ohne Netz (Pins, Quellen, Lizenztexte, Inhalts-Hash Ordner = ZIP, CUDA-Paket)

CUDA-Paket für Bilder (#483, Entscheidung 13; eigene Release-Datei paneldeck-<v>-cuda-pack-sd.zip, getrennt vom CUDA-Paket von
llama.cpp in tools/cudapack.py):
  python tools/sdcpp.py cuda-fetch [--locked]   CUDA-Build und Laufzeit-Archiv (other_assets cuda12/cudart12, ≈ 1 GB) laden
  python tools/sdcpp.py cuda-scan               beide Archive mit Defender prüfen (vor dem ersten Ausführen)
  python tools/sdcpp.py cuda-build <ziel> --version <v>
                                           <ziel>/cuda-pack-sd/sdcpp/cuda/: der CUDA-Build (cuda_pack.keep) und daneben nur
                                           cudart, cublas, cublasLt + cuda-pack-sd.json + LICENSES.txt; prüft sd-server --help
  python tools/sdcpp.py cuda-zip <ziel>/cuda-pack-sd <datei.zip> --version <v>
                                           ZIP mit dem Präfix paneldeck-<v>-cuda-pack-sd/ (ZIP64)
  python tools/sdcpp.py cuda-content-hash <ziel>/cuda-pack-sd
  python tools/sdcpp.py cuda-zip-content-hash <zip> <präfix>
  python tools/sdcpp.py cuda-licenses <ziel>/cuda-pack-sd [--check]

tools/release.sh baut die Komponente in der Stufe `sdcpp` (Komponenten-Cache sd-<schlüssel>) und legt sie in den
Full-Installer (Komponente „stable-diffusion.cpp“, angehakt) und das Full-ZIP (paneldeck-<v>/sdcpp/); Lite-Installer und
kleines ZIP bleiben ohne. Das CUDA-Paket für Bilder baut die Stufe `cudapack` mit (Komponenten-Cache cs-<schlüssel>). Die
Linux-/macOS-Archive (other_assets) lädt dieses Skript nicht: die App lädt sie (wie unter Windows cpu/vulkan) nur auf Klick
„stable-diffusion.cpp installieren“ und prüft sie gegen die hier gepinnten SHA-256 (src/app/update/sdcpp.rs).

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
    pack_selftest()
    print("sdcpp selftest ok")


# ---------------------------------------------------------------------------------------------------------------------
# CUDA-Paket für stable-diffusion.cpp (#483, Entscheidung 13): eigene Release-Datei paneldeck-<v>-cuda-pack-sd.zip, getrennt
# vom CUDA-Paket von llama.cpp (tools/cudapack.py; jedes bleibt unter GitHubs 2 GiB je Datei). Inhalt: der CUDA-Build des
# gepinnten Builds (sd-server, sd-cli und ihre DLLs) und daneben nur die CUDA-Laufzeit-DLLs cudart, cublas, cublasLt aus
# cudart-sd-bin-win-cu12-x64.zip – eigene Laufzeit (CUDA 12.8 des Upstream-Builds), nicht die gemeinsame cuda\ von llama.cpp
# (12.4). Ziel neben paneldeck.exe: sdcpp\cuda\ (src/imagegen/program.rs CUDA_SEARCH; selbst gefüllte cuda12\/cuda13\ haben
# Vorrang). Paneldeck lädt es nur auf Klick „CUDA für Bilder installieren“ (src/app/update/cuda_pack_sd.rs).

SD_PACK_ROOT = "cuda-pack-sd"          # Ordner unter <ziel>/ und Präfix-Endung der Release-Datei
SD_PACK_DIR = ("sdcpp", "cuda")        # Ort im Paket und neben paneldeck.exe (src/llm/gpu.rs PACK_BUILD_DIR)
SD_PACK_INFO = "cuda-pack-sd.json"     # src/app/update/cuda_pack_sd.rs INFO_FILE


def pack_assets(conf):
    """(Build-Archiv, Laufzeit-Archiv) des CUDA-Pakets aus other_assets."""
    cp = conf["cuda_pack"]
    by = {a["name"]: a for a in conf.get("other_assets", [])}
    return by.get(cp["archive"]), by.get(cp["runtime"])


def pack_archive_path(conf, a):
    return cache_dir() / conf["build"] / a["asset"].removesuffix(".zip") / a["asset"]


def check_pack_conf(conf):
    """CUDA-Paket-Konfiguration prüfen (ohne Netz)."""
    errs = []
    cp = conf.get("cuda_pack")
    if not cp:
        return ["cuda_pack fehlt"]
    for k in ("archive", "runtime", "cuda_major", "cuda_version", "min_driver_windows", "recommended_driver_windows", "keep", "runtime_keep", "licenses"):
        if not cp.get(k):
            errs.append(f"cuda_pack.{k} fehlt")
    arc, rt = pack_assets(conf)
    if not arc or not rt:
        errs.append("cuda_pack: archive/runtime nicht in other_assets")
    for a in (arc, rt):
        if a and a.get("platform") != "windows":
            errs.append(f"cuda_pack: {a['name']} ist kein Windows-Archiv")
    m = cp.get("cuda_major")
    if sorted(cp.get("runtime_keep", [])) != sorted([f"cudart64_{m}.dll", f"cublas64_{m}.dll", f"cublasLt64_{m}.dll"]):
        errs.append(f"cuda_pack.runtime_keep passt nicht zu cuda_major {m} (nur cudart, cublas, cublasLt)")
    for need in ("sd-server.exe", "sd-cli.exe"):
        if need not in cp.get("keep", []):
            errs.append(f"cuda_pack.keep muss {need} enthalten")
    if arc and f"cuda{m}" not in arc["asset"]:
        errs.append(f"cuda_pack: {arc['asset']} ist kein CUDA-{m}-Build")
    for v in (cp.get("min_driver_windows", ""), cp.get("recommended_driver_windows", "")):
        a, _, b = str(v).partition(".")
        if not (a.isdigit() and len(b) == 2 and b.isdigit()):
            errs.append(f"cuda_pack: Treiberversion {v!r} ungültig (wie 551.61)")
    for x in cp.get("licenses", []):
        for f in x.get("files", []):
            if not (LIC / f).is_file():
                errs.append(f"Lizenztext fehlt: tools/license-extra/sdcpp/{f}")
    return errs


def pack_id(conf):
    """Kennung des Paketinhalts (cs-<hex>): nur aus den Pins, nicht aus der Paneldeck-Version."""
    import hashlib
    cp = conf["cuda_pack"]
    arc, rt = pack_assets(conf)
    blob = json.dumps([conf["build"], arc["sha256"], rt["sha256"], cp["cuda_major"], cp["cuda_version"], sorted(cp["keep"]), sorted(cp["runtime_keep"])], sort_keys=True).encode()
    return "cs-" + hashlib.sha256(blob).hexdigest()[:16]


def pack_fetch(locked):
    """Beide Archive in Stücken laden (bis ≈ 600 MB), gegen sha256, GitHub-Digest und Größe prüfen."""
    import hashlib
    conf = load()
    errs = check_pack_conf(conf)
    if errs:
        sys.exit("tools/sdcpp.json: " + "; ".join(errs))
    for a in pack_assets(conf):
        if locked and not (a.get("sha256") and a.get("upstream_sha256")):
            sys.exit(f"{a['asset']}: sha256 fehlt in tools/sdcpp.json")
        p = pack_archive_path(conf, a)
        if not p.is_file():
            p.parent.mkdir(parents=True, exist_ok=True)
            other = [f.name for f in p.parent.iterdir() if f.name != p.name + ".part"]
            if other:
                sys.exit(f"{p.parent} enthält schon anderes ({', '.join(other)}) – Ordner prüfen und leeren")
            if not a["url"].startswith(ALLOWED[0]):
                sys.exit(f"Quelle nicht erlaubt: {a['url']}")
            part = p.with_name(p.name + ".part")
            h = hashlib.sha256()
            n = 0
            req = urllib.request.Request(a["url"], headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=600) as r, open(part, "wb") as f:
                if not r.geturl().startswith(ALLOWED):
                    sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {r.geturl()}")
                for chunk in iter(lambda: r.read(1 << 20), b""):
                    n += len(chunk)
                    if n > a["size"]:
                        break
                    h.update(chunk)
                    f.write(chunk)
            if h.hexdigest() != a["sha256"] or n != a["size"]:
                part.unlink(missing_ok=True)
                sys.exit(f"{a['asset']}: Download passt nicht zum gepinnten sha256/zur Größe")
            part.replace(p)
        pack_verify_file(a, p)
        print(f"{a['asset']}: ok (pinned sha256 = upstream digest), {p.stat().st_size // 1048576} MB")


def pack_verify_file(a, p):
    import hashlib
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    d = h.hexdigest()
    if d != a["sha256"] or d != a.get("upstream_sha256"):
        sys.exit(f"{a['asset']}: SHA-256 {d} passt nicht zum gepinnten Wert bzw. GitHub-Digest")
    if p.stat().st_size != a["size"]:
        sys.exit(f"{a['asset']}: Größe {p.stat().st_size} statt {a['size']}")


def pack_scan():
    conf = load()
    files = [pack_archive_path(conf, a) for a in pack_assets(conf)]
    for f in files:
        if not f.is_file():
            sys.exit(f"{f} fehlt im Cache – zuerst: python tools/sdcpp.py cuda-fetch")
    ps = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "tools" / "defender-scan.ps1")] + [str(f) for f in files]
    return subprocess.run(ps).returncode


def pack_extracted(conf, a):
    """Archiv frisch prüfen und auspacken (sichere Pfade; nie einen älteren Auspack-Ordner weiterverwenden)."""
    p = pack_archive_path(conf, a)
    if not p.is_file():
        sys.exit(f"{a['asset']} fehlt im Cache – zuerst: python tools/sdcpp.py cuda-fetch")
    pack_verify_file(a, p)
    out, tmp = p.parent / "x", p.parent / "x.tmp"
    shutil.rmtree(out, ignore_errors=True)
    shutil.rmtree(tmp, ignore_errors=True)
    if out.exists() or tmp.exists():
        sys.exit(f"{out} bzw. {tmp} ließ sich nicht entfernen")
    tmp.mkdir()
    with zipfile.ZipFile(p) as z:
        for i in z.infolist():
            if not common.safe_member(tmp, i.filename):
                sys.exit(f"{a['asset']}: unsicherer Pfad im ZIP: {i.filename}")
        z.extractall(tmp)
    tmp.rename(out)
    entries = list(out.iterdir())
    if len(entries) == 1 and entries[0].is_dir():
        return entries[0]
    return out


def pack_licenses_text():
    conf = load()
    cp = conf["cuda_pack"]
    text = licenses_text().replace(
        "The folders cpu\\ and vulkan\\ contain sd-server, sd-cli and their libraries from the official release archives",
        "This folder (CUDA build of the CUDA pack for images) contains sd-server, sd-cli and their libraries from the official release archive",
        1,
    ).replace(f"{', '.join(v['asset'] for v in conf['variants'])} of", f"{pack_assets(conf)[0]['asset']} of", 1)
    out = [text.rstrip("\n"), "", "Next to them only the CUDA runtime DLLs " + ", ".join(cp["runtime_keep"]) + f" (unchanged, from {pack_assets(conf)[1]['asset']}):", ""]
    for x in cp["licenses"]:
        out += ["", "-" * 78, f"{x['name']} {x['version']} – {x['license']}", f"Source: {x['source_url']}", "-" * 78, ""]
        for f in x["files"]:
            p = LIC / f
            if not p.is_file():
                sys.exit(f"Lizenztext fehlt: tools/license-extra/sdcpp/{f} ({x['name']})")
            out += [p.read_text(encoding="utf-8").strip(), ""]
    return "\n".join(out) + "\n"


def pack_build(out, version):
    conf = load()
    errs = check_conf(conf) + check_pack_conf(conf)
    if errs:
        sys.exit("tools/sdcpp.json: " + "; ".join(errs))
    cp = conf["cuda_pack"]
    arc, rt = pack_assets(conf)
    root = pathlib.Path(out) / SD_PACK_ROOT
    shutil.rmtree(root, ignore_errors=True)
    dst = root.joinpath(*SD_PACK_DIR)
    dst.mkdir(parents=True)
    src = pack_extracted(conf, arc)
    names = sorted(f.name for f in src.iterdir() if f.is_file())
    kept = [n for n in names if any(fnmatch.fnmatch(n.lower(), k.lower()) for k in cp["keep"])]
    for need in ("sd-server.exe", "sd-cli.exe", "ggml-cuda.dll"):
        if need not in kept:
            sys.exit(f"{arc['asset']}: {need} fehlt")
    for n in kept:
        shutil.copy2(src / n, dst / n)
    rt_src = pack_extracted(conf, rt)
    have = {f.name for f in rt_src.iterdir() if f.is_file()}
    for d in cp["runtime_keep"]:
        if d not in have:
            sys.exit(f"{rt['asset']}: {d} fehlt")
        if d in kept:
            sys.exit(f"{arc['asset']}: {d} liegt schon im Build-Archiv – Aufteilung prüfen")
        shutil.copy2(rt_src / d, dst / d)
    extra = sorted(have - set(cp["runtime_keep"]))
    if extra:
        print(f"  {rt['asset']}: nicht übernommen: {', '.join(extra)}")
    (dst / "LICENSES.txt").write_text(pack_licenses_text(), encoding="utf-8", newline="\n")
    # sd-server muss die Optionen kennen, die Paneldeck braucht (nur --help, nie ein Modell; die Laufzeit liegt daneben).
    if os.name == "nt":
        env = dict(os.environ)
        env["PATH"] = str(dst) + os.pathsep + env.get("PATH", "")
        r = subprocess.run([str(dst / "sd-server.exe"), "--help"], capture_output=True, text=True, timeout=120, cwd=dst, env=env)
        text = r.stdout + r.stderr
        missing = [f for f in REQUIRED_FLAGS if f not in text]
        if missing:
            sys.exit(f"CUDA-Build: sd-server kennt {', '.join(missing)} nicht (oder startet nicht):\n{text[-2000:]}")
    info = {"format": 1, "id": pack_id(conf), "cuda_major": cp["cuda_major"], "cuda_version": cp["cuda_version"],
            "min_driver_windows": cp["min_driver_windows"], "recommended_driver_windows": cp["recommended_driver_windows"],
            "components": [{"name": "sdcpp", "build": conf["build"], "cuda_major": cp["cuda_major"], "shared": False}],
            "size_bytes": common.dir_size(root)}
    (dst / SD_PACK_INFO).write_text(json.dumps(info, indent=2), encoding="utf-8", newline="\n")
    print(f"CUDA-Paket für Bilder ({info['id']}): {common.dir_size(root) / 1048576:.1f} MB in {root} (für Paneldeck {version})")


def pack_zip(root, dest, version):
    root = pathlib.Path(root)
    if not root.joinpath(*SD_PACK_DIR, SD_PACK_INFO).is_file():
        sys.exit(f"{root}: kein zusammengestelltes CUDA-Paket für Bilder (zuerst cuda-build)")
    pre = f"paneldeck-{version}-{SD_PACK_ROOT}/"
    dest = pathlib.Path(dest)
    dest.unlink(missing_ok=True)
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED, compresslevel=9, allowZip64=True) as z:
        for p in sorted(root.rglob("*")):
            if p.is_file():
                z.write(p, pre + p.relative_to(root).as_posix())
    print(f"{dest}: {dest.stat().st_size / 1048576:.1f} MB")


def _hash_lines(lines):
    import hashlib
    lines.sort(key=lambda x: x[0])
    return hashlib.sha256("".join(f"{h}  {rel}\n" for _, h, rel in lines).encode("utf-8")).hexdigest()


def _sha256_stream(f):
    import hashlib
    h = hashlib.sha256()
    for chunk in iter(lambda: f.read(1 << 20), b""):
        h.update(chunk)
    return h.hexdigest()


def pack_content_hash(root):
    """Inhalts-Hash des zusammengestellten Pakets (alle Dateien, wie tools/cudapack.py content-hash)."""
    root = pathlib.Path(root)
    if not root.joinpath(*SD_PACK_DIR, SD_PACK_INFO).is_file():
        sys.exit(f"{root}: kein zusammengestelltes CUDA-Paket für Bilder (zuerst cuda-build)")
    lines = []
    for p in root.rglob("*"):
        if p.is_file() and not p.is_symlink():
            rel = p.relative_to(root).as_posix()
            with open(p, "rb") as f:
                lines.append((rel.encode("utf-8"), _sha256_stream(f), rel))
    return _hash_lines(lines)


def pack_zip_content_hash(zip_file, prefix):
    lines = []
    with zipfile.ZipFile(zip_file) as z:
        for i in z.infolist():
            if i.is_dir() or not i.filename.startswith(prefix):
                continue
            rel = i.filename[len(prefix):]
            if not rel:
                continue
            with z.open(i) as f:
                lines.append((rel.encode("utf-8"), _sha256_stream(f), rel))
    if not lines:
        sys.exit(f"{zip_file}: keine Dateien unter {prefix}")
    return _hash_lines(lines)


def pack_licenses(root, check):
    f = pathlib.Path(root).joinpath(*SD_PACK_DIR, "LICENSES.txt")
    text = pack_licenses_text()
    if check:
        if not f.is_file() or f.read_text(encoding="utf-8") != text:
            sys.exit(f"{f} ist veraltet: python tools/sdcpp.py cuda-licenses {root}")
        print("LICENSES.txt aktuell")
    else:
        f.write_text(text, encoding="utf-8", newline="\n")
        print("LICENSES.txt geschrieben")


def pack_selftest():
    import tempfile
    conf = load()
    errs = check_pack_conf(conf)
    assert not errs, errs
    assert pack_id(conf).startswith("cs-") and pack_id(conf) == pack_id(load())
    t = pack_licenses_text()
    assert "CUDA pack for images" in t and "NVIDIA" in t and pack_assets(conf)[0]["asset"] in t, "Lizenztext des CUDA-Pakets"
    # Größe: beide Archive zusammen (gepackt) klar unter GitHubs 2 GiB je Datei
    arc, rt = pack_assets(conf)
    assert arc["size"] + rt["size"] < (2 << 30) - (256 << 20), "CUDA-Paket für Bilder wäre zu groß"
    with tempfile.TemporaryDirectory() as tdir:
        r = pathlib.Path(tdir) / SD_PACK_ROOT
        d = r.joinpath(*SD_PACK_DIR)
        d.mkdir(parents=True)
        (d / SD_PACK_INFO).write_text("{}", encoding="utf-8")
        (d / "sd-server.exe").write_bytes(b"MZ")
        h = pack_content_hash(r)
        for v in ("1.2.3", "9.9.9"):
            zp = pathlib.Path(tdir) / f"s-{v}.zip"
            pack_zip(r, zp, v)
            assert pack_zip_content_hash(zp, f"paneldeck-{v}-{SD_PACK_ROOT}/") == h
        (d / "LICENSES.txt").write_text("x", encoding="utf-8")
        assert pack_content_hash(r) != h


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
    elif cmd == "cuda-fetch":
        pack_fetch("--locked" in rest)
    elif cmd == "cuda-scan":
        common.scan_exit(pack_scan)
    elif cmd == "cuda-build":
        pack_build(rest[0], rest[rest.index("--version") + 1])
    elif cmd == "cuda-zip":
        pack_zip(rest[0], rest[1], rest[rest.index("--version") + 1])
    elif cmd == "cuda-content-hash":
        print(pack_content_hash(rest[0]))
    elif cmd == "cuda-zip-content-hash":
        print(pack_zip_content_hash(rest[0], rest[1]))
    elif cmd == "cuda-licenses":
        pack_licenses(rest[0], "--check" in rest)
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
