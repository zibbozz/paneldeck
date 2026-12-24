[← README](../../README.md) · **English** · [Deutsch](../de/windows-integration.md)

# Windows integration

Everything Paneldeck sets up in Windows is per user (`HKCU`, no administrator rights) and can be switched off again. The settings are under *Settings → General → Windows integration* (current user only, no admin rights).

## Tray
- **Close → tray:** the window goes to the tray instead of quitting (quit via the tray menu).
- **Minimize → tray:** no taskbar button while minimized; clicking the tray icon brings the window back.
- `--no-tray` starts without a tray icon; both options then behave like a normal window for that start (see [Command line](command-line.md#--no-tray)).
- Further windows (Ctrl+click on a tab) stay open and keep updating while the main window is in the tray.

## Start with Windows (autostart)
Starts Paneldeck minimized in the tray after login (`"<exe>" --tray`, Run value `Paneldeck` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

**Per instance:** an instance started with `--profile` or `--data-dir` gets its own Run value with its own parameters, so every instance can start with Windows independently:

| Instance | Run value | Command |
|---|---|---|
| default | `Paneldeck` | `"<exe>" --tray` |
| `--profile work` | `Paneldeck (work)` | `"<exe>" --profile work --tray` |
| `--data-dir D:\pd` | `Paneldeck (<hash>)` | `"<exe>" --data-dir "D:\pd" --tray` |
| both | `Paneldeck (work-<hash>)` | `"<exe>" --data-dir "D:\pd" --profile work --tray` |

`<hash>` is a short, stable 8-character hash of the data folder. Switching autostart off in an instance removes only its own value.

## Explorer context menu
*(Reworked in 3.11.0.)* Right-click a folder, the empty background of a folder window (also of a drive root such as `C:\`) or one or more files: one group **Paneldeck ▸** with the entries switched on in *Settings → General → Context menu*. Every entry has its own switch; an entry only appears when it fits the selection, and a group without a fitting entry is hidden.

| Entry | For | Call |
|---|---|---|
| Open terminal here | one folder | `--open "%1"` (optionally a submenu: default profile + every terminal profile, `--ctx terminal:<id>`) |
| Start Claude here | one folder | `--claude --open "%1"` |
| Local chat in this folder | one folder | `--ctx chat` – dialog *New chat* with this folder as home folder |
| Open folder in the editor | one folder | `--ctx editor_folder` – folder tree of the [Editor tab](editor.md) |
| Add as project | one folder | `--ctx project` – dialog *New project* with this folder as default folder |
| Open in Paneldeck | files | `--edit "%1"` – editor tab (one call per file) |
| Compare two files | exactly two files | `--ctx compare` – diff in the editor |
| Use as input image (img2img) | one image | `--ctx img2img` – *Local AI → Images* |
| Hand to a chat | files | `--ctx to_chat` – dialog *New chat*, the paths are in the input field |
| PDF ▸ Compress PDF | PDFs | `--ctx pdf_compress` – window [PDF tools](pdf-tools.md) with *Compress* and the files filled in |
| PDF ▸ Images → PDF | JPG, JPEG, PNG, BMP, WebP | `--ctx images_to_pdf` – window *PDF tools* with *Images → PDF* |
| PDF ▸ PDF → images | PDFs | `--ctx pdf_to_images` – window *PDF tools* with *PDF → images* |
| PDF ▸ More PDF tools … | PDFs/images | `--ctx pdf_tools` – window *PDF tools* with the files (only JPG/PNG/BMP/WebP images: *Images → PDF*) |
| PDF ▸ Merge PDFs | at least two PDFs | `--ctx pdf_merge` – window *PDF tools* with *Merge PDFs* and the files in the order Explorer passes them (usually the order of the selection; reorder in the window by dragging or ↑/↓) |

All entries are **off by default** except the ones you had before 3.11.0 (see below). The commands are `"<exe>" [instance options] <call> "<path>"`. Explorer starts one process per selected file; Paneldeck collects the calls of the same entry within 300 ms (2.5 s right after its own start) and runs them once with all paths. Only Paneldeck checks the type and count again – a wrong call shows a notice. Calls of different origin are never combined. Paneldeck refuses a call whose sender it cannot identify, and a call from an agent session (or a detached process) – also `paneldeck --open` – never opens a profile that starts as administrator or has its own program, arguments or startup command – the same rules as for agents over MCP (`create_session`).

The keys are `HKCU\Software\Classes\Directory\shell\Paneldeck`, `…\Directory\Background\shell\Paneldeck` and `…\*\shell\Paneldeck` (cascade with `MUIVerb`, `SubCommands`, `AppliesTo` for the file types, `MultiSelectModel`; the value `PaneldeckCommand` names the instance that wrote it). On Windows 11 the group is under *Show more options* (Shift+F10).

### Windows 11: in the first menu (experimental)
**Experimental:** not yet tested on real systems – try it in a virtual machine or a test account first.

The switch *In the first Windows 11 menu (experimental)* (off by default, Windows 11 only) puts the same group **directly into the first right-click menu**. Windows only allows that for an `IExplorerCommand` from a package with a trusted signature. Paneldeck does it without paid certificates:

- Installer and portable ZIP contain `paneldeck_shell.dll` (a small library without egui, it only reads the entries and starts `paneldeck.exe`) and the **unsigned** sparse package `paneldeck-shell.msix` (manifest and logo only; the program folder is its external location). Without these two files (own build) the switch is greyed out.
- Switching on: Paneldeck copies the package into the data folder (`shell\`), creates an RSA key **on this computer**, makes a certificate `CN=Paneldeck Local Shell` (code signing only), signs the package and **deletes the private key right away** (also on errors). Only the public certificate goes to *Trusted People* of your user (`shell\paneldeck-shell.cer` stays as a copy). Then `Add-AppxPackage -Path … -ExternalLocation <program folder>` registers the package for your user only.
- If Windows rejects a certificate that only your user trusts (`0x800B01…`), Windows asks once for administrator rights (UAC) and `certutil -addstore TrustedPeople` trusts it on the computer; *No* switches the option off again. `certutil` (like PowerShell) is started by absolute path from the Windows system folder; Paneldeck writes `paneldeck-shell.cer` again right before the question, checks and locks it until `certutil` is done, and afterwards checks that exactly this certificate was added.
- The DLL reads the entries from `HKCU\Software\Paneldeck\ShellMenu` every time the menu opens (written by Paneldeck from the same switches as the classic menu) and starts Paneldeck with **all** selected paths in one call. It runs in a COM surrogate process (`dllhost.exe`), not in Explorer.
- Switching off, *Reset* and uninstalling remove the package and the certificate of your user. A certificate on the computer (after the UAC question) stays – without its private key nothing can be signed with it; remove it with `certlm.msc` if you like.
- The classic group under *Show more options* stays in any case.

*Open terminal here* on a WSL folder (`\\wsl.localhost\<distro>\…`) opens a WSL session of that distribution in the matching Linux path (see [WSL start folders](terminals.md#wsl-start-folders)).

There is **only one context menu**: the instance that last switches an entry on is the one it starts. Another instance then shows a hint with that command on the settings page; switching an entry on there takes the menu over. When starting, Paneldeck only rewrites a menu that belongs to it (e.g. after a change of the language or the profiles).

**Update from 3.10 or older:** on the first start Paneldeck takes over the entries that point to it – *Open in Paneldeck* (folders) becomes *Open terminal here*, *Start with Claude in Paneldeck* becomes *Start Claude here*, *Open in Paneldeck editor* becomes *Open in Paneldeck* – and removes the old keys (`PaneldeckClaude`, `PaneldeckEdit`). Entries of another Paneldeck stay untouched. Agents (MCP) can never change the context menu.

<!-- screenshot-manual: Explorer context menu of a folder with the group "Paneldeck ▸" -->

## As default program
*(Since 3.15.0, off by default.)* Paneldeck can register for text and code files under *Open with* and in the default apps: see [Editor → As default program](editor.md#as-default-program). This is independent of the context menu above.

## Status in the settings
For autostart, *Settings → General → Windows integration* shows whether the entry is **off**, **on** (exactly this instance's command) or points to **another Paneldeck** (another `.exe` or another instance).

If the path of `paneldeck.exe` contains a `%` character, Paneldeck cannot write these commands safely and refuses them with a message.

## Installer and uninstaller
- The installer offers a desktop shortcut, autostart and the context menu (group *Paneldeck ▸* with *Open terminal here* and *Start Claude here*) for the **default instance** only. A silent update (also the [self-update](updates.md)) keeps your choice: a deleted desktop shortcut or a switched-off context menu does not come back. Once Paneldeck manages the menu (3.11.0 or newer), the installer leaves it as set in Paneldeck.
- The uninstaller removes the default entries, the whole context menu group (also the entries up to 3.10), the autostart values `Paneldeck (…)` of profile instances that point to the installed program, the Claude Code hooks and the MCP registrations of this Paneldeck (see [Agent interface](agent-interface.md#uninstalling)). Foreign entries stay untouched. It also removes the bundled console host (`conpty.dll`, `OpenConsole.exe`) and asks whether the data folder should be deleted.

## Language
The labels of the context menu are written in the saved language of the instance that wrote it (English or German; `--lang` does not change them).
