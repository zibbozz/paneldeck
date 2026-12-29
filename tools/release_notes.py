"""Erzeugt die Release-Texte für GitHub (zweisprachig: Englisch oben, Deutsch darunter).

Englisch: docs/release-notes/<version>.en.md (von Hand geschrieben, Pflicht)
Deutsch: Einleitung + Hinweise aus docs/release-notes/<version>.de.md (Pflicht seit 3.4.1), darunter Abschnitt [<version>] aus Changelog.de.md
(Changelog.md ist der englische Changelog; der englische Release-Text bleibt der eigene, ausführlichere Text oben.)
Titel: tools/titles.txt (englisch).   Ausgabe: dist/gh-title-<v>.txt, dist/gh-notes-<v>.md, dist/release-notes-<v>.md
Aufruf: python tools/release_notes.py <version> [--check]   (--check: nur prüfen, nichts schreiben; release.sh ruft es in den Vorprüfungen)
Geprüft wird alles, was der Release-Text braucht: beide Einleitungen vorhanden und nicht leer, Changelog-Abschnitt, und beide Einleitungen
enthalten den Hinweis „Which Windows download?“ / „Welcher Windows-Download?“ mit den vier Dateinamen genau dieser Version.
"""
import os, subprocess, sys

v = sys.argv[1]
CHECK = "--check" in sys.argv[2:]


def rd(p):
    return open(p, encoding="utf-8").read()


def wr(p, t):
    open(p, "w", encoding="utf-8", newline="\n").write(t)


titles = dict(l.strip().split("|", 1) for l in open("tools/titles.txt", encoding="utf-8") if "|" in l)
sys.path.insert(0, "tools")
import changelog  # Keep a Changelog: Abschnitt [<v>] lesen

de_path = changelog.FILES["de"]  # Changelog.de.md
sec = [x for x in changelog.sections(rd(de_path)) if x[0] == v]
if not sec:
    sys.exit(f"{de_path} hat keinen Abschnitt [{v}]")
de = sec[0][2].strip()
en_path = f"docs/release-notes/{v}.en.md"
if not os.path.exists(en_path):
    sys.exit(f"{en_path} fehlt (englischer Release-Text, Pflicht seit 1.0.0)")
en = rd(en_path).strip()
if not en:
    sys.exit(f"{en_path} ist leer")
# Deutsche Einleitung samt Hinweisen (Pflicht seit 3.4.1, Vorgabe des Nutzers: Release-Texte immer englisch UND deutsch);
# darunter folgt der deutsche Changelog-Abschnitt.
de_intro_path = f"docs/release-notes/{v}.de.md"
if not os.path.exists(de_intro_path):
    sys.exit(f"{de_intro_path} fehlt (deutsche Einleitung des Release-Texts, Pflicht seit 3.4.1)")
de_intro = rd(de_intro_path).strip()
if not de_intro:
    sys.exit(f"{de_intro_path} ist leer")
if "### " in de_intro:
    sys.exit(f"{de_intro_path}: nur Einleitung und Hinweise – der deutsche Changelog-Abschnitt wird aus Changelog.de.md angehängt")
# Windows-Download-Hinweis (Vorgabe des Nutzers, wie 3.5.x): in beiden Sprachen mit den vier Dateinamen dieser Version
for path, text, marker in ((en_path, en, "Which Windows download?"), (de_intro_path, de_intro, "Welcher Windows-Download?")):
    if marker not in text:
        sys.exit(f"{path}: Hinweis „{marker}“ fehlt (Beispiel: docs/release-notes/3.5.2.*.md)")
    for name in (f"Paneldeck-Setup-{v}.exe", f"Paneldeck-Setup-{v}-full.exe", f"paneldeck-{v}-windows-x64.zip", f"paneldeck-{v}-windows-x64-full.zip"):
        if name not in text:
            sys.exit(f"{path}: im Windows-Download-Hinweis fehlt der Dateiname {name}")
if CHECK:
    print(f"Release-Text {v}: OK (Einleitungen EN/DE, Changelog-Abschnitt, Windows-Download-Hinweis)")
    sys.exit(0)
title = titles.get(v, "Paneldeck " + v)
sha = subprocess.run(["git", "rev-list", "-n", "1", f"v{v}"], capture_output=True, text=True).stdout.strip()
body = f"**English** · [Deutsch](#deutsch)\n\n{en}\n\n---\n\n## Deutsch\n\n{de_intro}\n\n{de}\n"
wr(f"dist/gh-title-{v}.txt", title)
wr(f"dist/gh-notes-{v}.md", body)
wr(f"dist/release-notes-{v}.md", f"# Release v{v}\n\n**Tag:** `v{v}` (Commit `{sha}`)\n\n**Title:** {title}\n\n{body}")
