[← README](../../README.md) · **English** · [Deutsch](../de/building.md)

# Building

Paneldeck is written in Rust (egui/eframe, ConPTY via `portable-pty`, terminal emulation via `alacritty_terminal`).

## On Windows (native, MSVC)
Rust (rustup, toolchain `stable-x86_64-pc-windows-msvc`) and the Visual Studio Build Tools are enough:

    cargo build --release        # -> target\release\paneldeck.exe
    cargo test --release

A self-built `paneldeck.exe` is portable: it creates `paneldeck-data` next to itself (here under `target\release\`). Use `--data-dir` or `--profile` to keep test data apart from your real data (see [Command line](command-line.md)).

The [bundled console host](terminals.md#shells-and-emulation) (`conpty.dll`, `OpenConsole.exe` from Microsoft's NuGet package `Microsoft.Windows.Console.ConPTY`, MIT) is not in Git. Without it a self-built `paneldeck.exe` uses the console host of Windows. `tools/fetch-conpty.ps1` downloads the fixed version, checks it against built-in SHA-256 values and copies both files, e.g. `powershell -ExecutionPolicy Bypass -File tools\fetch-conpty.ps1 -Dest target\release`.

## Cross-build on Linux
Possible, but not tested regularly:

    rustup target add x86_64-pc-windows-gnu && apt install gcc-mingw-w64-x86-64
    cargo build --release --target x86_64-pc-windows-gnu

## Release files
Releases are built from a `release/x.y` branch with `tools/release.sh <version>` (see `CLAUDE.md` for the branching and release process) – on Windows from Git Bash; it needs Python 3 and, for the installers, NSIS (`makensis`). It runs the tests, builds `paneldeck.exe` and `paneldeck-ls.exe`, llama.cpp (`tools/llamacpp.py`), from 3.10.0 stable-diffusion.cpp (`tools/sdcpp.py`), the language pack (`tools/langpack.py`), the installers and ZIPs, checks all of them with Microsoft Defender (`tools/defender-scan.ps1`, copies outside the Defender exclusion), checks the sizes, runs the end-to-end tests and only then sets the tag. From 3.5.0 on there are four Windows release files plus the checksums:

| File | Contents |
|---|---|
| `Paneldeck-Setup-<version>.exe` | installer "Lite" (per user, no administrator rights; the self-update runs it): Paneldeck with `paneldeck-ls.exe`, component llama.cpp (unchecked by default) |
| `Paneldeck-Setup-<version>-full.exe` | Full installer: additionally the language pack and, from 3.10.0, stable-diffusion.cpp (image generation, CPU and Vulkan build, folder `sdcpp`); llama.cpp, language pack and stable-diffusion.cpp checked by default |
| `paneldeck-<version>-windows-x64.zip` | portable ZIP: folder `paneldeck-<version>/` with `paneldeck.exe`, `paneldeck-ls.exe`, `conpty.dll`, `OpenConsole.exe`, `llamacpp/`, licenses, README and changelog |
| `paneldeck-<version>-windows-x64-full.zip` | the same plus `paneldeck-<version>/langpack/` (also the source of the language pack's self-update) and, from 3.10.0, `paneldeck-<version>/sdcpp/` |
| `paneldeck-<version>-cuda-pack.zip` | from 3.9.0: the CUDA pack for NVIDIA graphics cards (CUDA build of llama-server and the CUDA runtime DLLs cudart, cublas, cublasLt), built by `tools/cudapack.py`; Paneldeck downloads it only when you click “Install CUDA pack”. stable-diffusion.cpp has its own pack (next row) |
| `paneldeck-<version>-cuda-pack-sd.zip` | from 3.10.0: the CUDA pack for images (CUDA build of stable-diffusion.cpp and only its CUDA 12.8 runtime DLLs cudart, cublas, cublasLt, folder `sdcpp/cuda/`), built by `tools/sdcpp.py cuda-*` from the pinned archives `win-cuda12-x64` and `cudart-sd-bin-win-cu12-x64` (Defender-checked like the CUDA pack); a file of its own so that each stays below 2 GiB. Paneldeck downloads it only when you click “Install CUDA for images” |
| `SHA256SUMS.txt` | SHA-256 checksums of the Windows files (format of `sha256sum`) and the comment lines `# paneldeck-langpack-content-sha256 <hex>`, `# paneldeck-llamacpp-content-sha256 <hex>` and (from 3.10.0) `# paneldeck-sdcpp-content-sha256 <hex>` with the content checksums of the language pack, of llama.cpp and of stable-diffusion.cpp (the first two are used by the [self-update](updates.md); `sha256sum -c` skips them) |

- **Language pack:** every tool is pinned in `tools/langpack.json` (version, URL, SHA-256, official upstream sources only); the npm tools additionally have a checked-in lockfile `tools/langpack-locks/<tool>/package-lock.json` (every dependency from `registry.npmjs.org` with integrity), installed with `npm ci --ignore-scripts` without user/global `.npmrc`. New versions: `langpack.py pin`, `langpack.py lock <tool>` (npm), `fetch`, review by hand. The pack does not depend on the program version (own pack ID in `pack.json`), so an unchanged `langpack.json` gives the same content checksum and the self-update does not download it again. `langpack.py selftest` checks this without network.
- **stable-diffusion.cpp** (from 3.10.0): the official Windows archives `win-cpu-x64` and `win-vulkan-x64` of one build, pinned with SHA-256 (= GitHub digest) in `tools/sdcpp.json`; `tools/sdcpp.py fetch --locked` loads them only on the build machine, Defender checks them before `build` runs `sd-server --help`. Like the language pack and llama.cpp it is kept built and checked in the component cache (`sd-<key>`) and only rebuilt when its inputs change; `sdcpp.py selftest` checks the pins without network. Not in the Lite installer, the small ZIP or the CUDA pack; Linux and macOS packages do not bundle it either (as with llama.cpp).
- **Sizes:** the installer and the ZIP above 64 MiB give a clear warning (Paneldeck up to 3.4.0 then cannot update itself to this version; accepted for 3.5.0), a file above 2 GiB (GitHub's limit per release file) stops the run before the tag.
- `--publish` also pushes the tag and creates the GitHub release (GitHub CLI `gh`, logged in) and refuses `--no-langpack`/`--no-llamacpp`/`--no-sdcpp`/`--no-cuda`; `--no-git` only builds and packages.

## Tests
- `cargo test --release` – unit tests and headless UI tests.
- `tools/smoke-mcp.ps1` – end-to-end test of the agent interface against a copy of the built `paneldeck.exe` in its own temporary data folder.
- `tools/update-test.ps1` – installs an older version into a temporary folder with a fake user profile and updates it with the new installer.
- `tools/update-feed.sh <version> <folder>` – creates a local fake release (with `latest.json`, ZIP, installer and `SHA256SUMS.txt`) for testing the self-update with a build that has the Cargo feature `update-test-feed` (started with `PANELDECK_UPDATE_TEST_FEED=<folder>`; the installer gets the console host from `CONPTY_DIR` or `dist/conpty`; see [Updates](updates.md#testing-the-self-update-developers)); nothing is published.

The manual test plan is `TESTPLAN.md` (German).
