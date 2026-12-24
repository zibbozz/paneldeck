[← README](../../README.md) · **English** · [Deutsch](../de/command-line.md)

# Command line

```
paneldeck.exe [options]
paneldeck.exe mcp [--data-dir <folder>] [--profile <name>] [--lang en|de] [--tools <list>]
paneldeck.exe tickets search|get|export … [--data-dir <folder>] [--profile <name>] [--lang en|de]
```

`paneldeck.exe --help` prints the same information, with an example for every option. The help, the version and error messages go to the console of the calling terminal (cmd, PowerShell); without a console (e.g. Win+R or a shortcut) a message box shows the text.

Options with a value can also be written as `--option=value` (`--profile=work`). **Unknown options and extra arguments are an error** (exit code 2) – before 2.1.0 they were silently ignored.

## Overview
| Option | Purpose |
|---|---|
| `--open <folder>` | Open a new session in `<folder>` (a file opens its folder) |
| `--claude` | With `--open`: start Claude Code in the new session |
| `--edit <file>` | Open `<file>` in a new tab of the [Editor tab](editor.md) (since 3.0.0) |
| `--ctx <action> <path…>` | Run an entry of the context menu with these paths (since 3.11.0) |
| `--tray` | Start minimized in the tray |
| `--no-tray` | No tray icon for this start |
| `--data-dir <folder>` | Use `<folder>` as the data folder |
| `--profile <name>` | Use the profile `<name>` (its own data folder) |
| `--backup-dir <folder>` | Write database backups to `<folder>` for this start |
| `--lang en\|de` | Interface language for this start |
| `--reset-settings` | Reset the settings (a backup copy is kept) |
| `--no-update-check` | No automatic update check for this start |
| `--version` | Print the version and exit |
| `--help`, `-h`, `-?` | Print the help and exit |
| `<folder>` | A single folder without an option works like `--open <folder>` (a folder named `mcp` or `tickets` needs a path such as `.\tickets`) |
| `mcp` | Agent interface (MCP server over stdin/stdout) |

`--hook` and `--uninstall-hooks` are used internally by the Claude Code hooks and the uninstaller. `--statusline` (since 3.6.0) is the status line command of Claude Code that Paneldeck registers when *Settings → Claude → Hooks → Usage in the sidebar* is on: it reads Claude's status line JSON from stdin, reports the numbers to the hub and prints the previous status line (or a short line of its own). It is not meant to be called by hand. `--statusline --wsl` (since 3.12.1, internal) is the variant used by the one-line `sh` command that Paneldeck gives Claude sessions in WSL: it reads the status line JSON and the distribution's `settings.json` from stdin, reports the numbers and tells the shell which command of yours to run or prints its own line; without `--wsl` everything works as before.

## Options in detail

### --open \<folder\>
Opens a new terminal session in `<folder>` in the running Paneldeck (or starts it). If `<folder>` is a file, its folder is used. The Explorer context menu uses this; drive roots such as `"C:\"` work too. A relative path is resolved against the caller's current folder; Linux paths (`/…`, `~`) are resolved in the session the command was typed in (its WSL distribution, or Git Bash), otherwise in the default WSL distribution; a WSL folder gets a WSL session of that distribution.

    paneldeck.exe --open "C:\Dev\my-app"

### --claude
Together with `--open`: the new session starts Claude Code (needs Claude mode).

    paneldeck.exe --open "C:\Dev\my-app" --claude

