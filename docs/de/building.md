[← README](../../README.de.md) · [English](../en/building.md) · **Deutsch**

# Bauen

Paneldeck ist in Rust geschrieben (egui/eframe, ConPTY via `portable-pty`, Terminal-Emulation via `alacritty_terminal`).

## Unter Windows (nativ, MSVC)
Rust (rustup, Toolchain `stable-x86_64-pc-windows-msvc`) und die Visual-Studio-Build-Tools genügen:

    cargo build --release        # -> target\release\paneldeck.exe
    cargo test --release

Eine selbst gebaute `paneldeck.exe` ist portabel: Sie legt `paneldeck-data` neben sich an (hier unter `target\release\`). Mit `--data-dir` oder `--profile` hältst du Testdaten von deinen echten Daten getrennt (siehe [Kommandozeile](command-line.md)).

Der [mitgelieferte Konsolen-Host](terminals.md#shells-und-emulation) (`conpty.dll`, `OpenConsole.exe` aus Microsofts NuGet-Paket `Microsoft.Windows.Console.ConPTY`, MIT) liegt nicht im Git. Ohne ihn nutzt eine selbst gebaute `paneldeck.exe` den Konsolen-Host von Windows. `tools/fetch-conpty.ps1` lädt die festgelegte Version, prüft sie gegen fest eingetragene SHA-256-Werte und kopiert beide Dateien, z. B. `powershell -ExecutionPolicy Bypass -File tools\fetch-conpty.ps1 -Dest target\release`.

## Cross-Build unter Linux
Möglich, wird aber nicht regelmäßig getestet:

    rustup target add x86_64-pc-windows-gnu && apt install gcc-mingw-w64-x86-64
    cargo build --release --target x86_64-pc-windows-gnu

## Release-Dateien
Releases entstehen auf einem Branch `release/x.y` mit `tools/release.sh <version>` (Ablauf siehe `CLAUDE.md`, Branching- und Release-Strategie) – unter Windows aus Git Bash; braucht Python 3 und für die Installer NSIS (`makensis`). Es führt die Tests aus, baut `paneldeck.exe` und `paneldeck-ls.exe`, llama.cpp (`tools/llamacpp.py`), ab 3.10.0 stable-diffusion.cpp (`tools/sdcpp.py`), das Sprachpaket (`tools/langpack.py`), die Installer und ZIPs, prüft alles mit Microsoft Defender (`tools/defender-scan.ps1`, Kopien außerhalb der Defender-Ausnahme), prüft die Größen, führt die Ende-zu-Ende-Tests aus und setzt erst dann das Tag. Ab 3.5.0 gibt es vier Windows-Release-Dateien und die Prüfsummen:

| Datei | Inhalt |
|---|---|
| `Paneldeck-Setup-<Version>.exe` | Installer „Lite“ (pro Benutzer, ohne Administratorrechte; das Selbst-Update startet ihn): Paneldeck mit `paneldeck-ls.exe`, Komponente llama.cpp (standardmäßig nicht angehakt) |
| `Paneldeck-Setup-<Version>-full.exe` | Full-Installer: zusätzlich das Sprachpaket und ab 3.10.0 stable-diffusion.cpp (Bilderzeugung, CPU- und Vulkan-Build, Ordner `sdcpp`); llama.cpp, Sprachpaket und stable-diffusion.cpp standardmäßig angehakt |
| `paneldeck-<Version>-windows-x64.zip` | portables ZIP: Ordner `paneldeck-<Version>/` mit `paneldeck.exe`, `paneldeck-ls.exe`, `conpty.dll`, `OpenConsole.exe`, `llamacpp/`, Lizenzen, README und Changelog |
| `paneldeck-<Version>-windows-x64-full.zip` | dasselbe plus `paneldeck-<Version>/langpack/` (auch die Quelle des Selbst-Updates des Sprachpakets) und ab 3.10.0 `paneldeck-<Version>/sdcpp/` |
| `paneldeck-<Version>-cuda-pack.zip` | ab 3.9.0: das CUDA-Paket für NVIDIA-Grafikkarten (CUDA-Build von llama-server und die CUDA-Laufzeit-DLLs cudart, cublas, cublasLt), gebaut von `tools/cudapack.py`; Paneldeck lädt es nur auf Klick „CUDA-Paket installieren“. stable-diffusion.cpp hat ein eigenes Paket (nächste Zeile) |
| `paneldeck-<Version>-cuda-pack-sd.zip` | ab 3.10.0: das CUDA-Paket für Bilder (CUDA-Build von stable-diffusion.cpp und nur seine CUDA-12.8-Laufzeit-DLLs cudart, cublas, cublasLt, Ordner `sdcpp/cuda/`), gebaut von `tools/sdcpp.py cuda-*` aus den gepinnten Archiven `win-cuda12-x64` und `cudart-sd-bin-win-cu12-x64` (mit Defender geprüft wie das CUDA-Paket); eigene Datei, damit jede unter 2 GiB bleibt. Paneldeck lädt es nur auf Klick „CUDA für Bilder installieren“ |
| `SHA256SUMS.txt` | SHA-256-Prüfsummen der Windows-Dateien (Format von `sha256sum`) und die Kommentarzeilen `# paneldeck-langpack-content-sha256 <hex>`, `# paneldeck-llamacpp-content-sha256 <hex>` und (ab 3.10.0) `# paneldeck-sdcpp-content-sha256 <hex>` mit den Inhalts-Prüfsummen des Sprachpakets, von llama.cpp und von stable-diffusion.cpp (die ersten beiden nutzt das [Selbst-Update](updates.md); `sha256sum -c` überspringt sie) |

- **Sprachpaket:** Jedes Werkzeug ist in `tools/langpack.json` gepinnt (Version, URL, SHA-256, nur offizielle Upstream-Quellen); die npm-Werkzeuge haben dazu ein eingechecktes Lockfile `tools/langpack-locks/<werkzeug>/package-lock.json` (jede Abhängigkeit von `registry.npmjs.org` mit Integrity), installiert per `npm ci --ignore-scripts` ohne Benutzer-/globale `.npmrc`. Neue Versionen: `langpack.py pin`, `langpack.py lock <werkzeug>` (npm), `fetch`, von Hand prüfen. Das Paket hängt nicht von der Programmversion ab (eigene Paketkennung in `pack.json`): Ein unverändertes `langpack.json` ergibt dieselbe Inhalts-Prüfsumme, das Selbst-Update lädt es dann nicht erneut. `langpack.py selftest` prüft das ohne Netz.
- **stable-diffusion.cpp** (ab 3.10.0): die offiziellen Windows-Archive `win-cpu-x64` und `win-vulkan-x64` eines Builds, mit SHA-256 (= GitHub-Digest) gepinnt in `tools/sdcpp.json`; `tools/sdcpp.py fetch --locked` lädt sie nur auf dem Build-Rechner, Defender prüft sie, bevor `build` `sd-server --help` startet. Wie Sprachpaket und llama.cpp liegt es fertig gebaut und geprüft im Komponenten-Cache (`sd-<schlüssel>`) und wird nur bei geänderten Eingaben neu gebaut; `sdcpp.py selftest` prüft die Pins ohne Netz. Nicht im Lite-Installer, im kleinen ZIP und im CUDA-Paket; die Linux- und macOS-Pakete bringen es (wie llama.cpp) ebenfalls nicht mit.
- **Größen:** Installer und ZIP über 64 MiB ergeben eine deutliche Warnung (Paneldeck bis 3.4.0 kann sich dann nicht selbst auf diese Version aktualisieren; für 3.5.0 hingenommen), eine Datei über 2 GiB (Grenze von GitHub je Release-Datei) bricht den Lauf vor dem Tag ab.
- Mit `--publish` wird zusätzlich das Tag gepusht und das GitHub-Release angelegt (GitHub CLI `gh`, angemeldet); `--no-langpack`/`--no-llamacpp`/`--no-sdcpp`/`--no-cuda` lehnt es dann ab. Mit `--no-git` wird nur gebaut und gepackt.

## Tests
- `cargo test --release` – Unit-Tests und Oberflächen-Tests ohne Fenster.
- `tools/smoke-mcp.ps1` – Ende-zu-Ende-Test der Agenten-Schnittstelle gegen eine Kopie der gebauten `paneldeck.exe` mit eigenem temporärem Datenordner.
- `tools/update-test.ps1` – installiert eine ältere Version in einen Temp-Ordner mit Schein-Benutzerprofil und aktualisiert sie mit dem neuen Installer.
- `tools/update-feed.sh <version> <ordner>` – legt ein lokales Schein-Release an (mit `latest.json`, ZIP, Installer und `SHA256SUMS.txt`), um das Selbst-Update mit einem Build mit dem Cargo-Feature `update-test-feed` zu testen (gestartet mit `PANELDECK_UPDATE_TEST_FEED=<ordner>`; den Konsolen-Host bekommt der Installer aus `CONPTY_DIR` bzw. `dist/conpty`; siehe [Updates](updates.md#selbst-update-testen-entwicklung)); veröffentlicht wird nichts.

Der manuelle Testplan ist `TESTPLAN.md` (Deutsch).
