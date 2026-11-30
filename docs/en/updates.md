[← README](../../README.md) · **English** · [Deutsch](../de/updates.md)

# Updates

From 2.1.0 on, Paneldeck can update itself from [GitHub Releases](https://github.com/zibbozz/paneldeck/releases). Nothing is self-hosted: the check and the download both go to GitHub. Only regular releases are offered (no pre-releases), and Paneldeck never downgrades.

## Checking for updates
- *Settings → About → Updates* shows the installed version and whether this copy is *(installed)* or *(portable)*, the button **Check for updates**, the time of the last check and a skipped version (with *Reset*).
- **Check automatically (at start, at most once a day)** – **off by default**; there is no first-run question. After a failed automatic check (e.g. offline) Paneldeck tries again at the earliest an hour later.
- `--no-update-check` suppresses the automatic check for one start (see [Command line](command-line.md#--no-update-check)).
- Agents (MCP) cannot trigger an update.

## When an update is available
A button appears in the title bar, right-aligned directly left of the minimize button. It shows the new version (tooltip "Version X is available"), the progress in percent while downloading, and **Restart** once the update is ready. A click opens a dialog with:
- the new and the installed version,
- **What's new? (release page on GitHub)** – opens the release page in your browser,
- **Update now**, **Later** and **Skip this version** (the automatic check no longer offers it; a manual check still shows it, marked "(skipped)"; *Settings → About → Updates* shows the skipped version with *Reset*).

**Later** hides the dialog and the button; *Details …* in *Settings → About → Updates* reopens it. Clicking *Later* while the update is downloading lets the download finish in the background; afterwards only the **Restart** button stays in the title bar, without a question.

An automatic check (about 3 seconds after the start) only shows the button; a manual check also opens the dialog.

A jump to a **new major version** (e.g. 2.x → 3.0) shows a clear warning, and a database backup is made automatically before updating.

## Installing
1. **Download** in the background (*Cancel download* stops it) into a new folder under `%LOCALAPPDATA%\Paneldeck\updates`, then a check against `SHA256SUMS.txt` (see below). A ZIP is also unpacked on trial, so a broken archive shows up before the restart question. Download folders of instances that have ended are removed at the next start.
2. **Restart confirmation:** Paneldeck never restarts without asking. When the download is done, it asks *Restart now to update?* – also when no terminal runs (unsaved input in open dialogs would be lost). If terminals or Claude sessions are running, it says how many; their processes end, and the sessions are restored after the restart. **Restart and update** goes ahead; **Not now** leaves the *Restart* button in the title bar (clicking it asks again). Clicking *Restart and update* in the update dialog while no terminal runs counts as the confirmation itself.
3. **Install:**
   - **Installed copies** download `Paneldeck-Setup-<version>.exe` and run it silently into the same folder. Your choice of desktop shortcut and context menu is kept.
   - **Portable copies** download `paneldeck-<version>-windows-x64.zip`, replace `paneldeck.exe` (the old one is kept as `paneldeck.exe.old` and deleted as soon as the new version has drawn its first frame) and restart. If a new version does not start at all: quit Paneldeck, delete `paneldeck.exe` and rename `paneldeck.exe.old` back to `paneldeck.exe`.
   - **Portable copies up to 3.4.0 → 3.5.0: update once by hand.** From 3.5.0 on the portable ZIP contains llama.cpp and is larger than 64 MiB – the limit of the self-update up to 3.4.0. These copies therefore only announce 3.5.0 (with the release page) instead of installing it. Download `paneldeck-3.5.0-windows-x64.zip` (or the Full ZIP) yourself, quit Paneldeck and unpack the folder `paneldeck-3.5.0/` over your portable folder (see [Updating by hand](#updating-by-hand)); settings and data stay. From 3.5.0 on the self-update works again (limit 256 MiB). Installed copies are not affected: they load the installer, which stays below 64 MiB.
   - Since 2.3 an update replaces `paneldeck.exe` and the [bundled console host](terminals.md#shells-and-emulation) (`conpty.dll`, `OpenConsole.exe`) together, also while Paneldeck is running: the installer writes the console host first and puts the previous file back if writing fails; the portable update replaces all files or none. Leftover `.old` files are removed at the next start.
   - Since 3.5.0 Paneldeck's own language server **`paneldeck-ls.exe`** (Batch, INI, Makefile, Inno Setup, VB, AutoIt, Pascal) lies next to `paneldeck.exe` in every Windows download – it is part of the program, not of the language pack. The installer replaces it like the other program files; the portable update replaces it separately (only if the ZIP contains it).
   - **Language pack** *(since 3.5.0, Windows)*: if a language pack is installed next to `paneldeck.exe` (folder `langpack\`), both copies also fetch `paneldeck-<version>-windows-x64-full.zip` (the ZIP with everything; only its `langpack/` part is used) – but only when the pack itself changed: `SHA256SUMS.txt` has a comment line `# paneldeck-langpack-content-sha256 <hex>` with a checksum over the files of the pack alone (independent of ZIP timestamps and of the program file in the ZIP), and Paneldeck compares it with the one of the installed pack (`langpack\.content-sha256`; the Full installer and the Full ZIP bring this file along, so a pack installed from them is not downloaded again; a pack without it – extracted by hand without the file or from an earlier 3.5.0 test version – is replaced once by the first update, about 1 GB). The pack does not depend on the Paneldeck version: `pack.json` has its own pack ID, and a release that does not change any tool of the pack has the same content checksum – then nothing is downloaded. Older versions and `sha256sum -c` skip that comment line. Same checks as the program file (checksum file, exact file name, a separate size limit of 3 GB, SHA-256 of the ZIP); after unpacking, the content checksum is calculated again and the pack is rejected if it does not match; the update dialog shows the size and the progress. After the program has been installed, only `paneldeck-<version>/langpack/` is unpacked straight from the file (ZIP64, never the whole archive in memory) next to the old pack, which is then swapped; running language servers stop briefly for that. **A failing pack update never breaks the program update:** the old pack stays and a message says why (before the restart). The normal installer ("Lite", which the self-update runs) does not contain the pack and leaves an installed one alone.
4. The new version starts with the **same parameters** (data folder, profile) and restores your sessions.

A copy counts as *installed* when the installer's uninstall entry points to exactly its folder; every other copy (also a portable copy next to an installation) is *portable*.

## Integrity
- Every release from 2.1.0 on has an additional asset **`SHA256SUMS.txt`** with the SHA-256 checksums of the installer and the ZIP (format of `sha256sum`). The download is checked against it and **discarded on a mismatch** ("Checksum mismatch – the download was discarded."), and checked again right before installing.
- Releases **without** `SHA256SUMS.txt` (2.0.0 and older) are only announced, never installed automatically.
- Downloads only go over HTTPS to a fixed list of GitHub hosts (`api.github.com`, `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`; redirects only between them, at most 5) and only for this repository. The installer and the ZIP may be at most 256 MiB (up to 3.4.0: 64 MiB, see above), the Full ZIP for the language pack at most 3 GB.
- The revocation status of the server certificate is checked. If the certificate has been revoked, or the revocation check cannot be done (e.g. the revocation server is unreachable because of a firewall or proxy), nothing is downloaded.
- Without code signing (see the [note in the README](../../README.md#note-the-program-is-not-yet-code-signed)) this protects against corrupted or incomplete downloads, **not** against a compromised GitHub account.
- **Linux (from 2.5.0):** only the AppImage updates itself (same checks: `SHA256SUMS.txt`, GitHub hosts, size limit; certificates from the system trust store). `.deb`, `.rpm` and the tarball only announce a new version. See [Linux](linux.md#self-update-appimage).
- **macOS (from 2.5.0, experimental):** `Paneldeck.app` updates itself from the macOS ZIP (same checks), if its folder is writable (e.g. `/Applications`); started from the disk image it only announces a new version. See [macOS](macos.md#self-update).

You can check a manually downloaded file yourself, e.g. in PowerShell: `Get-FileHash .\Paneldeck-Setup-2.1.0.exe` and compare with the line in `SHA256SUMS.txt`; in Git Bash: `sha256sum -c SHA256SUMS.txt`.

## Privacy
The check asks the public GitHub API (`api.github.com`) for the latest release – without a login, and only when you click *Check for updates* or have switched on the automatic check; a download also uses GitHub's download servers. GitHub sees your IP address and the Paneldeck version (`User-Agent: Paneldeck/<version>`); no other data is sent. See [Privacy](../../README.md#privacy).

## Updating by hand
You can always update without the built-in update: run the new installer over the old version (also while Paneldeck runs), or replace `paneldeck.exe` of a portable copy – from 2.3 on together with `conpty.dll` and `OpenConsole.exe` from the ZIP, from 3.5.0 on also `paneldeck-ls.exe` and the folder `llamacpp\` (simplest: quit Paneldeck and unpack the folder `paneldeck-<version>/` of the ZIP over the portable folder; `paneldeck-data` stays). This is needed once for portable copies up to 3.4.0 when updating to 3.5.0 (see above). Settings, sessions and data stay. The self-update is first usable when updating **from** 2.1.0 to a later version.

## Testing the self-update (developers)
Release builds only talk to GitHub. For local tests there is a test feed: build with the Cargo feature `update-test-feed` (`cargo build --release --features update-test-feed`), create a fake release with `tools/update-feed.sh <version> <feed folder> [<paneldeck.exe>]` and start the test copy with the environment variable `PANELDECK_UPDATE_TEST_FEED=<feed folder>`. Nothing is published; `tools/release.sh` checks that release builds don't contain this path. Details: `TESTPLAN.md`, section 52.
