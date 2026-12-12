#!/usr/bin/env python3
"""Sammelt die Lizenztexte aller Abhängigkeiten (cargo metadata) in THIRD_PARTY_LICENSES.txt.

Verwendung:  python tools/gen_licenses.py          -> schreibt THIRD_PARTY_LICENSES.txt
             python tools/gen_licenses.py --check  -> bricht ab, wenn die Datei veraltet ist (Cargo.lock geändert)

MIT, Apache-2.0, BSD u. a. verlangen, dass beim Weitergeben der fertigen Programmdatei die Lizenztexte mitgeliefert werden.
Gleiche Texte (gleicher Inhalt) werden nur einmal ausgegeben, davor steht, für welche Pakete sie gelten.
"""
import hashlib, json, pathlib, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_LICENSES.txt"
EXTRA = ROOT / "tools" / "license-extra"   # Originaltexte aus den Upstream-Repos für Pakete, deren Crate-Archiv keine Lizenzdatei enthält
EXTRA_MAP = {
    "egui-MIT.txt egui-Apache.txt": "ecolor eframe egui egui-wgpu egui-winit egui_glow emath epaint",
    "egui-MIT.txt egui-Apache.txt egui-fonts-OFL.txt egui-fonts-UFL.txt": "epaint_default_fonts",
    "wgpu-MIT.txt wgpu-Apache.txt": "naga wgpu wgpu-core wgpu-core-deps-windows-linux-android wgpu-hal wgpu-types",
    "profiling-MIT.txt": "profiling",
    "glrs-Apache.txt": "gl_generator khronos_api",
    "clipboardwin-BSL.txt": "clipboard-win",
    "hexf-CC0.txt": "hexf-parse",
    # underskrift (#524): geänderte Fassung in vendor/underskrift ([patch.crates-io]); cargo metadata liefert sie als
    # Pfad-Abhängigkeit mit manifest_path im vendor-Ordner, daher greift dieselbe Zuordnung. Upstream ohne Lizenzdatei.
    "underskrift-BSD-2-Clause.txt": "underskrift",
    # tsp-ltv (#524, von underskrift genutzt): Crate ohne Lizenzdatei, Text aus dem Upstream-Repo.
    "tsp-ltv-BSD-2-Clause.txt": "tsp-ltv",
    # KaTeX-Schriften (OFL-1.1) aus dem Crate-Archiv von ratex-katex-fonts (fonts/OFL.txt), Formeln der Markdown-Ansicht (#526).
    "katex-fonts-OFL.txt ratex-MIT.txt": "ratex-katex-fonts",
    # RaTeX (MIT) ohne Lizenzdatei im Crate-Archiv: Text aus dem Upstream-Repo github.com/erweixin/RaTeX (Commit 9085bdd).
    "ratex-MIT.txt": "ratex-font ratex-font-loader ratex-layout ratex-lexer ratex-parser ratex-svg ratex-types ratex-unicode-font",
}
EXTRA_BY_PKG = {pkg: files.split() for files, pkgs in EXTRA_MAP.items() for pkg in pkgs.split()}
# In die Programmdatei eingebettete Bestandteile, die keine Crates sind (Name, Version, Lizenz, Dateien in tools/license-extra/).
# Lucide: Version wie in tools/update-lucide.ps1 (das Skript schreibt auch die Lizenzdatei).
EMBEDDED = [
    ("lucide-static (Lucide-Icons, Schrift assets/fonts/lucide.ttf.deflate)", "1.66.0", "ISC (aus Feather abgeleitete Icons: MIT)", ["lucide-LICENSE.txt"]),
    # Grammatiken der Syntaxfarben (#312): von two-face eingebettet; die Datei erzeugt und prüft der Test
    # editor::syntax::tests::grammar_licences_are_listed (Version = die von two-face in der Liste oben).
    ("Grammatiken der Syntaxfarben (bat, eingebettet über two-face)", "wie two-face", "je Grammatik (MIT, Sublime, BSD, Apache-2.0, Unlicense)", ["two-face-syntaxes.md"]),
]
# Mitgelieferte Programmdateien, die keine Crates sind (Version aus dem Fetch-Skript).
FETCH_CONPTY = ROOT / "tools" / "fetch-conpty.ps1"
WANT = ("license", "licence", "copying", "copyright", "notice", "unlicense")


# Release-Ziele: Windows, (ab 2.5.0) Linux (#149) und macOS (#150, Universal: arm64 + x86_64). Eine gemeinsame Datei für alle Release-Dateien (Vereinigung).
PLATFORMS = ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin")


def collect():
    packages = {}
    for platform in PLATFORMS:
        meta = json.loads(subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", platform],
            cwd=ROOT, capture_output=True, text=True, check=True, encoding="utf-8").stdout)
        for p in meta["packages"]:
            packages.setdefault(p["id"], p)
    own = {i for i, p in packages.items() if p["name"] in ("paneldeck", "paneldeck-ls", "paneldeck-shell")}
    entries = []  # (name, version, license, [(dateiname, text)])
    for p in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
        if p["id"] in own:
            continue
        d = pathlib.Path(p["manifest_path"]).parent
        texts = []
        for f in sorted(d.iterdir()):
            if f.is_file() and f.name.lower().startswith(WANT) and f.suffix.lower() in ("", ".txt", ".md"):
                try:
                    texts.append((f.name, f.read_text(encoding="utf-8").strip()))
                except (UnicodeDecodeError, OSError):
                    pass
        if not texts:
            for fn in EXTRA_BY_PKG.get(p["name"], []):
                texts.append((fn, (EXTRA / fn).read_text(encoding="utf-8").strip()))
        entries.append([p["name"], p["version"], p.get("license") or "(siehe Datei)", texts, p.get("repository")])
    for name, ver, lic, files in EMBEDDED:
        entries.append([name, ver, lic, [(fn, (EXTRA / fn).read_text(encoding="utf-8").strip()) for fn in files], None])
    # Pakete ohne eigene Lizenzdatei (Workspaces): Texte eines Geschwister-Pakets aus demselben Repository übernehmen.
    by_repo = {}
    for e in entries:
        if e[3] and e[4]:
            by_repo.setdefault(e[4], e[3])
    for e in entries:
        if not e[3] and e[4] in by_repo:
            e[3] = by_repo[e[4]]
    return [tuple(e[:4]) for e in entries]