The session uses your default [Claude start options](claude-code.md#start-options). Typed in a Paneldeck terminal, `--open … --claude` never applies your defaults for extra folders, allowed tools, an MCP config or `--safe-mode`, and the new session is marked with an [agent chain](agent-interface.md#security) only if that terminal has one.

### --edit \<file\>
*(Since 3.0.0.)* Opens `<file>` in a new tab of the [Editor tab](editor.md) of the running Paneldeck (or starts it); a file that is already open is brought to the front instead of being opened twice. With several windows it appears in the one that already shows the editor (since 3.12.1, see [Multiple windows](windows.md#where-files-and-tickets-open)). A relative path is resolved against the caller's current folder; a Linux path (`/home/me/x`) from a WSL session opens that distribution's file (otherwise the default distribution's). `--edit` cannot be combined with `--open`, `--claude` or a folder without an option (exit code 2), only with the instance options (`--profile`, `--data-dir`, `--lang` …). *(Since 3.15.0)* If the running instance does not answer, the call retries for up to 30 seconds and then ends with an error naming the file (exit code 1). The [file types](editor.md#as-default-program) call `--edit`. The context menu entry *Open in Paneldeck* uses this (see [Windows integration](windows-integration.md#explorer-context-menu)). Opening a file this way is no agent action, even when it is typed in a Paneldeck terminal.

    paneldeck.exe --edit "C:\Dev\my-app\README.md"

### --ctx \<action\> \<path…\>
*(Since 3.11.0.)* Runs an entry of the context menu in the running Paneldeck (or starts it) with all following paths: `chat`, `editor_folder`, `project`, `compare`, `img2img`, `to_chat`, `terminal:<profile id>` (and the PDF entries `pdf_merge`, `pdf_compress`, `images_to_pdf`, `pdf_to_images`, `pdf_tools`, which only show a notice until the PDF tools are included). Paneldeck collects calls of the same action within 300 ms into one (Explorer starts one process per selected file) and checks type and count of the paths (e.g. exactly two files for `compare`). Relative paths are resolved against the caller's current folder. Every word after the action is a path – also one that starts with `-` –, so options such as `--profile` or `--data-dir` must come before `--ctx`. `--ctx` needs at least one path and cannot be combined with `--open`, `--claude` or `--edit` (exit code 2). The entries are described in [Windows integration](windows-integration.md#explorer-context-menu).

    paneldeck.exe --ctx compare "C:\Dev\a.txt" "C:\Dev\b.txt"

### --tray
Starts minimized to the tray icon (used by *Start with Windows*). If Paneldeck already runs, it is shown instead.

    paneldeck.exe --tray

### --no-tray
Starts without a tray icon. *Close → tray* and *Minimize → tray* then behave like a normal window (close quits, minimize uses the taskbar); *Settings → General → Window & tray* shows a hint.

    paneldeck.exe --no-tray

### --data-dir \<folder\>
Uses `<folder>` for settings, sessions, database and everything else. The folder is created if needed; if it cannot be created or written, Paneldeck stops with an error naming the folder (exit code 1, no silent fallback). A relative path is relative to the current directory.

    paneldeck.exe --data-dir "D:\PaneldeckData"

### --profile \<name\>
Uses `<data folder>\profiles\<name>` and runs as its own instance next to the default one. Names: 1–40 characters from `A–Z`, `a–z`, `0–9`, `_` and `-`; Windows device names (`CON`, `NUL`, `COM1` …) are not allowed. Can be combined with `--data-dir` or `PANELDECK_DATA`.

    paneldeck.exe --profile work
    paneldeck.exe --data-dir "D:\PaneldeckData" --profile customer-a

### --backup-dir \<folder\>
Writes database backups to `<folder>` for this start. *Settings → Data & backup → Backup* shows the folder with "(set by --backup-dir)" and locks the folder choice; the saved backup folder is not changed.

    paneldeck.exe --backup-dir "E:\Backups\Paneldeck"

### --lang en|de
Interface and message language for this start (also for `--help` and error messages). The saved language stays; texts that Paneldeck stores (e.g. default names) keep the saved language. If you choose a language in *Settings → General → Language & startup* during such a start, that choice is saved.

    paneldeck.exe --lang de

### --reset-settings
Renames `settings.json` to `settings.json.bak-<YYYYMMDD-HHMMSS>` and starts with default settings; a toast names the backup. Sessions, prompts, themes and the database stay untouched. Not possible while Paneldeck runs with the same data folder (error, exit code 1).

    paneldeck.exe --reset-settings
    paneldeck.exe --profile work --reset-settings

### --no-update-check
Suppresses the automatic update check for this start, even if it is switched on in *Settings → About → Updates*. A manual check is still possible. See [Updates](updates.md).

    paneldeck.exe --no-update-check

### --version
Prints the version number.

    paneldeck.exe --version

### --help, -h, -?
Prints the help (in the language of `--lang` or of the saved settings).

    paneldeck.exe --help > paneldeck-help.txt

### A single folder without an option
Exactly one argument without an option that is an existing folder works like `--open <folder>`; an existing file opens its folder. This is what happens when you drop a folder or a file onto `paneldeck.exe`. It can be combined with other options (e.g. `--profile`), but not with `--open` or `mcp`; a second such argument or a path that does not exist is an error (exit code 2).

    paneldeck.exe "C:\Dev\my-app"

### mcp
Runs the MCP server for AI agents over stdin/stdout and talks to the running Paneldeck. It finds the hub in this order: `--data-dir`/`--profile`, the Paneldeck terminal it was started from, then the data folder lookup below. Only `--data-dir`, `--profile`, `--lang`, `--tools` and `--help` are allowed after `mcp`. The agent interface must be enabled in *Settings → Agents → Access* – see [Agent interface](agent-interface.md).

    claude mcp add paneldeck --scope user -- "C:\Program Files\Paneldeck\paneldeck.exe" mcp
    paneldeck.exe mcp --profile work
    paneldeck.exe mcp --tools core,editor_read

`--tools <list>` (since 3.7.0) shows the agent only part of the tools in `tools/list`: the profiles `full` (default), `core`, `read`, `sessions`, `planning`, `editor` and single tool names, separated by commas (case does not matter). An unknown profile or tool, an empty list or `--tools` without `mcp` is an error (exit code 2). A profile is no security boundary: Paneldeck still accepts every call the level allows – see [Tool profiles](agent-interface.md#tool-profiles).

### tickets
Since 3.12.0 (#554) reads tickets of the running Paneldeck and prints **JSON on stdout** – for scripts and agents without MCP:

    paneldeck.exe tickets search --project <KEY> [--query "<JQL>"] [--filter <name>] [--json]
    paneldeck.exe tickets get <KEY-N> [--history] [--json]
    paneldeck.exe tickets export --project <KEY> [--out <file> [--force]] [--json]

- `search` runs the [query language](agent-interface.md#tools) of `search_tickets` (`--query`) or a saved filter (`--filter`, by name); `get` returns one ticket like `get_ticket`, with `--history` also the first page of its history; `export` returns the whole project (`export_project`); `--out` writes it to a file and never overwrites an existing file unless `--force` is given. `--json` is optional (JSON is the only output).
- It talks to the running instance like `mcp` (same hub lookup, `--data-dir`/`--profile`) and **only calls read tools, so it needs at least the level *Read***: the agent interface must be on, locked projects answer `project_locked`, private tickets stay invisible (`not_found`). It only reads. Control and deceptive characters from ticket texts (also C1 and bidi controls) are printed as `\uXXXX`, so the output cannot drive the terminal.
- On Windows `paneldeck.exe` is a windowed program: an interactive cmd or PowerShell does not wait for it. Redirect or pipe the output (`> file.json`, `| ConvertFrom-Json`) to get the JSON and the exit code reliably.
- Errors go to **stderr** as `Paneldeck: <code>: <message>`, stdout stays empty: no running Paneldeck → `hub_not_running`, agent interface off → `mcp_disabled`, an instance without `export_project` → `not_supported`, an existing `--out` file → `exists`. Exit codes: 0 = ok, 1 = error, 2 = invalid command line. `paneldeck.exe tickets --help` shows the help (English or German).

    paneldeck.exe tickets get PAN-12 --history > PAN-12.json
    paneldeck.exe tickets search --project PAN --query "status != Done ORDER BY priority"

## Data folder lookup
The data folder is chosen in this order (the first match wins):
1. `--data-dir <folder>`
2. the environment variable **`PANELDECK_DATA`**
3. the portable folder `paneldeck-data` next to `paneldeck.exe` (if it can be written – this is also where the installer's per-user installation keeps its data)
4. `%APPDATA%\Paneldeck`
5. the current directory (fallback)

`--profile <name>` then uses the subfolder `profiles\<name>` of that folder. If `--data-dir` or `PANELDECK_DATA` points to a folder that cannot be used, Paneldeck stops with an error instead of falling back.
*Settings → About → Version* and *Settings → Data & backup → Diagnostics* (*Copy diagnostics*) show the data folder, where it comes from (parameter, environment variable, portable, `%APPDATA%`), the profile and the active start options. See [Data folder and backups](data-and-backups.md).

## Profiles and several instances
- Only **one Paneldeck runs per data folder** (instance lock). A second start with the same folder hands over to the running one (and brings its window to the front).
- Profiles and other data folders run **side by side**: each has its own instance, settings, sessions and database.
- Integrations follow the instance: autostart, the context menu and the MCP registration of a profile instance carry its `--profile`/`--data-dir` (see [Windows integration](windows-integration.md) and [Agent interface](agent-interface.md#instances-with-their-own-data-folder-or-profile)).
- A further *window* (Ctrl+click on a tab) is not a new instance: it belongs to the same process and data folder (see [Multiple windows](windows.md)).

## What is handed over to a running instance
If Paneldeck already runs with the same data folder, a new start only hands over **`--open`/`--claude`** or **`--edit`** (or shows the window for `--tray` and a plain start). The options that only affect the start of an instance – **`--lang`, `--backup-dir`, `--no-tray`, `--no-update-check`** – have no effect then, and **`--reset-settings`** fails with an error. Quit Paneldeck first to use them.

## Exit codes
| Code | Meaning |
|---|---|
| `0` | ok (also for `--help` and `--version`) |
| `1` | error, e.g. unusable data folder, `--reset-settings` while running |
| `2` | invalid command line (unknown option, missing value, invalid profile name or language, extra argument) |

## Environment variables
| Variable | Meaning |
|---|---|
| `PANELDECK_DATA` | fixed data folder (step 2 of the lookup) |

Paneldeck sets further variables in its terminals (e.g. for the hooks and the MCP bridge to find their hub); they are internal and may change.
