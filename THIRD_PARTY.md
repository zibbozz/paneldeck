# Drittanbieter-Software und Lizenzen

Paneldeck ist aus freier Software aufgebaut. Die wichtigsten Bestandteile und ihre Lizenzen:

## Bibliotheken (Rust)
| Bestandteil | Verwendung | Lizenz |
|---|---|---|
| egui / eframe | Oberfläche, Fenster, OpenGL-Darstellung | MIT oder Apache-2.0 |
| alacritty_terminal, vte | Terminal-Emulation | Apache-2.0 (vte: Apache-2.0 oder MIT) |
| portable-pty | Pseudo-Konsole (ConPTY unter Windows); als Kopie mit kleinem Patch in `vendor/portable-pty` (Laden der mitgelieferten ConPTY) | MIT |
| ttf-parser | Auslesen der Emoji-Bitmaps und Ligaturen | MIT oder Apache-2.0 |
| image | PNG-Dekodierung, Skalierung | MIT oder Apache-2.0 |
| serde, serde_json | Einstellungen und Zustand | MIT oder Apache-2.0 |
| tauri-winrt-notification | Windows-Benachrichtigungen | MIT oder Apache-2.0 |
| tray-icon | Tray-Symbol | MIT oder Apache-2.0 |
| rfd | Datei-/Ordnerdialoge | MIT |
| arboard | Zwischenablage (Bilder) | MIT oder Apache-2.0 |
| windows-sys, raw-window-handle | Windows-Fensterfunktionen, WinHTTP (Update-Prüfung) | MIT oder Apache-2.0 |
| miniz_oxide | Entpacken des portablen ZIPs beim Selbst-Update | MIT, Zlib oder Apache-2.0 |
| embed-resource | Icon/Versionsinfo in der .exe | MIT |
| rusqlite (mit eingebautem SQLite) | lokale Datenbank und Sicherungen | MIT (SQLite selbst: gemeinfrei/Public Domain) |
| chrono | Datum und Uhrzeit | MIT oder Apache-2.0 |
| iana-time-zone | Name der Zeitzone für den iCal-Export des Kalenders (kam schon über chrono mit) | MIT oder Apache-2.0 |
| regex-automata | Regex-Suche des Chat-Werkzeugs `grep` (kam schon über alacritty_terminal mit) | MIT oder Apache-2.0 |
| ropey (mit str_indices) | Text des Editors (Rope, auch für sehr große Dateien) | MIT (str_indices: MIT oder Apache-2.0) |
| regex | Suchen/Ersetzen im Editor (reguläre Ausdrücke), `.editorconfig`-Muster | MIT oder Apache-2.0 |
| encoding_rs | Kodierungen im Editor (Windows-1252) | (Apache-2.0 oder MIT) und BSD-3-Clause (WHATWG-Daten) |
| similar | Unterschied Datei/Puffer im Editor | Apache-2.0 |
| unicode-segmentation, unicode-width | Graphem-Grenzen und Spaltenbreiten im Editor | MIT oder Apache-2.0 |
| ignore (mit globset, walkdir, same-file) | Suche in Dateien im Editor: Ordner durchlaufen mit `.gitignore`-Regeln | Unlicense oder MIT |
| pdf-extract, lopdf (mit adobe-cmap-parser, cff-parser, type1-encoding-parser, postscript, euclid, nom, pom, rangemap, unicode-normalization und den RustCrypto-Crates aes, cbc, ecb, md-5, sha2 für verschlüsselte PDFs) | Text und Bilder aus PDFs für die Wissensdatenbank (#458) | MIT (die Hilfs-Crates: MIT oder Apache-2.0; tinyvec auch Zlib) |
| pdfium-render (mit byteorder, console_error_panic_hook, console_log, either, itertools, maybe-owned, piston-float, utf16string, vecmath) | Anbindung der PDF-Engine PDFium für die PDF-Ansicht im Editor (#523; lopdf bearbeitet dort die Struktur: Formulare, Anmerkungen, Seiten) und die PDF-Werkzeuge (#524: PDF → Bilder, optischer Vergleich, OCR, Rastern beim Schwärzen) | MIT oder Apache-2.0 (piston-float, vecmath: MIT; byteorder: MIT oder Unlicense) |
| subsetter (mit rustc-hash) | PDF-Werkzeuge (#524): nur die benutzten Glyphen der eingebetteten Schriften in erzeugte PDFs schreiben | MIT oder Apache-2.0 |
| ocrs, rten (mit rten-base, rten-gemm, rten-imageproc, rten-model-file, rten-onnx, rten-parallel, rten-sequence, rten-shape-inference, rten-simd, rten-tensor, rten-vecmath, flatbuffers, rayon, typeid) | Eingebaute Texterkennung (OCR) der PDF-Werkzeuge (#524) | MIT oder Apache-2.0 |
| epaint_default_fonts | Schriften Ubuntu-Light und Hack für Text/Markdown → PDF und die OCR-Textebene (#524, dieselben Dateien wie die Standardschriften von egui) | MIT oder Apache-2.0 (die Schriften: siehe unten) |
| chrono-tz (mit phf) | Weltuhren im Reiter „Zeit“: Zeitzonen aus der IANA-Datenbank | MIT oder Apache-2.0 |
| rodio, cpal, hound | Klänge im Reiter „Zeit“ (nur Windows): Wiedergabe über WASAPI, WAV lesen | MIT oder Apache-2.0 (hound, cpal: Apache-2.0) |
| symphonia (symphonia-core, -metadata, -bundle-mp3) | MP3 lesen für eigene Klangdateien im Reiter „Zeit“ (nur Windows) | MPL-2.0 |
| syntect (mit fancy-regex, yaml-rust, bincode, flate2) | Syntaxfarben im Editor (Sublime-Grammatiken, reines Rust ohne Oniguruma) | MIT (Abhängigkeiten: MIT oder Apache-2.0) |
| two-face | Grammatiken des Projekts bat für syntect (eingebettet) | MIT oder Apache-2.0; die einzelnen Grammatiken: siehe unten |
| underskrift 0.1.4 (**geänderte Fassung** in `vendor/underskrift`: `Cargo.toml`, `src/verify/cms_verify.rs` und das Abschneiden der Null-Auffüllung von `/Contents` angepasst, ohne Netzcode; Änderungen in `vendor/underskrift/PANELDECK-PATCH.md`. Upstream github.com/kushaldas/underskrift ohne Lizenzdatei – Text mit Inhaber in `tools/license-extra/underskrift-BSD-2-Clause.txt`), tsp-ltv 0.2.0 (ohne Standard-Features; Lizenztext aus dem Upstream-Repo in `tools/license-extra/tsp-ltv-BSD-2-Clause.txt`) | Digitale Signatur von PDFs (PAdES B-B) und Prüfen von Signaturen (#524) | BSD-2-Clause |
| p12, rsa, p256, p384, p521, ecdsa, ed25519-dalek, curve25519-dalek, x509-cert, cms, der, spki, pkcs1, pkcs8, sha1, sha3, const-oid, subsetter (mit skrifa, read-fonts, write-fonts) | Schlüssel aus .pfx/.p12, Zertifikate, Signaturalgorithmen, Schrift-Teilmenge im Signaturkasten (#524) | MIT oder Apache-2.0 (curve25519-dalek, ed25519-dalek: BSD-3-Clause) |
| image (weitere Formate: GIF, ICO, TIFF, TGA, QOI, PNM, DDS, HDR, OpenEXR), tiff | Bildansicht im Editor (#522) | MIT oder Apache-2.0 (tiff: MIT) |
| resvg, usvg (mit tiny-skia, fontdb, rustybuzz) | SVG in der Bildansicht des Editors (#522) | Apache-2.0 oder MIT |
| kamadak-exif | Ausrichtung und Aufnahmedaten von Fotos in der Bildansicht (#522) | BSD-2-Clause |
| comrak (mit caseless, entities, typed-arena) | Markdown-Parser (GitHub Markdown) für die Markdown-Ansicht, Chats und Tickets (#526) | BSD-2-Clause (Abhängigkeiten: MIT oder Apache-2.0) |
| ammonia (mit html5ever, maplit) | Bereinigt Roh-HTML im HTML-Export der Markdown-Ansicht nach einer Whitelist wie GitHub (#526) | MIT oder Apache-2.0 |
| RaTeX (ratex-parser, -lexer, -layout, -types, -svg, -font, -font-loader, -unicode-font, -katex-fonts) | Formeln in der Markdown-Ansicht (#526), KaTeX-kompatibel | MIT (die Crates liefern keinen Lizenztext mit; Text aus dem Upstream-Repository github.com/erweixin/RaTeX in `tools/license-extra/ratex-MIT.txt`); die eingebetteten KaTeX-Schriften: siehe unten |
| merman (mit dugong, manatee, roughr-merman, html5ever, cssparser, palette u. a.) | Mermaid-Diagramme in der Markdown-Ansicht (#526), ohne Browser | MIT oder Apache-2.0 (cssparser, cssparser-macros, dtoa-short: MPL-2.0; approx, unicode-general-category, merman-unicode-linebreak: Apache-2.0) |

**Grammatiken der Syntaxfarben:** Die Grammatiken aus bat (über two-face) stehen unter ihren eigenen Lizenzen (überwiegend MIT, dazu die freie Lizenz von Sublime HQ, BSD, Apache-2.0, Unlicense); die Texte der Lizenzen, die eine Nennung verlangen, stehen in `THIRD_PARTY_LICENSES.txt` (Quelle: `tools/license-extra/two-face-syntaxes.md`, erzeugt aus den Angaben von two-face und per Test aktuell gehalten). Die Grammatiken für AutoIt, Inno Setup, Visual Basic und PowerShell (`src/editor/syntax/grammars/`) sind eigene Arbeit von Paneldeck (MIT).

Alle weiteren transitiven Abhängigkeiten stehen unter MIT, Apache-2.0, BSD, Zlib, ISC, BSL-1.0, Unicode, CC0 oder Unlicense (teils wahlweise); Ausnahmen sind `option-ext`, `symphonia` (mit seinen Teil-Crates) sowie `cssparser`, `cssparser-macros` und `dtoa-short` (über merman) unter der MPL-2.0 (Copyleft nur für die Dateien selbst; Paneldeck bindet sie unverändert ein, der Quelltext liegt bei crates.io). `r-efi` bietet LGPL-2.1 nur als Wahloption neben MIT/Apache an. Die **vollständigen Lizenztexte** aller Pakete stehen in `THIRD_PARTY_LICENSES.txt` (erzeugt mit `python tools/gen_licenses.py`), die genaue Liste ergibt sich aus `Cargo.lock`.

## Schriften (eingebettet)
| Schrift | Lizenz |
|---|---|
| Cascadia Mono (Microsoft) | SIL Open Font License 1.1 |
| Noto Color Emoji (Google) | SIL Open Font License 1.1 |
| Lucide-Icons (`lucide.ttf` aus dem npm-Paket `lucide-static` 1.66.0, https://lucide.dev; Icon-Explorer, Icons `lucide:<name>`) | ISC (aus Feather Icons abgeleitete Icons: MIT) |
| KaTeX-Schriften (`KaTeX_*.ttf`, über das Crate ratex-katex-fonts; Formeln der Markdown-Ansicht) | SIL Open Font License 1.1 (Text in `THIRD_PARTY_LICENSES.txt`) |
| Standardschriften von egui (Hack, Ubuntu-Light, Noto Emoji, emoji-icon-font) | siehe egui-Projekt: Hack (MIT/Bitstream Vera), Ubuntu Font Licence, SIL OFL |

Die PDF-Werkzeuge (#524) betten Ubuntu-Light und Hack als Teilmenge in PDFs ein, die sie erzeugen (Text/Markdown → PDF, OCR-Textebene); beide Lizenzen erlauben das Einbetten in Dokumente.

Die Lizenztexte der eingebetteten Schriften liegen unter `assets/fonts/`.

## Herunterladbare Modelle (nur nach Klick)
| Bestandteil | Verwendung | Lizenz |
|---|---|---|
| ocrs-Modelle `text-detection.rten` und `text-recognition.rten` (Robert Knight, huggingface.co/robertknight/ocrs, Stand `df0edd1`; trainiert auf HierText) | Texterkennung der PDF-Werkzeuge (#524), Ablage `<Modellordner>\ocr\` | CC-BY-SA 4.0 |

Paneldeck liefert die Modelle nicht mit; sie werden erst nach Klick in den PDF-Werkzeugen geladen und vor jeder Nutzung per SHA-256 geprüft (Adressen, Größen und Prüfsummen in `src/pdf_tools/ocr_models.rs`).

## Mitgelieferte Programmdateien
| Bestandteil | Verwendung | Lizenz |
|---|---|---|
| ConPTY von Microsoft (`conpty.dll`, `OpenConsole.exe`; NuGet-Paket Microsoft.Windows.Console.ConPTY, x64, unverändert und von Microsoft signiert) | neuere Pseudo-Konsole neben `paneldeck.exe` (Installer und portables ZIP) | MIT |

Version und SHA-256 stehen in `tools/fetch-conpty.ps1`; der Lizenztext liegt als `licenses/LICENSE-ConPTY.txt` bei, die Hinweise zu Fremdcode in OpenConsole (NOTICE.md von microsoft/terminal, Tag v1.25.3131.0: u. a. {fmt}, wil, chromium/base/numerics, jsoncpp) als `licenses/NOTICE-ConPTY.md` (Quellen: `tools/license-extra/conpty-MIT.txt`, `conpty-NOTICE.md`); beides steht auch in `THIRD_PARTY_LICENSES.txt`. Quelltext: https://github.com/microsoft/terminal

## Sprachpaket (optional, ab 3.5.0, #368)
Nur im Voll-Installer (Komponente „Sprachpaket“) und im ZIP mit Sprachpaket, im Ordner `langpack\` neben `paneldeck.exe`. Jedes Werkzeug ist ein eigenes, unverändertes Programm in `langpack\tools\<name>\` mit seiner LICENSE/NOTICE; GPL-Programme werden nur als getrennte Programme mitgeliefert (nie in `paneldeck.exe` gelinkt), mit Lizenztext und Link zum Quelltext (`SOURCE.txt`), EPL-2.0 ebenso mit Hinweis und Quelle. Alle Lizenztexte stehen gesammelt in `langpack\LICENSES.txt` (erzeugt von `tools/langpack.py licenses`, geprüft in `release.sh`). Versionen, Download-Adressen und SHA-256 stehen in `tools/langpack.json`. jdtls und kotlin-language-server brauchen ein installiertes JDK (nicht im Paket).

| Werkzeug | Art (Sprachen) | Lizenz | Quelle |
|---|---|---|---|
| paneldeck-ls | server (batch, ini, makefile, innosetup, vb, autoit, pascal) | MIT | https://github.com/zibbozz/paneldeck |
| node | runtime (—) | MIT AND others (Node.js license) | https://nodejs.org |
| php | runtime (—) | PHP-3.01 | https://windows.php.net |
| rust-analyzer | server (rust) | MIT OR Apache-2.0 | https://github.com/rust-lang/rust-analyzer |
| ruff | linter (python) | MIT | https://github.com/astral-sh/ruff |
| basedpyright | server (python) | MIT | https://github.com/DetachHead/basedpyright |
| tsgo | server (typescript, javascript, tsx) | Apache-2.0 | https://github.com/microsoft/typescript-go |
| vscode-html-language-server | server (html) | MIT | https://github.com/hrsh7th/vscode-langservers-extracted |
| vscode-css-language-server | server (css, scss, less) | MIT | https://github.com/hrsh7th/vscode-langservers-extracted |
| vscode-json-language-server | server (json) | MIT | https://github.com/hrsh7th/vscode-langservers-extracted |
| emmet-language-server | server (html, xml, vue, svelte, php, css, scss, less, sass; nur für Emmet) | MIT | https://github.com/olrtg/emmet-language-server |
| yaml-language-server | server (yaml) | MIT | https://github.com/redhat-developer/yaml-language-server |
| bash-language-server | server (shell) | MIT | https://github.com/bash-lsp/bash-language-server |
| shellcheck | linter (shell) | GPL-3.0-only | https://github.com/koalaman/shellcheck |
| shfmt | formatter (shell) | BSD-3-Clause | https://github.com/mvdan/sh |
| lua-language-server | server (lua) | MIT | https://github.com/LuaLS/lua-language-server |
| taplo | server (toml) | MIT | https://github.com/tamasfe/taplo |
| texlab | server (latex, bibtex, tex) | GPL-3.0-only | https://github.com/latex-lsp/texlab |
| neocmakelsp | server (cmake) | MIT | https://github.com/neocmakelsp/neocmakelsp |
| marksman | server (markdown) | MIT | https://github.com/artempyanykh/marksman |
| docker-langserver | server (dockerfile) | MIT | https://github.com/rcjsuen/dockerfile-language-server |
| clangd | server (c, cpp) | Apache-2.0 WITH LLVM-exception | https://github.com/clangd/clangd |
| lemminx | server (xml) | EPL-2.0 | https://github.com/eclipse/lemminx |
| phpactor | server (php) | MIT | https://github.com/phpactor/phpactor |
| jdtls | server (java) | EPL-2.0 | https://github.com/eclipse-jdtls/eclipse.jdt.ls |
| kotlin-language-server | server (kotlin) | MIT | https://github.com/fwcd/kotlin-language-server |
| prettier | formatter (javascript, typescript, tsx, json, css, scss, less, html, markdown, yaml) | MIT | https://github.com/prettier/prettier |
| biome | formatter (javascript, typescript, tsx, json, css) | MIT OR Apache-2.0 | https://github.com/biomejs/biome |
| phpstan | linter (php) | MIT | https://github.com/phpstan/phpstan |
| phpcs | linter (php) | BSD-3-Clause | https://github.com/PHPCSStandards/PHP_CodeSniffer |
| php-cs-fixer | formatter (php) | MIT | https://github.com/PHP-CS-Fixer/PHP-CS-Fixer |
| mago | linter (php) | MIT OR Apache-2.0 | https://github.com/carthage-software/mago |
| sqruff | linter (sql) | Apache-2.0 | https://github.com/quarylabs/sqruff |
| stylelint | linter (css, scss, less) | MIT | https://github.com/stylelint/stylelint |
| htmlhint | linter (html) | MIT | https://github.com/htmlhint/HTMLHint |
| checkmake | linter (makefile) | MIT | https://github.com/checkmake/checkmake |
| pasfmt | formatter (pascal) | LGPL-3.0-only | https://github.com/integrated-application-development/pasfmt |

## Optionale Komponente llama.cpp (ab 3.4.0, #404)
Nur im Voll-Installer (Komponente „llama.cpp“, standardmäßig nicht angehakt) und im ZIP mit llama.cpp: der Ordner `llamacpp\` mit `cpu\` und `vulkan\` – `llama-server.exe` und die Bibliotheken, die es lädt, unverändert aus den offiziellen Release-Archiven `win-cpu-x64` und `win-vulkan-x64` des gepinnten Builds (Build, Adressen und SHA-256 in `tools/llamacpp.json`, gebaut mit `tools/llamacpp.py`). llama.cpp ist ein eigenes Programm, das Paneldeck als Prozess startet; es ist nicht in Paneldeck eingebunden.

| Bestandteil | Lizenz |
|---|---|
| llama.cpp und ggml (https://github.com/ggml-org/llama.cpp) | MIT |
| LLVM-OpenMP-Laufzeit (`libomp.dll`) | Apache-2.0 WITH LLVM-exception |
| BoringSSL (statisch in llama.cpp) | Apache-2.0 (ältere Teile ISC/OpenSSL) |
| cpp-httplib, nlohmann/json, rotate-bits.h | MIT |
| stb_image | MIT oder Unlicense |
| miniaudio | Unlicense oder MIT-0 |
| subprocess.h | Unlicense |
| xxHash | BSD-2-Clause |
| sha1 (clibs), sha256.c | gemeinfrei |

Die Texte liegen in `tools/license-extra/llamacpp/`, in der Komponente als `llamacpp\LICENSES.txt` und stehen auch in `THIRD_PARTY_LICENSES.txt`. `release.sh` bricht ab, wenn ein Text fehlt oder ein Archiv eine Lizenzdatei enthält, die `tools/llamacpp.json` nicht nennt. Selbst ausgepackte CUDA-Builds in `llamacpp\cuda12`/`llamacpp\cuda13` bringt der Nutzer mit; für sie gilt, was dort liegt.

## CUDA-Paket (seit 3.9.0, #482, nur Windows)
Eigene Release-Datei `paneldeck-<version>-cuda-pack.zip`, die Paneldeck nur auf Klick („CUDA-Paket installieren“ bzw. Häkchen im Full-Installer) aus dem Release der installierten Version lädt. Inhalt, unverändert aus den offiziellen Release-Archiven von llama.cpp (gepinnt mit SHA-256 in `tools/cudapack.json`, derselbe Build wie die CPU-/Vulkan-Builds):

| Teil | Lizenz |
|---|---|
| CUDA-Build von llama.cpp/ggml (`llamacpp\cuda\`, u. a. `ggml-cuda.dll`) | MIT, dazu die Bestandteile wie bei llama.cpp oben (`llamacpp\cuda\LICENSES.txt`) |
| NVIDIA-CUDA-Laufzeit 12.4: nur `cudart64_12.dll`, `cublas64_12.dll`, `cublasLt64_12.dll` (`cuda\`) | NVIDIA CUDA Toolkit EULA (weitergebbare Dateien, Attachment A) – https://docs.nvidia.com/cuda/eula/index.html |

Kein weiterer Teil des CUDA-Toolkits und nicht der NVIDIA-Treiber. Der Hinweis zur Weitergabe liegt in `tools/license-extra/cuda/`, im Paket als `cuda\LICENSES.txt`; `tools/cudapack.py licenses --check` (in `release.sh`) bricht ab, wenn er fehlt.

## Optionale Komponente stable-diffusion.cpp (ab 3.10.0, #483)
Für die lokale Bildgenerierung, nur im Full-Installer (Komponente „stable-diffusion.cpp“, standardmäßig angehakt) und im Full-ZIP: der Ordner `sdcpp\` mit `cpu\` und `vulkan\` – `sd-server.exe`, `sd-cli.exe` und ihre Bibliotheken, unverändert aus den offiziellen Release-Archiven `win-cpu-x64` und `win-vulkan-x64` des gepinnten Builds `master-1203-da1c031` (Adressen und SHA-256 in `tools/sdcpp.json`, gebaut mit `tools/sdcpp.py`). Dieselben Archive lädt der Knopf „stable-diffusion.cpp installieren“ auf Klick direkt aus dem offiziellen Release (Windows `cpu`/`vulkan`, Linux `linux-cpu`/`linux-vulkan`, macOS `macos-metal`; gleiche Bestandteile und Lizenzen, die Lizenztexte liegen den Archiven bei). stable-diffusion.cpp ist ein eigenes Programm, das Paneldeck als Prozess startet; es ist nicht in Paneldeck eingebunden. Modelle liefert Paneldeck nie mit und lädt sie nie herunter.

| Bestandteil | Lizenz |
|---|---|
| stable-diffusion.cpp (https://github.com/leejet/stable-diffusion.cpp) | MIT |
| ggml (Fork https://github.com/leejet/ggml) | MIT |
| cpp-httplib, nlohmann/json, zip (kuba--) | MIT |
| miniz | MIT (ältere Teile Unlicense) |
| stb_image, stb_image_write, stb_image_resize | MIT oder Unlicense |
| darts-clone, Oniguruma | BSD-2-Clause |
| utf8proc | MIT und Unicode-Datenlizenz |
| libwebp, libwebm | BSD-3-Clause (mit Patentzusage) |
| CUTLASS (nur in CUDA-Builds) | BSD-3-Clause |
| BoringSSL (statisch in sd-server) | Apache-2.0 (ältere Teile ISC/OpenSSL) |

Die Texte liegen in `tools/license-extra/sdcpp/`, in der Komponente als `sdcpp\LICENSES.txt` und stehen auch in `THIRD_PARTY_LICENSES.txt`.

### CUDA-Paket für Bilder (ab 3.10.0, #483)
Eigene Release-Datei `paneldeck-<version>-cuda-pack-sd.zip`, nur auf Klick geladen („CUDA für Bilder installieren“, nur Windows), Ordner `sdcpp\cuda\`: der CUDA-Build desselben gepinnten stable-diffusion.cpp (Archiv `win-cuda12-x64`, Bestandteile und Lizenzen wie oben, dazu CUTLASS) und nur seine Laufzeit-DLLs aus `cudart-sd-bin-win-cu12-x64.zip`:

| Bestandteil | Lizenz |
|---|---|
| NVIDIA-CUDA-Laufzeit 12.8: nur `cudart64_12.dll`, `cublas64_12.dll`, `cublasLt64_12.dll` (`sdcpp\cuda\`) | NVIDIA CUDA Toolkit EULA (weitergebbare Dateien, Attachment A) – https://docs.nvidia.com/cuda/eula/index.html |

Kein weiterer Teil des CUDA-Toolkits und nicht der NVIDIA-Treiber. Die Texte stehen im Paket als `sdcpp\cuda\LICENSES.txt` (`tools/sdcpp.py cuda-licenses --check` in `release.sh`).

## PDF-Engine PDFium (ab 3.11.0, #523)
Für die PDF-Ansicht im Editor: `pdfium.dll` neben `paneldeck.exe` (Linux: `libpdfium.so` in `/usr/lib/paneldeck/` bzw. im Tarball neben dem Programm; macOS: `libpdfium-arm64.dylib` und `libpdfium-x86_64.dylib` in `Contents/Resources/pdfium/`), unverändert aus den Release-Archiven (V8-Variante) des gepinnten Builds `chromium/8193` von https://github.com/bblanchon/pdfium-binaries (Adressen, GitHub-Digests und der SHA-256 der Bibliothek in `tools/pdfium.json`, bereitgestellt mit `tools/pdfium.py`). Paneldeck lädt die Bibliothek nur per absolutem Pfad und nur, wenn ihr SHA-256 zum eingebauten Wert passt; PDF-JavaScript (V8) wird nie gestartet. `LICENSE-PDFium.txt` im Ordner `licenses/` (macOS `Contents/Resources/licenses/`, Linux-Pakete `/usr/share/doc/paneldeck/licenses/`) enthält die Lizenz von pdfium-binaries und alle Lizenztexte aus dem `licenses/`-Ordner des Archivs (PDFium und die eingebauten Bibliotheken).

| Bestandteil | Lizenz |
|---|---|
| PDFium (https://pdfium.googlesource.com/pdfium/) | BSD-3-Clause (Teile Apache-2.0) |
| pdfium-binaries (Build-Skripte) | MIT |
| Eingebaute Drittbibliotheken (FreeType, HarfBuzz, libjpeg-turbo, OpenJPEG, libtiff, Little CMS, zlib, libpng, ICU, V8, Abseil, Highway, simdutf, fast_float, fp16, AGG 2.3, BigInt, fdlibm, dragonbox, LLVM libc, Strongtalk, inspector_protocol) | FreeType License (Wahl FTL statt GPL-2.0), MIT, IJG/BSD-3-Clause, BSD-2-Clause, libtiff, Zlib, libpng, Unicode/ICU, BSD-3-Clause, Apache-2.0 (mit LLVM-Ausnahme), Boost, Public Domain – alle Texte in `LICENSE-PDFium.txt` |

## Installer
Das Setup wird mit NSIS erstellt (zlib/libpng-Lizenz).