def bundled():
    """(Name, Version, Lizenz, Lizenztext) der mitgelieferten Programmdateien."""
    import re
    m = re.search(r"^\$Version = '([^']+)'", FETCH_CONPTY.read_text(encoding="utf-8"), re.M)
    if not m:
        sys.exit("tools/fetch-conpty.ps1: $Version nicht gefunden")
    # Lizenz und Hinweise Dritter (NOTICE.md von microsoft/terminal: in OpenConsole einkompilierter Fremdcode)
    texts = [(EXTRA / f).read_text(encoding="utf-8").strip() for f in ("conpty-MIT.txt", "conpty-NOTICE.md")]
    out = [("Microsoft.Windows.Console.ConPTY (conpty.dll, OpenConsole.exe)", m.group(1), "MIT", "\n\n\n".join(texts))]
    # Optionale Komponente llama.cpp (#404, Voll-Installer und ZIP mit llama.cpp): alles, was in den Archiven steckt
    # (tools/llamacpp.json, Texte in tools/license-extra/llamacpp/). Fehlt ein Text, bricht das Skript ab.
    conf = json.loads((ROOT / "tools" / "llamacpp.json").read_text(encoding="utf-8"))
    for x in conf["licenses"]:
        files = [EXTRA / "llamacpp" / f for f in x["files"]]
        missing = [str(f) for f in files if not f.is_file()]
        if missing:
            sys.exit(f"Lizenztext fehlt: {', '.join(missing)}")
        name = f"{x['name']} (Komponente llama.cpp {conf['build']})"
        out.append((name, x["version"], x["license"], "\n\n\n".join(f.read_text(encoding="utf-8").strip() for f in files)))
    # Optionale Komponente stable-diffusion.cpp (#483, Bildgenerierung): ebenso aus tools/sdcpp.json und
    # tools/license-extra/sdcpp/.
    conf = json.loads((ROOT / "tools" / "sdcpp.json").read_text(encoding="utf-8"))
    for x in conf["licenses"]:
        files = [EXTRA / "sdcpp" / f for f in x["files"]]
        missing = [str(f) for f in files if not f.is_file()]
        if missing:
            sys.exit(f"Lizenztext fehlt: {', '.join(missing)}")
        name = f"{x['name']} (Komponente stable-diffusion.cpp {conf['build']})"
        out.append((name, x["version"], x["license"], "\n\n\n".join(f.read_text(encoding="utf-8").strip() for f in files)))
    return out


def render():
    entries = collect()
    by_text = {}   # sha -> (text, [pakete])
    missing = []
    for name, ver, lic, texts in entries:
        if not texts:
            missing.append(f"{name} {ver} ({lic})")
        for _fn, t in texts:
            h = hashlib.sha256(" ".join(t.split()).encode()).hexdigest()
            by_text.setdefault(h, (t, []))[1].append(f"{name} {ver}")
    out = ["Lizenztexte der Abhängigkeiten von Paneldeck", "=" * 46, "",
           "Paneldeck selbst steht unter der MIT-Lizenz (Datei LICENSE). Die folgenden Pakete werden in die Programmdatei",
           "eingebunden; ihre Lizenztexte stehen unten (gleiche Texte nur einmal). Die eingebetteten Schriften haben eigene",
           "Lizenzdateien im Ordner assets/fonts/ (SIL Open Font License 1.1; Lucide-Icons: ISC, siehe unten).", "",
           "Pakete und ihre Lizenz-Ausdrücke:", ""]
    for name, ver, lic, _ in entries:
        out.append(f"  {name} {ver} - {lic}")
    if missing:
        out += ["", "Pakete ohne eigene Lizenzdatei im Quellpaket (Lizenz laut Cargo.toml oben):"] + [f"  {m}" for m in missing]
    out += ["", "Mitgelieferte Programmdateien (neben paneldeck.exe, unverändert; llama.cpp nur mit der optionalen Komponente):", ""]
    extra = bundled()
    for name, ver, lic, _ in extra:
        out.append(f"  {name} {ver} - {lic}")
    out.append("")
    for i, (t, pk) in enumerate(sorted(by_text.values(), key=lambda v: v[1][0]), 1):
        out += ["", "-" * 78, f"Text {i} – gilt für: " + ", ".join(sorted(set(pk))), "-" * 78, "", t, ""]
    for name, ver, _lic, t in extra:
        out += ["", "-" * 78, f"Mitgeliefert: {name} {ver}", "-" * 78, "", t, ""]
    return "\n".join(out) + "\n"


if __name__ == "__main__":
    text = render()
    if "--check" in sys.argv:
        old = OUT.read_text(encoding="utf-8") if OUT.exists() else ""
        if old.replace("\r\n", "\n") != text:
            sys.exit("THIRD_PARTY_LICENSES.txt ist veraltet: python tools/gen_licenses.py")
        print("THIRD_PARTY_LICENSES.txt aktuell")
    else:
        OUT.write_bytes(text.encode("utf-8"))
        print(f"geschrieben: {OUT.name} ({len(text) // 1024} KB)")
