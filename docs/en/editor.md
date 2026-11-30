[← README](../../README.md) · **English** · [Deutsch](../de/editor.md)

# Editor

The **Editor** tab is a plain text editor inside Paneldeck, independent of the terminals: its own folder tree, its own tabs and splits. Open it with the **Editor** tab in the title bar or **Alt+Shift+3** (configurable in *Settings → Shortcuts*). *(Since 3.0.0.)*

![Editor tab with folder tree, two splits with tabs and the status bar](../images/editor.png)

## Files and folders
- **Open folder …** (**Ctrl+Shift+O**) shows a folder as a tree on the left (**Toggle folder tree** hides it); **Close folder** closes it again. In the tree, a click opens a file in the focused split; the context menu has *Open to the side*, *Copy path*, *Show in Explorer* and *Open as root folder*.
- **Open file …**, **New file** and **Recent** (*Recent files* / *Recent folders*, *Clear list*).
- **Explorer:** with the switch *Open in Paneldeck editor* in *Settings → General → Windows integration* a right-click on any file opens it here ([Windows integration](windows-integration.md#open-in-paneldeck-editor)); from the command line: [`paneldeck.exe --edit <file>`](command-line.md#--edit-file).
- Paneldeck remembers the open folder, the tabs (with cursor and scroll position), the split layout and the recent lists (`editor-state.json` in the data folder).
- **Files in WSL:** you can open and save files in a WSL distribution (`\\wsl.localhost\<distro>\…`, e.g. via *Open file …* or Ctrl+click on a Linux path in a terminal); they are loaded in the background. For such files the context menus also offer *Copy as Linux path*. `paneldeck.exe --edit /home/me/x` from a WSL session opens the file of that distribution. Agents stay limited to local Windows files (see [Agents](#agents)).

## Tabs and splits
- Every split has **its own tab bar**; tabs can be dragged between splits. *Close*, *Close others*, *Close all* are in the tab's context menu.
- **Split right** / **Split down** like in the Terminals tab, sizes by dragging; **Ctrl+Alt+arrow keys** move the focus between splits.
- The **same file in two splits** is one document: edits appear in both at once, each split keeps its own scroll position and cursors.

## Smart mode
*(Since 3.3.0.)* Choose **Smart** in the mode picker of the status bar (for the file, for all files of the language or as the default). On top of the syntax colours a **language server** then provides completion and diagnostics, and *(since 3.5.0)* navigation, hover, signature help, rename, quick fixes and formatting.
- **Servers:** from PATH (Windows' current PATH, never a program inside the project folder) or an own path per language in *Settings → Editor → Smart mode → Servers per language*, where each built-in server can be switched off. Built in: rust-analyzer, basedpyright/pyright/pylsp, typescript-language-server/tsgo, clangd, gopls, lua-language-server, csharp-ls, vscode-json/html/css-language-server, yaml-language-server, taplo, bash-language-server, texlab, phpactor, ruby-lsp, neocmakelsp, marksman, docker-langserver, jdtls, kotlin-language-server, perlnavigator, lemminx, sourcekit-lsp; PowerShell, NSIS and SQL with an own path only. Without a server the status bar says *Smart: no server* and Syntax mode runs.
- **Folder trust:** a language server reads and runs files of the project (build scripts, macros). For a folder you have not trusted yet, a bar above the text offers **Trust** (the detected project root), **Trust parent folder …** and **Not now**; until then Syntax mode runs. Revoke trust in *Settings → Editor → Smart mode → Trusted folders* – the servers there stop at once. Agents can never change it.
- **Project servers** *(since 3.5.0)*: a trusted folder can bring its own language servers – `node_modules/.bin` (npm/pnpm shims), `.venv` (`Scripts\` on Windows, `bin/` elsewhere) and `vendor/bin` (Composer), looked up only in the project root of the file (never above it) and only for the built-in servers of the language that are not switched off. A bar above the text then asks once per folder **Use the project version?** with the path and the version. The version is read only from metadata (the package's `package.json`, the `.dist-info` folder, `vendor/composer/installed.json`; otherwise *version unknown*) – **nothing from the project is started before you click *Use***; until then the server from the language pack or PATH runs. **Not for this folder** is remembered too; **×** closes the bar for this session only (it asks again later). The answers are kept in `trust.json` (agents cannot change them) and listed in *Settings → Editor → Smart mode → Project servers*; **Revoke** stops the project's servers at once and the next lookup falls back. Revoking the folder's trust removes its answer as well. Refused: files whose real path (links and junctions resolved) leaves the project root, anything that is not a regular file, shims whose path contains cmd special characters, and network/WSL folders (no project servers there yet).
- **Completion:** opens after the server's trigger characters (e.g. `.`) and after two typed word characters, and with **Ctrl+Space** (changeable, e.g. for IME users). **Tab**/**Enter** accept, **Esc** closes, the arrow keys select; up to 12 rows with kind, name and detail, the documentation beside it. Snippets have tab stops: **Tab** jumps to the next, **Esc** ends; the whole insertion is one undo step.
- **Diagnostics:** squiggles (errors, warnings, information; hints dotted, deprecated code struck through) with the message on hover; the status bar shows the counter (✖ errors, ⚠ warnings) and the message of the cursor line. The counter or **Ctrl+Shift+M** opens the **problem list** at the bottom; **F8**/**Shift+F8** jump to the next/previous problem. Diagnostics appear about 500 ms after the last change.
- **Language servers** window (click the server name in the status bar; with message trace on it warns that the log is visible in screenshots, also those of agents): status, PID, *Restart*, *Stop* and the log of each server – in memory only (1 MB), never on disk; message trace in the settings (off by default).
- Limits (*Settings → Editor → Smart mode*, all configurable): at most 6 servers, completion timeout 5 s, 1000 diagnostics per file, messages up to 64 MB, smart mode up to 5 MB per file, a server without open documents ends after 10 minutes, diagnostics after a 500 ms typing pause. After 3 crashes within 5 minutes smart mode is off for that language until Paneldeck restarts; a bar offers **Retry** and **Show log**. Requests of a server to edit files, run commands or open documents are refused, and a server never starts programs from the project folder (e.g. a `node.exe` placed there). Own servers take arguments (for `.cmd`/`.bat` wrappers without the cmd special characters `& | < > ( ) % ! ^ "`); `initializationOptions` per language are set in `settings.json` (`editor.smart.init_options`).
- **Go to definition** *(since 3.5.0)*: **F12** or **Ctrl+click** jumps to the definition and opens its file in a tab if needed (files outside the project only for reading; targets on network shares are never opened). **Alt+F12** shows the definition as a preview inside the text (*Open* jumps there, Esc closes). **Shift+F12** lists all references in a panel at the bottom, like the problem list; a click jumps there. **Alt+←** / **Alt+→** and the mouse side buttons go back and forward. All shortcuts are in *Settings → Shortcuts*, each with a free second binding.
- **Hover** *(since 3.5.0)*: after the mouse rests on a word for 300 ms (100–3000 ms, can be switched off in *Settings → Editor → Smart mode*), one popup shows the diagnostic at that place on top and the server's documentation below (Markdown; code blocks set off and coloured with the editor's syntax colours when the language is known, e.g. ```rust). **Ctrl+Q** shows it at the cursor. Any key closes it.
- **Signature help** *(since 3.5.0)*: after the server's trigger characters (usually `(` and `,`) the signature of the called function appears above the line, the current parameter highlighted; it follows typing and closes when the cursor leaves the parentheses. **Ctrl+Shift+Space** always opens it; the automatic opening can be switched off.
- **Outline** *(since 3.5.0)*: the left panel of the editor has a switch **Files / Outline**. The outline lists the symbols of the active file as the server reports them (classes, functions, fields … with a short kind tag, nested like in the file), **follows the cursor** (the innermost symbol is highlighted and scrolled into view; can be switched off in *Settings → Editor → Smart mode*), and the filter field narrows it (fuzzy; matches keep their parents). A click jumps to the symbol, **Alt+←** comes back. It is requested only while it is visible and after the typing pause, never per keystroke. **Ctrl+R** (*Edit → Go to symbol …*) opens the same list as a **jump list with search**: type a name, **↑/↓** choose, **Enter** jumps, **Esc** closes. Without smart mode the panel says why there is no outline.
- **Rename** *(since 3.5.0)*: **F2** on a name opens a small field below the line with the current name (the server says which range can be renamed). **Enter** applies, **Esc** cancels. If only the open file is affected, the change is applied right away as one undo step. If more files are affected, the window **Review changes** shows every file as a diff with a checkbox: closed files are opened in tabs and changed, but **not saved** – and only if the file on disk is still the same as when the preview was made. Creating, renaming or deleting files is refused (listed as refused; nothing can be applied then). Each file is one undo step; right after a change in several files the context menu offers **Undo in all files**.
- **Quick fixes** *(since 3.5.0)*: when the cursor rests on a line with a diagnostic (250 ms, 100–3000 ms) and the server has a quick fix for it, a **light bulb** appears in the gutter of that line. A click or **Ctrl+.** opens the actions; the same entries are in the context menu (right-click). Actions that only run a command of the server stay greyed out with the reason – Paneldeck never runs server commands. A fix for the open file is applied as one undo step, one touching other files opens the preview. The light bulb can be switched off (*Settings → Editor → Smart mode*); Ctrl+. always works.
- **Formatting through the server** *(since 3.5.0)*: in smart mode **Alt+Shift+F** (*Format → Format (language server)*) asks the server and shows the changes in the preview first; with a selection only the selection is formatted (`rangeFormatting`). The on-save action *Format* uses the server too and waits at most 1 s (configurable); if the server is slower, the file is saved unformatted and a hint says so. JSON and XML stay with the built-in formatter unless the language is set to *Language server* in *Settings → Editor → Smart mode → Formatter per language*. A result for a text that changed meanwhile is refused.
- **WSL files:** the server runs inside the distribution (`wsl.exe -d <distro> --cd <root> --exec <server>`, no shell in between) and is found in the distribution's Linux PATH (login shell, so `~/.cargo/bin` and similar count); paths are Linux paths for the server. Root and server are looked up in the background. A WSL or network folder is only trusted as exactly that folder. The memory column of the *Language servers* window stays empty for WSL servers. The comparison tab and untitled tabs have no smart mode.

## AI inline completion
*(Since 3.5.0, off by default.)* The editor suggests code after the cursor as dim grey text, from one of your own [LLM servers](chat.md) – in Text, Syntax and Smart mode (not in the comparison tab).
- **Switch on** in *Settings → Editor → AI completion*: choose **one server and model** for all files (servers come from *Settings → Models → Servers & models*). FIM-capable models are marked (Ollama reports the capability `insert`, check it with **Check FIM**; for OpenAI-compatible servers the name tells, e.g. `qwen2.5-coder`, `starcoder2`, `deepseek-coder`, `codestral`). Other models can be chosen with a warning. **Test** sends a small gap to the server and shows whether fill-in-the-middle works.
- **Endpoint:** *Automatic* uses Ollama `/api/generate` (with `prompt` and `suffix`) for Ollama servers and `/v1/completions` (with `suffix`) for OpenAI-compatible servers (LM Studio, vLLM, llama.cpp server); llama.cpp `/infill` can be chosen. Servers of the kind *llama.cpp (started by Paneldeck)* are not offered here yet – a llama-server you start yourself works through an *OpenAI-compatible* entry with its address. Same connection rules as the chats: only this computer and private networks, TLS certificates checked, no proxy.
- **When:** after a typing pause of 300 ms (100–2000 ms), only when no completion popup is open, no snippet is active, nothing is selected and there is one cursor; automatically only when the rest of the line holds nothing but closing characters like `)`, `]`, `;`. The next key cancels a running request. The shortcut *Editor: request AI suggestion* (empty by default, *Settings → Shortcuts*) asks anywhere.
- **Accept:** **Tab** accepts the whole suggestion, **Ctrl+→** word by word, **Esc** discards it; typing what the suggestion says keeps the rest. Each acceptance is one undo step.
- **What is sent:** only the current file – about 1500 tokens before the cursor and 500 after (configurable), never more than the model's context length. A suggestion has at most 8 lines and 128 tokens and ends at an empty line (all configurable).
- **Excluded files** never send anything: by default `.env`, `.env.*`, `*.pem`, `*.key`, `id_*` and everything `.gitignore` excludes (also nested `.gitignore` files, `.git/info/exclude` and the global excludes file); the list is editable (gitignore syntax). The status bar shows *AI –* for such a file.
- **Servers on other computers:** before the first request to a server that does not run on this computer, a bar above the text says that the file content goes to that host; **Allow sending** confirms it once per server (scheme, host and port), **Turn AI completion off** switches it off. Confirmed servers are listed in the settings and can be forgotten there.
- **Status bar:** the chip **AI** shows the model, the last response time, the tokens per suggestion and the requests today in its tooltip (*AI …* while a request runs, *AI ⚠* after an error); a click opens the settings.

## Language pack, own language server and tools
*(Since 3.5.0.)* The **language pack** brings the language servers, formatters and linters for Smart mode – including one Node.js and one PHP runtime – into the folder `langpack\` next to `paneldeck.exe`. It comes with the **Full installer** (`Paneldeck-Setup-<v>-full.exe`, component *Language pack*, checked by default and can be unchecked; a second license page with the licenses of the tools appears only when it is checked) or the **portable full ZIP** (`paneldeck-<v>-windows-x64-full.zip`: everything – Paneldeck, llama.cpp and the language pack); the normal installer (`Paneldeck-Setup-<v>.exe`, \"Lite\") does not contain it and leaves an installed pack alone. To add it later, run the Full installer over the installation or extract `langpack\` from that ZIP. Paneldeck never downloads anything itself. The self-update replaces an installed pack only when its checksum changed.
- **Order of the servers:** own path per language > project (if allowed for the folder, see *Project servers* above) > language pack > PATH. *Settings → Editor → Language pack* shows the folder, the pack ID (independent of the Paneldeck version; a warning only when `pack.json` is missing or has a format this version does not know – the tools are still loaded), and per tool version, kind, languages, license, origin (*language pack* / *own path*), a **modified** warning when the file differs from the pack (it still runs), **Check version** and an own path per tool (replaces the tool, e.g. a newer version). Tools that need an installed toolchain (Java for jdtls and kotlin-language-server, …) show the `winget` command to copy.
- **Without the pack**, Smart mode works with an own path or a server in PATH; Batch, INI, Inno Setup, AutoIt, VB, Makefile and Pascal are served by `paneldeck-ls`, which lies next to `paneldeck.exe` in every Windows download (not in the pack). Languages without any server show the exact folder where the pack belongs.
- **paneldeck-ls**, Paneldeck's own language server (MIT, one subcommand per language, help in English and German: `paneldeck-ls --help --lang de`; since 3.5.0 part of the program: `paneldeck-ls.exe` next to `paneldeck.exe`, origin *program folder* in the settings – a copy in an early 3.5.0 test pack is only used when that file is missing):

| Language | Features |
|---|---|
| Batch (`.bat`, `.cmd`) | Outline of `:labels`; definition, references, rename for `goto`/`call :label`; warning for a `goto` to a missing label; completion of `%VAR%`/`!VAR!` from `set` and the environment; hint for `!VAR!` without `enabledelayedexpansion`; completion and hover for built-in commands with their switches; style checks (missing `@echo off`, unquoted paths with spaces, `set` without `setlocal`) |
| INI | Outline of sections/keys; duplicate sections/keys, keys before the first section, broken lines; completion of keys/values of the file; formatting (aligned `=`, one blank line before each section) |
| Makefile | Outline of targets and variables; definition for targets and `$(VAR)`; `include` followed; spaces instead of a tab, undefined variables, duplicate targets; hover/completion for GNU make functions and automatic variables; code lens **▶ Run** above each target |
| Inno Setup (`.iss`) | Outline of the sections and `[Code]` routines; completion and hover for directives, parameters, flags and constants; warning for unknown `[Setup]` directives; `#define`/`{#Name}` and `#include` resolved; `Check: Func` jumps into `[Code]` |
| VBA / VBScript, VB.NET | Outline of Sub/Function/Property (VB.NET also Namespace/Class/Module/…); definition, references, rename (local names per procedure); completion of own names, keywords and built-in functions with hover; missing `End …`/`Next`, undeclared variables with `Option Explicit` (VBA/VBScript), duplicate names |
| AutoIt (`.au3`) | Outline of `Func`s; definition/references across `#include`; rename; completion of own functions and `$variables`; completion, signature help and hover for built-in functions, macros and UDFs **from the local AutoIt installation** (`SciTE\api\au3.api`, nothing bundled); `Func` without `EndFunc` |
| Pascal / Delphi (when pasls is missing) | Outline of unit/interface/implementation, classes, methods; jump between declaration and implementation; definition/references in the file and across `uses` units in the project folder; completion of own identifiers; unbalanced `begin`/`end`, method without implementation |

  Style checks are **off by default** (*Settings → Editor → Language pack → Style checks of the own servers*).
- **Formatters and linters** run through the adapter in `paneldeck-ls` (also for languages with another server, then as a second server) and are **all off by default**: switch each one on in *Settings → Editor → Language pack*. Built in: Prettier, Biome, ruff, ShellCheck, shfmt, PHPStan, PHPCS, PHP-CS-Fixer, Mago, sqruff, stylelint, HTMLHint, checkmake, pasfmt and – when installed, not in the pack – ISCC, makensis, Au3Check and AutoIt Tidy. Expensive analyses (PHPStan, compilers) run only on save (time limit 120 s), the others after the typing pause (30 s); a newer version of the text cancels a running check. Unsaved text goes to the tool via stdin or a temporary file `.<name>.paneldeck-<n>.<ext>` in the same folder (deleted afterwards). Like all of Smart mode, tools run only in trusted folders.
- **Own tools** (*Own tools* in the same page) are stored in `tool-definitions.json` in the data folder – a **public format** (only extended compatibly):

```json
{"format": 1, "tools": [
  {"name": "mylint", "kind": "linter", "command": "C:\\tools\\mylint.exe", "args": ["--json", "${file}"],
   "languages": ["lua"], "output": "regex", "regex": "^(?P<line>\\d+):(?P<col>\\d+): (?P<message>.*)$",
   "stdin": false, "columns": "chars", "on_save": false, "timeout_secs": 30, "exit_ok": [0, 1], "enabled": true}
]}
```

  `kind` `linter`/`formatter`; `command` absolute; `${file}` = the file (or the temporary copy); `output` one of `sarif`, `checkstyle`, `rdjson`, `json:phpstan`, `json:phpcs`, `json:stylelint`, `json:lsp`, `regex` (named groups `line` and `message`, optional `file`, `col`, `endline`, `endcol`, `severity`, `code`) and for formatters `text` (formatted text on stdout) or `file` (the tool rewrites the file; Paneldeck gives it a temporary copy); `columns` `utf8`/`utf16`/`chars`/`tab8`; unknown fields are kept.
- **Rule browser** (same page): per trusted project and tool (ruff, Biome, ShellCheck, sqruff, Mago, PHPCS, PHPStan level, checkmake, clang-tidy) – search, a severity per rule (error, warning, hint, off, tool default), reset per rule and for all. The rules come from the tool (*Get rules from the tool*) or from a short bundled list. Settings live only in Paneldeck's data folder (`langtools\`); Paneldeck generates a configuration there and passes it to the tool (`--config` or its equivalent) – but only when the project has no configuration of its own. With a project configuration the browser shows its rules read-only.
- `tool.json` inside the pack (`format`, `name`, `version`, `license`, `source_url`, `kind`, `languages`, `command`, `args`, `runtime`, `version_args`, `sha256`) is an internal format and may change.
- The licenses of the tools are listed in `langpack\LICENSES.txt` (permissive, GPL as separate programs with a source link, EPL-2.0, other) and under *Settings → About → Licenses → Language pack*; every tool folder keeps its LICENSE/NOTICE.

## Multiple cursors
*(Since 3.3.0; before, Alt+click and Ctrl+D were always on.)* Like Sublime Text – everything is **off by default** and switched on in *Settings → Editor → General*:
- **Multiple cursors** (the shortcuts and commands): **Ctrl+D** adds the next occurrence of the selection (with an empty cursor first the word there; plain text, not only whole words), **Ctrl+Shift+D** selects all occurrences (only in the Editor tab – in the Terminal Hub Ctrl+Shift+D still splits right), **Ctrl+U** takes back the last cursor or selection change without touching the text. All three are in the *Selection* menu and in the command palette and can be changed or removed under *Settings → Shortcuts*.
- **Middle mouse button**: dragging selects a column and replaces all cursors; with **Ctrl** the column is added to the existing cursors. With word wrap the column counts screen rows. Lines that are too short – empty ones too – get a cursor at their end. A click without dragging places the cursor (like the left button), **Ctrl+click** adds a single cursor. A middle-click on a tab still closes it.
- **Alt+click** adds a cursor; Alt+click on an existing cursor removes it (the last one always stays). Ctrl+click stays free.
- Everything you type, delete or paste goes to every cursor; **paste** always inserts the whole clipboard at every cursor. **Esc** keeps only the main cursor. All cursors look the same and blink together; the status bar shows *3 cursors* or *3 selections* instead of line and column. At most **10 000** cursors (*Only the first 10 000 cursors.*). There is no column selection from the keyboard and no cursor above/below (Alt+Shift+Up/Down and Alt+Shift+drag were removed in 3.3.0); **Ctrl+Alt+arrow keys** move the focus between splits. Hot exit keeps only the main cursor. The comparison tab has one cursor.

## Menu bar
*(Since 3.2.0; off by default since 3.4.0 – turn it on under *Settings → Editor → General → Menu bar*.)* With the menu bar on, every split has a slim **menu bar** above its tab bar: **File · Edit · Selection · View · Format** (*Selection* since 3.3.0). The commands act on the active tab of that split, and the shortcuts are shown on the right of each entry:
- **File:** New file, Open file …, Open folder …, Save, Save as …, Save all (all unsaved files with a name; untitled tabs need *Save as*), the [actions on save](#actions-on-save) (*Actions on save …*, *Save without actions*, *Pause*), [Compare with …](#comparison-and-change-markers) (file, saved file, HEAD, index, revision, clipboard), Close tab.
- **Edit:** Undo, Redo, Cut, Copy, Paste, Select all, Find …, Replace …, Find in files …, Go to line …, Toggle comment, Delete line, Move line up/down.
- **Selection** *(since 3.3.0)*: Add next occurrence, Select all occurrences, Undo cursor/selection change (these three need [*Multiple cursors*](#multiple-cursors)), Single cursor, Select line.
- **View:** Word wrap, Minimap, Folder tree, Split right, Split down, mode *Text* / *Syntax*, Language (built-in languages; all languages in the status bar), [Change markers](#comparison-and-change-markers) and what they compare with, Next/Previous change (**F7** / **Shift+F7**), Commands (palette). In a comparison tab *File* applies to the focused side; *Edit* and *Format* are greyed out.
- **Format:** the [formatting commands](#formatting-json-and-xml) and *Format on save …* (opens the rule dialog, see [Actions on save](#actions-on-save)).

Entries that do not apply right now are **greyed out**, and hovering says why (e.g. *Not JSON or XML* for a text file, *Nothing to undo*). In a narrow split the menus fold into one **Menu ▾**. The menu bar is switched on and off under *Settings → Editor → General → Menu bar* (off by default since 3.4.0; whoever had it before keeps the saved setting). The tutorial shows it for its menu-bar steps even when it is off. The command palette (**Ctrl+Shift+P**) also works in the Editor tab and lists the format commands as *Format: …*.

## Editing
- **Multiple cursors:** see [Multiple cursors](#multiple-cursors) (off by default since 3.3.0). Esc goes back to one cursor.
- **Toggle comment** *(since 3.3.0)*: **Ctrl+/** (also *Edit* menu and command palette) comments out the lines of every cursor with the line comment of the file's language (`//` for Rust, C, JavaScript …, `#` for Python, shell, PowerShell, YAML, TOML …, `--` for Lua and SQL, `;` for INI, AutoIt, Inno Setup, NSIS, `%` for LaTeX, `'` for Visual Basic, `REM` for batch files) at the smallest indentation – or removes it if every line is already commented. Blank lines stay as they are; one undo step. Languages without line comments (HTML, XML, CSS, JSON, Markdown) grey it out. On a German keyboard `/` is Shift+7: set a second binding (*Editor: toggle comment (alternative)*, e.g. Ctrl+#) under *Settings → Shortcuts*.
- **Ctrl+L** selects the line; moving, duplicating and deleting lines; Tab/Shift+Tab indent and outdent.
- **Go to line** (*line[:column]*).
- **Find and replace** in the open file: *Match case*, *Whole word*, *Regular expression* (Rust `regex` syntax; in the replacement `$1`, `${name}`), *Replace*, *Replace all*; Enter / Shift+Enter jump to the next / previous match.
- **Minimap** and word wrap (both off for [large files](#large-files)).
- **Horizontal scrollbar** *(since 3.2.0)*: with word wrap off, every split shows a scrollbar at the bottom of the text when lines are wider than the view (hidden otherwise). Drag the thumb, or click beside it to move one page left or right; Shift+wheel, the wheel over the scrollbar and sideways touchpad scrolling work too, and the cursor is followed while you type. Scrolling stops a little after the end of the longest line (tabs and wide characters such as Chinese or emoji count as on screen). The scrollbar never covers the last line; in large files the longest line is measured in the background, so the scrollbar may appear a moment after opening.
- Undo/redo per document; changes made by an agent are their own undo steps.

## Syntax colours
*(Since 3.1.0.)* Every document has a **mode**, shown at the right of the status bar next to the **language**:
- **Text** – the plain editor. **This is the default for every file** until you switch Syntax on.
- **Syntax** – the language is detected and the text is coloured (comments, strings, numbers, keywords, types, functions, tags, preprocessor lines …). The colours come from the active theme (`code_*` colours, editable in the [theme editor](themes.md#interface-colours)), so light and dark themes work alike.
- *Smart* (language server) comes in a later version; it is shown greyed out.

Switching it on:
- **For one file:** click the mode in the status bar → *This file: Syntax*. The choice is remembered with the tab.
- **For all files of a language:** in the same menu *All files: Rust → Syntax*, or in *Settings → Editor → Languages & syntax → Mode per language*.
- **For all files:** *Default for all other files → Syntax* in the menu, or *Settings → Editor → Languages & syntax → Default mode*.

**Language detection:** your own mappings first (*Settings → Editor → Languages & syntax → Own mappings*, e.g. `*.tpl` → HTML or `Jenkinsfile` → Groovy), then the file name (`Makefile`, `CMakeLists.txt`, `Dockerfile`, `Gemfile` …) and the extension, then a shebang line (`#!/usr/bin/env python3`) or a modeline (`vim: ft=yaml`, `-*- mode: ruby -*-`). A click on the language in the status bar picks another one for this file (type to filter, Enter takes the first match; *Detect automatically* goes back). The choice is remembered with the tab.

**Languages:** AutoIt, Batch, BibTeX, C, C#, C++, CMake, CSS, Diff, Dockerfile, Go, HTML, INI, Inno Setup, Java, JavaScript, JSON, Kotlin, LaTeX, Less, Lua, Makefile, Markdown, NSIS, Pascal / Delphi, Perl, PHP, PowerShell, Python, Ruby, Rust, SCSS, Shell (Bash), SQL, Swift, TeX, TOML, TypeScript, TSX/JSX, Visual Basic (VB.NET, VBA, VBScript), XML, YAML – plus every other grammar bundled from [bat](https://github.com/sharkdp/bat) (Haskell, Kotlin, Terraform, Zig, …; listed under *More grammars* in the picker). AutoIt, Inno Setup, Visual Basic and PowerShell use small grammars of Paneldeck's own.

Colouring is incremental and runs in the background, so typing and scrolling never wait for it: only the visible lines (and a few around them) are coloured, an edit only recolours from the changed line on, and all splits of a file share the work. Lines over 3 000 characters stay plain. In [large-file mode](#large-files) the colours stay off.

![Editor tab in Syntax mode: a Rust file and a Markdown file with syntax colours, the status bar shows mode and language](../images/editor-syntax.png)

![Find bar with a regular expression and Replace](../images/editor-find.png)

## Formatting JSON and XML
*(Since 3.2.0.)* The **Format** menu has a built-in formatter for JSON and XML – it works **offline**, nothing leaves your computer:

| Command | Shortcut | What it does |
|---|---|---|
| Format JSON / Format XML | **Alt+Shift+F** | pretty-print with the document's indentation (from `.editorconfig` or the file's own indentation: spaces or tabs, width) |
| Minify | **Alt+Shift+M** | remove the whitespace |
| Validate | **Alt+Shift+V** | check only (always the whole file): *Valid JSON* or the error with line and column |
| Sort JSON keys | – | sort object keys recursively (alphabetically), then format; JSON only |

- **One undo step:** the result replaces the document directly; **Ctrl+Z** brings back the previous text. The cursor stays on its line.
- **Selection:** with a selection only the selected text is formatted (lines after the first get the indentation of the line where the selection starts). The selection must be a complete value or element – otherwise you get the validation error and nothing changes.
- **Errors:** invalid content is never changed. A bar shows *Invalid JSON at line 3, column 17: …* with **Go to**, which puts the cursor on the spot.
- **Large files:** formatting runs in the background with a progress line (percentage and **Cancel**); the editor stays usable, also in the [large-file mode](#large-files). If you type while it runs, the result is not applied (run it again). Putting the result into the document happens at once at the end; for files of several hundred MB the editor pauses briefly (about 1.5 s for 200 MB), and the progress line says so.
- **Detection:** by extension (`.json`, `.jsonc`, `.code-workspace`, `.xml`, `.xsd`, `.xsl(t)`, `.svg`, `.csproj`, `.props`, `.targets`, `.resx`, `.plist`, `.xaml`, `.nuspec`, `.config` with XML …) and well-known names (`.babelrc`, `.eslintrc`, `composer.lock` …). The content (`{`/`[` or `<?xml`) only counts for untitled tabs and files without an extension – `Cargo.toml`, an `.ini` or a PowerShell script is never taken for JSON. A language chosen in the status bar wins: *JSON* or *XML* makes any file formattable, any other language switches formatting off for that file.
- **JSONC** (JSON with comments: `.jsonc`, `tsconfig.json`, `jsconfig.json`, `.vscode/*.json`, or when comments occur): comments (`//`, `/* */`) and trailing commas are **kept** when formatting; **Minify** removes the comments and asks first.
- **XML is formatted gently:** elements are indented; comments, CDATA, processing instructions and the DOCTYPE are kept; mixed content (text and tags, e.g. XHTML) and `xml:space="preserve"` stay unchanged; attributes stay on one line.
- **Format on save:** formatting **never runs by itself** – only when you ask (menu, shortcut, command palette) or when a rule of the [actions on save](#actions-on-save) with the action *Format (JSON/XML)* matches the file. There is no separate setting. *Format → Format on save …* opens the rule dialog for the current file with the pattern (e.g. `*.json` in the file's folder) and the action already filled in; you confirm it there. Since 3.4.0 actions on save are off by default: while the master switch *Run actions on save* is off, the dialog and the settings page say so and offer **Turn on** – Paneldeck never turns it on by itself. Without such a rule saving writes exactly the text in the editor – also with *Save without actions*, and on autosave or when an agent saves (`editor_save`) unless a rule allows that. The action formats files up to 1 MB; larger or invalid files are **saved unchanged** (the rule shows the note). If saving fails, the formatting is taken back, so the document stays as it was. *Save as* goes by the new file name.
- The shortcuts can be changed under *Settings → Shortcuts* (*Editor: format JSON/XML* …). They are not Ctrl+Alt+letter on purpose: on many keyboards that is AltGr (AltGr+M types µ on a German keyboard). With several input languages Windows may switch the language on Alt+Shift – for that there is a second binding: **Ctrl+Shift+I** formats (*… (alternative)*; minify and validate have an empty second binding you can set).
- *(Since 3.5.0.)* In *Smart* mode the language server formats instead (with a preview, see [Smart mode](#smart-mode)); JSON and XML stay with this formatter unless you choose otherwise.

![Editor with the menu bar: a formatted JSON file on the left, an invalid one with “Go to” on the right](../images/editor-format.png)

## Encoding, line endings, indentation
- On opening, Paneldeck detects the **encoding** (UTF-8 with or without BOM, UTF-16 LE/BE, Windows-1252) and keeps the **line endings** as they are (LF or CRLF; mixed files keep the majority, with a hint). Both are shown in the status bar and can be switched there (*Change encoding (applies on next save)*, *Change line endings*). A character that does not fit the chosen encoding stops saving with a message – the file stays unchanged.
- **Indentation** (tabs or spaces) is detected; **`.editorconfig`** wins (`indent_style`, `indent_size`/`tab_width`, `end_of_line`, `charset`, `trim_trailing_whitespace`, `insert_final_newline`).

## Saving and hot exit
- **Ctrl+S** saves. Saving is **atomic**: Paneldeck writes a temporary file next to the file and then replaces it, so a crash never leaves a half-written file. Read-only files are not overwritten.
- **Autosave** (off by default) saves files that already exist after a short delay ([settings](#settings)); untitled tabs are never saved automatically.
- **Hot exit:** unsaved changes survive closing and restarting Paneldeck – they are stored as plain text in the data folder (`hot-exit\`) and deleted once the tab is saved or closed. *Settings → Data & backup → Care & clean-up → Clean up* lists them as *Editor: unsaved buffers*.

## Actions on save
*(Since 3.2.0.)* Rules that run when you save a file in the Editor tab – per **file**, per **folder** (with all subfolders) or per **pattern**. **Off by default since 3.4.0:** rules only run once the master switch *Run actions on save* at the top of *Settings → Editor → Actions on save* is on (a `save-actions.json` from an older version without this switch keeps running as before). While it is off and there are rules, the settings page and the rule dialog show a hint with **Turn on**. Manage the rules in *Settings → Editor → Actions on save*; right-click a file or folder in the folder tree (*Actions on save for this file/folder …*) or use *File → Actions on save …* to open the rule dialog with the path filled in.

![Rule dialog of the actions on save: pattern, triggers, actions and command options](../images/editor-on-save.png)

**What a rule can do** – an ordered list of actions:
- **Before writing** (fast, one undo step): *Trim trailing whitespace*, *Final newline*, *Line endings* (LF/CRLF), *Encoding*, *Tabs → spaces* / *Spaces → tabs* (indentation only) and *Format (JSON/XML)*.
- **After writing**, in list order: **Run a command** (e.g. `npx eslint --fix ${file}` or an upload with your own `scp`/`rsync`), **Copy the file** to another local folder, and Paneldeck actions: **Send to a session** (a command into a terminal – only when it waits at its prompt, never while an approval question is open, never with secret variables; otherwise it is skipped with a hint), **Restart a process** (or a whole group of the [process list](processes.md)) and **Show a notification**. Targets are remembered by id, so renaming a session or process keeps the rule working.
- An error skips the rest of that rule – unless the action has *Continue on error*. **The file is always saved**, even when an action fails.

**Which files** – patterns use the `.gitignore` syntax relative to the rule folder (`*.json`, `src/**/*.ts`, `!dist/**` excludes again); on Windows without regard to case, and `\` counts as a separator like `/`. Several matching rules all run **in list order** (drag to sort); *No further rules afterwards* stops after a rule that ran, *Don't apply parent-folder rules* skips the rules of folders above. The same built-in action of two rules runs once. A rule whose folder is missing is marked *folder missing*. Rules also apply to files opened from network drives.

**When** – *Save*, *Save as*, *Save all* and saving in the close question always trigger. **Autosave** and **saves by agents** only trigger a rule that allows it (*Also on autosave*, *Also when an agent saves*; both off by default – this also covers the built-in actions; on autosave *Trim trailing whitespace* keeps the whitespace in lines with a cursor). *Save without actions* (*File* menu, command palette or your own shortcut in *Settings → Shortcuts*) saves once without any rule; *Pause* stops all rules until Paneldeck restarts; the master switch turns them off for good. Hot exit never saves and never triggers.

**Variables** in commands and texts: `${file}`, `${fileDirname}`, `${fileBasename}`, `${fileBasenameNoExtension}`, `${fileExtname}`, `${relativeFile}` (relative to the rule folder), `${ruleFolder}`, `${workspaceFolder}` (the editor's open folder, otherwise the rule folder) and `${env:NAME}`. Paneldeck **quotes each value for the chosen shell** – names with `% & ' $`, backticks, `;` or spaces stay one argument. A variable **inside** a quoted string (`"--out=${file}"`) is refused – the command does not run and the dialog and *Test for file …* say why –, because a file name could otherwise break out of the quotes; quotes that enclose exactly one variable (`"${file}"`) are fine and simply dropped. The same values are also in the environment as `PANELDECK_FILE`, `PANELDECK_FILE_DIRNAME`, `PANELDECK_FILE_BASENAME`, `PANELDECK_FILE_BASENAME_NO_EXTENSION`, `PANELDECK_FILE_EXTNAME`, `PANELDECK_RELATIVE_FILE`, `PANELDECK_RULE_FOLDER` and `PANELDECK_WORKSPACE_FOLDER` – safe when a script reads them from the environment (`$env:PANELDECK_FILE`, `"$PANELDECK_FILE"`); in **cmd** always write `"%PANELDECK_FILE%"` with quotes (cmd inserts the value unquoted; the dialog warns). A cmd command that uses `%PANELDECK_…%` or one of the rule's own variables as `%NAME%` runs from a temporary batch file (in your temp folder, deleted after the run): cmd replaces these variables when the command runs, once – a `%` or `&` in a value is not evaluated again, and the values of your own variables never appear in the command line or in the file. WSL gets them, and the rule's own variables, via `WSLENV`. In Git Bash and WSL paths are converted (`/c/…`, `/mnt/c/…` with the distribution's mount root; a file in `\\wsl.localhost\<distribution>\…` becomes its Linux path in that distribution and `//wsl.localhost/…` in Git Bash). Another distribution, a WSL shell whose default distribution is not known yet, or a path with control characters is an error of the rule – the command does not run. Folder values never end with `\`. Unknown `${…}` stay as they are.

**How commands run** – like the [process list](processes.md): hidden in a pseudo console in its own Job Object, with a detected shell (never an administrator profile), your own environment variables (values stored encrypted, never shown, never exported), the rule folder as working folder (file rules: the file's folder; changeable – the field works like the folder fields of templates and the process list: for a WSL shell also a Linux path or `~`, checked in WSL and started via `wsl.exe --cd`; for Git Bash also `/c/…` and `~`; *Save* is blocked while the field reports a problem). cmd cannot work in a network or WSL folder (`\\server\…`, `\\wsl.localhost\…`): with cmd such a working folder is an error of the rule and the command does not run – use PowerShell or the WSL shell there. *Show in a terminal* runs the command visibly in a terminal in the sidebar instead (e.g. for a password prompt). **Time limit** 60 s (1 s–60 min per rule): Ctrl+C, after 5 s the whole process tree, status *time limit*. Saving again while a run is going queues exactly one more run with the latest state; *Save all* runs one run per file, at most 2 in parallel (*In parallel*, 1–8). If a command rewrites the file, the editor reloads it like any other change on disk (or shows the info bar when you have unsaved edits).

**Status and output** – the status bar shows *⟳ 2 actions* while running, *✓* afterwards and a red *✗ actions on save* after an error (click: output). The file's tab gets a **red dot** until the next successful run. Errors also show a red notice with *Show output* (plus a Windows notification when Paneldeck is not in front); success only shows in the status bar unless the rule has *Notify on success*. The **output window** keeps the **last 100 runs** in memory (time, file, rule, command, exit code, duration, up to 2000 lines of output) with *Cancel* for a running command; *Output to a log file* also writes a rotating file to `save-action-logs\`. Quitting Paneldeck while actions run or wait asks like the process list (*Stop all* also drops waiting runs).

**Testing** – *Test for file …* shows which rules match a file (and why others are skipped) and the final command lines without running anything; *Run now* runs the after-write actions for the current file; *Rules for this file* in the tree's context menu does the same for one file.

**Sharing** – *Export selected …* writes the chosen rules to a JSON file **without secret values**; *Import …* shows every command first, and imported rules arrive **switched off**.

**Copy action** – target folder plus the path relative to the rule folder (or just the file name), missing folders are created, an existing file is replaced atomically without asking. The target must be **local**: network/UNC paths and mapped network drives are refused – Paneldeck itself never accesses the network; uploads only go through your own commands. A target inside the rule folder (or the file itself) is refused, too – checked for the final destination after resolving `..`, links and junctions.

Agents cannot create or change rules (they cannot open, edit or save files in the data folder either); they can list them with `list_save_actions` ([agent interface](agent-interface.md#editor)). Rules are stored only in the data folder (`save-actions.json`, [data format](data-and-backups.md#actions-on-save-save-actionsjson)), never in the project.

## Files changed on disk
Paneldeck notices when an open file is changed by another program (for example by Claude Code or an agent): it checks size and modification time about once a second and reacts only once the file has stopped changing.
- **Without own edits** the file is reloaded quietly with a short hint (*reloaded from disk*).
- **With unsaved edits** an info bar offers **Keep mine**, **Load from disk** and **Show difference** (opens a [comparison tab](#comparison-and-change-markers): saved file ↔ editor).
- A **deleted** file keeps its text in the editor and is marked unsaved; saving creates it again.

![Info bar “changed on disk” with Keep mine, Load from disk and Show difference](../images/editor-disk-changed.png)

## Comparison and change markers
*New in 3.2.0.* The editor compares files like a git diff – oriented on Sublime Text and Sublime Merge, **everything offline** (only the local `git`).

**Opening a comparison** – it opens as its own tab (*a.json ↔ b.json*):
- the context menu of a tab: **Compare with …** → *Saved file*, *HEAD*, *Index (staged)*, *Revision …*, *Clipboard*, *File …* or another open file;
- the folder tree: **Select for compare** on one file, then **Compare with “a.json”** on another – or mark two files with **Ctrl+click** and choose **Compare marked files**;
- the menu bar: **File → Compare with …**;
- the command palette (**Ctrl+Shift+P** in the Editor tab): *Compare with file …*, *Compare with saved file*, *… HEAD*, *… the index*, *… revision …*, *… clipboard*;
- **Show difference** in the info bar of a file changed on disk.

**The comparison tab**
- **Side by side** by default, **unified** automatically when the split is narrower than ~700 px; the toolbar switches between *Automatic*, *Side by side* and *Unified*. Both sides scroll together; lines that exist on one side only get a **hatched filler line** on the other.
- Changes within a line are highlighted **word by word** (short words down to single characters); lines with very many changes are marked as a whole. Syntax colours and line numbers on both sides (unified: old and new column); word wrap follows the editor (**Alt+Z**) with aligned rows.
- Unchanged regions are **collapsed** with 3 context lines (number in the toolbar, default in the settings); **↓ 20**, **↑ 20** and **Show all** expand them.
- **Block arrows** between the sides copy a block to the other side (**→** / **←**, also **Alt+→** / **Alt+←** for the current block). A side is editable when it is a file; git states, the saved file and the clipboard are read-only. Each arrow is **one undo step** in the same document as the normal tab (shared undo, unsaved dot, **Ctrl+S** saves the focused side). **⇄** swaps the sides.
- **Typing in the comparison** (since 3.3.0): click into an editable side and type – deleting, pasting, cutting and copying a selection, Enter and Tab work as in the editor; the arrow keys, Home/End and Page Up/Down move the cursor (with Shift they select), Ctrl+A selects the whole side. The cursor skips filler lines (a click on one puts it at the end of the line above); typing in a collapsed region expands it. The text appears at once, the differences follow after a short pause. Typing shares the undo history of the document with the block arrows and the normal tab. A click into a read-only side removes the cursor, and the arrow keys scroll again. One cursor only (no multiple cursors in the comparison yet).
- **F7** / **Shift+F7** jump to the next / previous change (configurable in *Settings → Shortcuts*). A double-click on a line opens it in the file's tab.
- The comparison updates about 300 ms after the last key; git states are read again after saving, when the window gets the focus and when `.git/index` or `HEAD` change.
- **Ignore whitespace** (off by default). Differences in **line endings, encoding/BOM and the final newline** are shown in an info bar above the comparison, not as changed lines.
- **Revision …** compares with HEAD, the index, a branch, a tag or one of the last 50 commits of the file (with search), or any revision you type (checked before use).
- The menu **⋯**: *Copy diff*, *Copy block*, *Save as patch …* (git-compatible, `git apply` takes it), *Show all lines*.
- Large files are compared in the background with progress and **Cancel**; on the time limit the result is coarser (a hint says so). Above the large-file threshold and for **binary files** the tab shows size and **SHA-256** of both sides instead.
- Comparison tabs are restored after a restart (not those with the clipboard).

![Comparison tab side by side with changes within the lines, filler lines and block arrows](../images/editor-diff.png)

**Change markers** (*View → Change markers*, *Settings → Editor → Comparison*, **off by default**) mark lines in the gutter of the normal editor: a thin bar for **added** and **modified** lines, a triangle where lines were **removed**, plus marks in the scrollbar and the minimap.
- In a git repository the markers compare with the **index and HEAD at the same time**: **unstaged** changes (file ↔ index) in green/yellow/red, **staged** changes (index ↔ HEAD) in teal/blue/violet. Outside a repository – or with *Markers compare with: Saved file* – they show the unsaved changes against the file on disk.
- A **click on a marker** opens a small window below the line: the old lines, **Revert** (one undo step), previous/next change and **Open in diff**.
- **F7** / **Shift+F7** jump between the markers. No markers in large files.
- The colours are theme colours (*Editor: comparison and change markers* in the theme editor).

![Change markers in the gutter with the window of a marker: old lines, Revert, previous/next, Open in diff](../images/editor-gutter.png)

## Search in files
**Ctrl+Shift+F** in the Editor tab opens the window *Search in files*; it searches all files of the open folder. **F4** / **Shift+F4** jump to the next / previous result.
- respects **`.gitignore`** (also nested ones and those of parent folders), `.git/info/exclude`, the global Git exclude file and `.ignore` – also outside a Git repository; **Include ignored** switches that off for one search (the default is set in the settings);
- your own **exclude patterns** (*Settings → Editor → Search & formatting*, gitignore syntax, e.g. `node_modules`, `*.min.js`, `dist/`) always apply; `.git`, `.hg` and `.svn` are never searched;
- skips **binary files** and files over the large-file threshold (the summary counts them);
- *Match case*, *Whole word*, *Regular expression*; matches are searched line by line;
- results arrive while the search runs, grouped by file with line numbers and highlighted matches; **Cancel** stops it. A click opens the file at the match. At most 20 000 matches in 5 000 files (1 000 lines per file) – then narrow the search.

![Find in files with the matches grouped by file](../images/editor-search.png)

## Large files
Files from **20 MB** (*Settings → Editor → General → Large files from*) open in large-file mode: the editor stays smooth with files of several hundred megabytes, but **minimap, word wrap and syntax colours are off** (the [horizontal scrollbar](#editing) stays), and an info bar says so. Search in files skips them; agents can read but not edit them.

## Settings
*Settings → Editor* (pages *General*, *Search & formatting* and *Languages & syntax*):

| Setting | Default | Meaning |
|---|---|---|
| Font | the terminal font | font of the editor (built-in Cascadia Mono / Hack or any installed monospace font) |
| Large files from | 20 MB | threshold of the large-file mode |
| Autosave / Delay | off / 1 s | save existing files automatically after the last change |
| Include ignored | off | default of the search switch |
| Exclude patterns | – | one per line, gitignore syntax |
| Default mode | Text | mode of files whose language has no own setting ([Syntax colours](#syntax-colours)) |
| Mode per language | Default | Text or Syntax for all files of one language |
| Own mappings | – | file name or extension → language, before the built-in detection |
| Menu bar | off (since 3.4.0) | the [menu bar](#menu-bar) above every split |
| Multiple cursors | off | shortcuts and commands of [multiple cursors](#multiple-cursors) |
| Alt+click | off | adds or removes a cursor |
| Middle mouse button | off | column selection and cursors with the middle button |
| Change markers in the gutter | off | [change markers](#comparison-and-change-markers) |
| Markers compare with | git (index and HEAD) | or the saved file |
| Comparison layout | Automatic | side by side, unified below ~700 px |
| Context lines | 3 | unchanged lines around each change in a comparison |
| Ignore whitespace | off | default for new comparisons |
| AI completion | off | see [AI inline completion](#ai-inline-completion) (page *Editor → AI completion*) |
| **Agents** | all off | see [Agents](#agents) |

Stored in `settings.json` as `editor` ([data format](data-and-backups.md#new-fields-in-300), [new in 3.1.0](data-and-backups.md#new-fields-in-310), [new in 3.2.0](data-and-backups.md#new-fields-in-320); for comparison and change markers: `change_markers`, `marker_base`, `diff_context`, `diff_ignore_whitespace`, `diff_layout`; since 3.3.0 `multi_cursor`, `multi_cursor_alt_click`, `multi_cursor_middle`, `agent_selections`).

![Settings, Editor → General page](../images/editor-settings.png)

## Agents
Agents (Claude Code and others via the [agent interface](agent-interface.md#editor), and [chats with local models](chat.md)) can use the editor:
- **Reading** (`editor_list`, `editor_read`) works from level *Read only* – including unsaved changes. So does **validating** JSON/XML (`format_file` with `op: validate`, since 3.2.0). **`editor_diff`** (since 3.2.0, level *Read only* like `editor_read`) compares a document with its saved file, git HEAD/index or another open document. **`get_diagnostics`** (since 3.5.0, level *Read only*) returns the language server's diagnostics of open documents in [smart mode](#smart-mode). For [chats](chat.md#tools-in-small-contexts) `format_file`, `editor_diff`, `list_save_actions`, `get_diagnostics` and `fix_all` are off by default: check them per model under *Settings → Models → Servers & models*; then the same rules apply as for external agents.
- Four switches in *Settings → Agents → Editor*, **all off by default** and only effective at level **Control** (for chats: the level of the model):
  - **Agents may open files** – in a new tab; only local paths, never network/UNC paths (`\\server\share`, `\\wsl.localhost\…`, mapped network drives) or devices. An agent may also open an untitled tab with text.
  - **Agents may edit open files** – the change stays **unsaved**, is marked as made by the agent (*Opened or changed by an agent*) and can be undone.
  - **Agents may save** – only files that are open and already exist; untitled tabs are saved by you only.
  - **Agents may format** *(since 3.2.0)* – `format_file` formats, minifies or sorts the keys of an open JSON/XML document with the built-in formatter; like an edit the change stays unsaved, is marked as made by the agent and can be undone. **Since 3.5.0** `format_file` formats documents in smart mode through the language server (the same choice as *Alt+Shift+F*, without a preview), and **`fix_all`** applies the server's fixes (`source.fixAll`, otherwise the preferred quick fixes) – only edits of that document, never server commands or other files, as one undo step.
  - **Agents see the selections** *(since 3.3.0)* – `editor_read` also returns your cursors and selections (`selections`); from level *Read only*.
- Agents never take the keyboard focus: a file an agent opens or shows is not focused, so what you are typing never lands in it by accident.
- These rules apply to text mode and to the later hex mode alike.

## Not yet
Language servers (*Smart* mode: *Go to symbol*, formatting, diagnostics) are available since 3.3.0; AI inline completion and the language pack come with 3.5.0, running files and projects with 3.7.0, a hex mode with 3.8.0.
