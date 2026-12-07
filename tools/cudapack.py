#!/usr/bin/env python3
"""CUDA-Paket bauen (#482) – nur auf dem Build-Rechner; Paneldeck lädt das fertige Paket nur auf Klick („CUDA-Paket installieren“).

Verwendung (immer mit PYTHONUTF8=1):
  python tools/cudapack.py fetch [--locked]   je Komponente den gepinnten CUDA-Build und das Laufzeit-Archiv (cudart-…) in den
                                              Cache laden (je Archiv ein eigener neuer Ordner) und gegen das gepinnte sha256,
                                              den GitHub-Digest und die Größe prüfen; --locked (release.sh): alles gepinnt
  python tools/cudapack.py scan               Archive mit Microsoft Defender prüfen (tools/defender-scan.ps1) – vor dem ersten
                                              Ausführen
  python tools/cudapack.py build <ziel> --version <v>
                                              <ziel>/cuda-pack/ zusammenstellen: cuda/ (nur cudart, cublas, cublasLt + cuda-pack.json
                                              + LICENSES.txt) und <komponente>/cuda/ (nur llama-server und die Bibliotheken, die es
                                              lädt, + LICENSES.txt); gemeinsamer Ordner cuda/, solange die CUDA-Hauptversion gleich
                                              ist, sonst die Laufzeit neben dem Build der Komponente (plan_layout)
  python tools/cudapack.py zip <ziel>/cuda-pack <datei.zip> --version <v>
                                              ZIP mit dem Präfix paneldeck-<v>-cuda-pack/ (ZIP64), Release-Datei
                                              paneldeck-<v>-cuda-pack.zip
  python tools/cudapack.py plan --full-zip <zip> --pack-zip <zip> --cuda-dir <ziel>/cuda-pack [--nsis-bytes <n>]
                                              Größenprüfung: passt CUDA in Full-ZIP und Full-Installer (GitHub: 2 GiB je Datei,
                                              NSIS: höchstens 2 GiB Daten, /SOLID: unkomprimiert gezählt)? Gibt „decision: pack“
                                              bzw. „decision: embed“ aus. Paneldeck liefert CUDA immer als eigenes Paket aus; bei
                                              „embed“ gibt release.sh nur einen Hinweis aus (Einbetten ist nicht umgesetzt).
  python tools/cudapack.py content-hash <ziel>/cuda-pack
                                              Inhalts-Hash des zusammengestellten Pakets (SHA-256 über die nach Pfad sortierten
                                              Zeilen „<sha256>  <pfad>“, wie tools/llamacpp.py; unabhängig von Zeitstempeln und
                                              von der Paneldeck-Version) – release.sh hält damit den Komponenten-Cache fest
  python tools/cudapack.py zip-content-hash <zip> <präfix>
                                              derselbe Hash über die Dateien unter <präfix> eines ZIPs (ohne Auspacken): Gegenprobe
                                              an paneldeck-<v>-cuda-pack.zip
  python tools/cudapack.py licenses <ziel>/cuda-pack [--check]
                                              LICENSES.txt beider Teile erzeugen bzw. prüfen
  python tools/cudapack.py selftest           Prüfungen ohne Netz (Aufteilung, Größenentscheidung, Konfiguration)

Exit-Code von scan: 0 sauber · 1 Defender-Treffer · 3 Prüfung nicht möglich · 4 Fehler im Skript (wie tools/llamacpp.py).

Cache: PANELDECK_CUDAPACK_CACHE, sonst E:\\paneldeck-test\\cudapack-cache (Windows) bzw. ~/.cache/paneldeck-cudapack.
Größen (gemessen 2026-12-04 an den Verzeichnissen der Archive, ohne sie zu laden): llama.cpp-CUDA-Build ≈ 830 MB ausgepackt
(ggml-cuda.dll 798 MB), Laufzeit 574 MB; zusammen gepackt ≈ 750 MB. Full-Installer 3.5.2 hat 1,53 GB Daten – mit CUDA ≈ 2,9 GB,
über der NSIS-Grenze: daher das eigene Paket.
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
CONF = ROOT / "tools" / "cudapack.json"
LLAMA_CONF = ROOT / "tools" / "llamacpp.json"
LIC = ROOT / "tools" / "license-extra" / "cuda"
UA = "paneldeck-cudapack-build"
ALLOWED = ("https://github.com/ggml-org/llama.cpp/releases/download/", "https://objects.githubusercontent.com/", "https://release-assets.githubusercontent.com/")
SHARED = "cuda"          # gemeinsamer Ordner der Laufzeit (src/llm/gpu.rs: SHARED_DIR)
BUILD_DIR = "cuda"       # Ordner des CUDA-Builds in der Komponente (gpu.rs: PACK_BUILD_DIR)
PACK_INFO = "cuda-pack.json"
GIB = 1 << 30
GITHUB_LIMIT = 2 * GIB   # je Release-Datei
NSIS_LIMIT = 2 * GIB     # Daten eines Installers (Offsets sind 32 Bit mit Vorzeichen; /SOLID zählt unkomprimiert)
MARGIN = 64 << 20        # Reserve für Programm, Lizenzen, künftiges Wachstum
SCAN_SCRIPT_ERROR = 4

sys.path.insert(0, str(ROOT / "tools"))
import llamacpp  # noqa: E402  (gleiche Hilfen: verify, safe_member, licenses_text)


def cache_dir():
    c = os.environ.get("PANELDECK_CUDAPACK_CACHE")
    if c:
        return pathlib.Path(c)
    if os.name == "nt":
        return pathlib.Path(r"E:\paneldeck-test\cudapack-cache")
    return pathlib.Path.home() / ".cache" / "paneldeck-cudapack"


def load():
    return json.loads(CONF.read_text(encoding="utf-8"))


def archives(conf):
    """(Komponente, Rolle, Eintrag) für alle Archive: je Komponente der CUDA-Build und die Laufzeit."""
    for c in conf["components"]:
        for role in ("archive", "runtime"):
            yield c, role, c[role]


def archive_path(c, a):
    return cache_dir() / c["build"] / a["asset"].removesuffix(".zip") / a["asset"]


def check_conf(conf):
    """Konfiguration prüfen (ohne Netz): Build = der von tools/llamacpp.json, Pins vollständig, Laufzeit-DLLs passend zur Hauptversion."""
    errs = []
    llama = json.loads(LLAMA_CONF.read_text(encoding="utf-8"))
    names = set()
    for c in conf["components"]:
        if c["name"] in names:
            errs.append(f"{c['name']}: doppelt")
        names.add(c["name"])
        if c["name"] == "llamacpp" and c["build"] != llama["build"]:
            errs.append(f"llamacpp: CUDA-Build {c['build']} ≠ gepinnter Build {llama['build']} in tools/llamacpp.json")
        for role in ("archive", "runtime"):
            a = c.get(role) or {}
            for k in ("asset", "url", "size", "sha256", "upstream_sha256"):
                if not a.get(k):
                    errs.append(f"{c['name']}.{role}: {k} fehlt")
            if a.get("url") and not a["url"].startswith(ALLOWED[0]):
                errs.append(f"{c['name']}.{role}: Quelle nicht erlaubt: {a['url']}")
            if a.get("url") and a.get("asset") and not a["url"].endswith("/" + a["asset"]):
                errs.append(f"{c['name']}.{role}: URL passt nicht zum Asset")
            if a.get("sha256") and len(a["sha256"]) != 64:
                errs.append(f"{c['name']}.{role}: sha256 ungültig")
        if "llama-server.exe" not in c.get("keep", []) or c.get("server") not in c.get("keep", []):
            errs.append(f"{c['name']}: keep muss das Programm enthalten")
    m = conf["cuda_major"]
    if sorted(conf["runtime_keep"]) != sorted([f"cudart64_{m}.dll", f"cublas64_{m}.dll", f"cublasLt64_{m}.dll"]):
        errs.append(f"runtime_keep passt nicht zu cuda_major {m} (nur cudart, cublas, cublasLt)")
    for x in conf["licenses"]:
        for f in x["files"]:
            if not (LIC / f).is_file():
                errs.append(f"Lizenztext fehlt: tools/license-extra/cuda/{f}")
    return errs


def plan_layout(components, shared_major):
    """Wie src/llm/gpu.rs::plan: gemeinsamer Ordner cuda/ für alle Komponenten mit der Hauptversion des Pakets (der ersten
    Komponente), die anderen bekommen ihre Laufzeit neben ihren Build. Liefert [(name, Hauptversion, gemeinsam?)]."""
    return [(c["name"], c["cuda_major"], c["cuda_major"] == shared_major) for c in components]


def pack_id(conf):
    """Kennung des Paketinhalts (cp-<hex>): nur aus den Pins, nicht aus der Paneldeck-Version."""
    keys = [(c["name"], c["build"], c["archive"]["sha256"], c["runtime"]["sha256"], sorted(c["keep"])) for c in conf["components"]]
    blob = json.dumps([conf["cuda_major"], conf["cuda_version"], sorted(conf["runtime_keep"]), keys], sort_keys=True).encode()
    return "cp-" + hashlib.sha256(blob).hexdigest()[:16]


def fetch(locked):
    conf = load()
    errs = check_conf(conf)
    if errs:
        sys.exit("tools/cudapack.json: " + "; ".join(errs))
    for c, role, a in archives(conf):
        if locked and not (a.get("sha256") and a.get("upstream_sha256")):
            sys.exit(f"{a['asset']}: sha256 fehlt in tools/cudapack.json")
        p = archive_path(c, a)
        v = {"name": a["asset"], **a}
        if not p.is_file():
            p.parent.mkdir(parents=True, exist_ok=True)
            other = [f.name for f in p.parent.iterdir() if f.name != p.name + ".part"]
            if other:
                sys.exit(f"{p.parent} enthält schon anderes ({', '.join(other)}) – Ordner prüfen und leeren")
            part = p.with_name(p.name + ".part")
            # Große Archive (bis ~400 MB) in Stücken laden und prüfen, dann umbenennen (ein falsches Archiv landet nie im Cache).
            h = hashlib.sha256()
            req = urllib.request.Request(a["url"], headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=600) as r, open(part, "wb") as f:
                if not r.geturl().startswith(ALLOWED):
                    sys.exit(f"Weiterleitung auf eine nicht erlaubte Quelle: {r.geturl()}")
                n = 0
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
        verify_file(v, p)
        print(f"{a['asset']}: ok ({role}, pinned sha256 = upstream digest), {p.stat().st_size // 1048576} MB")


def verify_file(v, p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    d = h.hexdigest()
    if d != v["sha256"]:
        sys.exit(f"{v['name']}: SHA-256 {d} passt nicht zum gepinnten Wert {v['sha256']}")
    if d != v.get("upstream_sha256", ""):
        sys.exit(f"{v['name']}: SHA-256 passt nicht zum GitHub-Digest")
    if v.get("size") and p.stat().st_size != v["size"]:
        sys.exit(f"{v['name']}: Größe {p.stat().st_size} statt {v['size']}")


def scan():
    conf = load()
    files = [archive_path(c, a) for c, _, a in archives(conf)]
    for f in files:
        if not f.is_file():
            sys.exit(f"{f} fehlt im Cache – zuerst: python tools/cudapack.py fetch")
    ps = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "tools" / "defender-scan.ps1")] + [str(f) for f in files]
    return subprocess.run(ps).returncode


def extracted(c, a):
    """Archiv frisch prüfen und auspacken nach <cache>/…/x/ (sichere Pfade; ein älterer Auspack-Ordner wird nie weiterverwendet)."""
    p = archive_path(c, a)
    if not p.is_file():
        sys.exit(f"{a['asset']} fehlt im Cache – zuerst: python tools/cudapack.py fetch")
    verify_file({"name": a["asset"], **a}, p)
    out, tmp = p.parent / "x", p.parent / "x.tmp"
    shutil.rmtree(out, ignore_errors=True)
    shutil.rmtree(tmp, ignore_errors=True)
    if out.exists() or tmp.exists():
        sys.exit(f"{out} bzw. {tmp} ließ sich nicht entfernen")
    tmp.mkdir()
    with zipfile.ZipFile(p) as z:
        for i in z.infolist():
            if not llamacpp.safe_member(tmp, i.filename):
                sys.exit(f"{a['asset']}: unsicherer Pfad im ZIP: {i.filename}")
        z.extractall(tmp)
    tmp.rename(out)
    return out


def dir_size(d):
    return sum(f.stat().st_size for f in pathlib.Path(d).rglob("*") if f.is_file())


def cuda_licenses_text():
    conf = load()
    out = [f"CUDA pack of Paneldeck – CUDA {conf['cuda_version']} runtime", "=" * 60, "",
           "This folder contains only the CUDA runtime DLLs " + ", ".join(conf["runtime_keep"]) + " (unchanged), from the",
           "runtime archives " + ", ".join(c["runtime"]["asset"] for c in conf["components"]) + " of https://github.com/ggml-org/llama.cpp.",
           "The CUDA builds of the components (llamacpp\\cuda\\) carry their own LICENSES.txt.", ""]
    for x in conf["licenses"]:
        out += ["", "-" * 78, f"{x['name']} {x['version']} – {x['license']}", f"Source: {x['source_url']}", "-" * 78, ""]
        for f in x["files"]:
            p = LIC / f
            if not p.is_file():
                sys.exit(f"Lizenztext fehlt: tools/license-extra/cuda/{f} ({x['name']})")
            out += [p.read_text(encoding="utf-8").strip(), ""]
    return "\n".join(out) + "\n"


def component_licenses_text(c):
    if c["name"] == "llamacpp":
        return llamacpp.licenses_text().replace("The folders cpu\\ and vulkan\\ contain", "This folder (CUDA build) and the folders cpu\\ and vulkan\\ contain", 1)
    # Nur llama.cpp ist im Paket; stable-diffusion.cpp (#483) hat ab 3.10.0 ein eigenes CUDA-Paket für Bilder (tools/sdcpp.py cuda-*,
    # sdcpp_note in tools/cudapack.json).
    sys.exit(f"{c['name']}: Lizenztext der Komponente unbekannt")


def build(out, version):
    conf = load()
    errs = check_conf(conf)
    if errs:
        sys.exit("tools/cudapack.json: " + "; ".join(errs))
    root = pathlib.Path(out) / "cuda-pack"
    shutil.rmtree(root, ignore_errors=True)
    shared = root / SHARED
    shared.mkdir(parents=True)
    major = conf["cuda_major"]
    layout = plan_layout(conf["components"], major)
    llama_in_archive = {x["in_archive"] for x in json.loads(LLAMA_CONF.read_text(encoding="utf-8"))["licenses"] if x.get("in_archive")}
    shipped_runtime = set()
    for c, (name, cmaj, is_shared) in zip(conf["components"], layout):
        dst = root / name / BUILD_DIR
        dst.mkdir(parents=True)
        src = extracted(c, c["archive"])
        names = sorted(f.name for f in src.iterdir() if f.is_file())
        for n in names:
            if llamacpp.is_license(n) and n not in llama_in_archive:
                sys.exit(f"{c['archive']['asset']}: Lizenzdatei {n} steht nicht in tools/llamacpp.json (licenses[].in_archive)")
        kept = [n for n in names if any(fnmatch.fnmatch(n.lower(), k.lower()) for k in c["keep"])]
        if c["server"] not in kept or "ggml-cuda.dll" not in kept:
            sys.exit(f"{c['archive']['asset']}: {c['server']} oder ggml-cuda.dll fehlt")
        for n in kept:
            shutil.copy2(src / n, dst / n)
        # Laufzeit: gemeinsam in cuda/ (einmal) bzw. neben dem Build
        rt_src = extracted(c, c["runtime"])
        rt_dst = shared if is_shared else dst
        want = [f"cudart64_{cmaj}.dll", f"cublas64_{cmaj}.dll", f"cublasLt64_{cmaj}.dll"]
        have = {f.name for f in rt_src.iterdir() if f.is_file()}
        for d in want:
            if d not in have:
                sys.exit(f"{c['runtime']['asset']}: {d} fehlt")
            if not (is_shared and d in shipped_runtime):
                shutil.copy2(rt_src / d, rt_dst / d)
            if is_shared:
                shipped_runtime.add(d)
        extra = sorted(have - set(want))
        if extra:
            print(f"  {c['runtime']['asset']}: nicht übernommen: {', '.join(extra)}")
        (dst / "LICENSES.txt").write_text(component_licenses_text(c), encoding="utf-8")
        print(f"  {name}: {len(kept)} Dateien, {dir_size(dst) / 1048576:.1f} MB ({'Laufzeit in cuda/' if is_shared else 'Laufzeit neben dem Build'})")
        # Startet llama-server mit der Laufzeit aus cuda/ im PATH? (nur --version, nie ein Modell; ohne NVIDIA-Treiber lädt
        # ggml-cuda.dll nicht, --version geht trotzdem)
        if os.name == "nt":
            env = dict(os.environ)
            env["PATH"] = str(shared) + os.pathsep + env.get("PATH", "")
            r = subprocess.run([str(dst / c["server"]), "--version"], capture_output=True, text=True, timeout=120, cwd=dst, env=env)
            if r.returncode != 0 or c["build"].lstrip("b") not in (r.stdout + r.stderr):
                sys.exit(f"{name}: {c['server']} --version scheitert im zusammengestellten Ordner:\n{r.stdout}{r.stderr}")
    info = {"format": 1, "id": pack_id(conf), "cuda_major": major, "cuda_version": conf["cuda_version"],
            "min_driver_windows": conf["min_driver_windows"], "recommended_driver_windows": conf["recommended_driver_windows"],
            "components": [{"name": n, "build": c["build"], "cuda_major": m, "shared": s} for c, (n, m, s) in zip(conf["components"], layout)],
            "size_bytes": dir_size(root)}
    (shared / PACK_INFO).write_text(json.dumps(info, indent=2), encoding="utf-8")
    (shared / "LICENSES.txt").write_text(cuda_licenses_text(), encoding="utf-8")
    print(f"CUDA-Paket ({info['id']}): {dir_size(root) / 1048576:.1f} MB in {root} (für Paneldeck {version})")


def make_zip(root, dest, version):
    root = pathlib.Path(root)
    if not (root / SHARED / PACK_INFO).is_file():
        sys.exit(f"{root}: kein zusammengestelltes CUDA-Paket (zuerst build)")
    pre = f"paneldeck-{version}-cuda-pack/"
    dest = pathlib.Path(dest)
    dest.unlink(missing_ok=True)
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED, compresslevel=9, allowZip64=True) as z:
        for p in sorted(root.rglob("*")):
            if p.is_file():
                z.write(p, pre + p.relative_to(root).as_posix())
    print(f"{dest}: {dest.stat().st_size / 1048576:.1f} MB")


def decide(full_zip, pack_zip, nsis_bytes, cuda_bytes):
    """Größenentscheidung (#482): „embed“, wenn das Full-ZIP mit CUDA unter GitHubs Grenze bliebe UND der Full-Installer mit
    CUDA unter der NSIS-Grenze (unkomprimiert, /SOLID); sonst „pack“. Liefert (Entscheidung, Gründe)."""
    reasons = []
    zip_with = full_zip + pack_zip
    if zip_with + MARGIN > GITHUB_LIMIT:
        reasons.append(f"Full-ZIP mit CUDA ≈ {zip_with / GIB:.2f} GiB > {GITHUB_LIMIT / GIB:.0f} GiB (GitHub, je Datei)")
    nsis_with = nsis_bytes + cuda_bytes
    if nsis_with + MARGIN > NSIS_LIMIT:
        reasons.append(f"Full-Installer mit CUDA ≈ {nsis_with / GIB:.2f} GiB Daten > {NSIS_LIMIT / GIB:.0f} GiB (NSIS)")
    return ("pack" if reasons else "embed"), reasons


def plan(args):
    def arg(k):
        if k not in args:
            sys.exit(f"plan: {k} fehlt")
        return args[args.index(k) + 1]
    full = pathlib.Path(arg("--full-zip"))
    full_zip = full.stat().st_size
    pack_zip = pathlib.Path(arg("--pack-zip")).stat().st_size
    if "--nsis-bytes" in args:
        nsis = int(arg("--nsis-bytes"))
    else:
        # Der Full-Installer enthält dieselben Dateien wie das Full-ZIP: seine Daten = ausgepackte Größe des ZIPs
        with zipfile.ZipFile(full) as z:
            nsis = sum(i.file_size for i in z.infolist())
    cuda = dir_size(arg("--cuda-dir"))
    if pack_zip >= GITHUB_LIMIT:
        sys.exit(f"Das CUDA-Paket selbst ist {pack_zip / GIB:.2f} GiB groß – über GitHubs Grenze je Datei")
    d, reasons = decide(full_zip, pack_zip, nsis, cuda)
    print(f"CUDA-Paket: {pack_zip / 1048576:.0f} MB gepackt, {cuda / 1048576:.0f} MB ausgepackt; Full-ZIP {full_zip / 1048576:.0f} MB, Full-Installer-Daten {nsis / 1048576:.0f} MB")
    for r in reasons:
        print(f"  {r}")
    print(f"decision: {d}")


def _hash_lines(lines):
    lines.sort(key=lambda x: x[0])
    return hashlib.sha256("".join(f"{h}  {rel}\n" for _, h, rel in lines).encode("utf-8")).hexdigest()


def _sha256_stream(f):
    h = hashlib.sha256()
    for chunk in iter(lambda: f.read(1 << 20), b""):
        h.update(chunk)
    return h.hexdigest()


def content_hash(root):
    """Inhalts-Hash des zusammengestellten Pakets (release.sh: Komponenten-Cache); leer = Fehler."""
    root = pathlib.Path(root)
    if not (root / SHARED / PACK_INFO).is_file():
        sys.exit(f"{root}: kein zusammengestelltes CUDA-Paket (zuerst build)")
    lines = []
    for p in root.rglob("*"):
        if p.is_file() and not p.is_symlink():
            rel = p.relative_to(root).as_posix()
            with open(p, "rb") as f:
                lines.append((rel.encode("utf-8"), _sha256_stream(f), rel))
    return _hash_lines(lines)


def zip_content_hash(zip_file, prefix):
    """Derselbe Hash wie content_hash über die Dateien unter `prefix` eines ZIPs (ohne Auspacken)."""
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


def licenses(root, check):
    conf = load()
    root = pathlib.Path(root)
    want = {root / SHARED / "LICENSES.txt": cuda_licenses_text()}
    for c in conf["components"]:
        want[root / c["name"] / BUILD_DIR / "LICENSES.txt"] = component_licenses_text(c)
    for f, text in want.items():
        if check:
            if not f.is_file() or f.read_text(encoding="utf-8") != text:
                sys.exit(f"{f} ist veraltet: python tools/cudapack.py licenses {root}")
        else:
            f.write_text(text, encoding="utf-8")
    print("LICENSES.txt aktuell" if check else "LICENSES.txt geschrieben")


def selftest():
    conf = load()
    errs = check_conf(conf)
    assert not errs, errs
    # Aufteilung wie gpu.rs::plan
    a = [{"name": "llamacpp", "cuda_major": 12}, {"name": "sdcpp", "cuda_major": 12}, {"name": "x", "cuda_major": 13}]
    assert plan_layout(a, 12) == [("llamacpp", 12, True), ("sdcpp", 12, True), ("x", 13, False)]
    # Größenentscheidung: gemessene Größen von 3.5.2 + CUDA → eigenes Paket (NSIS), kleine Zahlen → einbetten
    mb = 1 << 20
    d, r = decide(587 * mb, 752 * mb, 1529 * mb, 1404 * mb)
    assert d == "pack" and len(r) == 1 and "NSIS" in r[0], (d, r)
    assert decide(100 * mb, 100 * mb, 100 * mb, 200 * mb) == ("embed", [])
    assert decide(1500 * mb, 700 * mb, 100 * mb, 100 * mb)[0] == "pack", "GitHub-Grenze"
    assert pack_id(conf).startswith("cp-") and pack_id(conf) == pack_id(load())
    # Laufzeit-DLLs: nur die drei
    assert len(conf["runtime_keep"]) == 3
    # Inhalts-Hash: Ordner und daraus gebautes ZIP ergeben denselben Wert, unabhängig von der Version im Präfix
    import tempfile
    with tempfile.TemporaryDirectory() as t:
        r = pathlib.Path(t) / "cuda-pack"
        (r / SHARED).mkdir(parents=True)
        (r / "llamacpp" / BUILD_DIR).mkdir(parents=True)
        (r / SHARED / PACK_INFO).write_text("{}", encoding="utf-8")
        (r / "llamacpp" / BUILD_DIR / "llama-server.exe").write_bytes(b"x" * 10)
        h = content_hash(r)
        assert len(h) == 64
        for v in ("1.2.3", "9.9.9"):
            zp = pathlib.Path(t) / f"p-{v}.zip"
            make_zip(r, zp, v)
            assert zip_content_hash(zp, f"paneldeck-{v}-cuda-pack/") == h
        (r / SHARED / "LICENSES.txt").write_text("y", encoding="utf-8")
        assert content_hash(r) != h
    print("cudapack selftest ok")


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    cmd, rest = a[0], a[1:]
    if cmd == "fetch":
        fetch("--locked" in rest)
    elif cmd == "scan":
        llamacpp.scan_exit(scan)
    elif cmd == "build":
        build(rest[0], rest[rest.index("--version") + 1])
    elif cmd == "zip":
        make_zip(rest[0], rest[1], rest[rest.index("--version") + 1])
    elif cmd == "plan":
        plan(rest)
    elif cmd == "content-hash":
        print(content_hash(rest[0]))
    elif cmd == "zip-content-hash":
        print(zip_content_hash(rest[0], rest[1]))
    elif cmd == "licenses":
        licenses(rest[0], "--check" in rest)
    elif cmd == "selftest":
        selftest()
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
