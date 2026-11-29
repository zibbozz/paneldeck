[← README](../../README.md) · **English** · [Deutsch](../de/terminals.md)

# Terminals and sessions

The **Terminal Hub** is Paneldeck's main area: many terminal sessions in one window, organized in projects and folders, with freely splittable panes.

<p align="center"><img src="../images/app.png" alt="Paneldeck with split terminals, an approval prompt and the sidebar" width="100%"></p>

## Shells and emulation
- Terminals use full emulation (ConPTY): **PowerShell 7, Windows PowerShell, CMD, Git Bash and WSL distributions** (with bash, zsh or fish, see [Shell integration](#shell-integration)).
- Colors, alternate screen, mouse, Unicode, color emoji, CJK and seamless box-drawing characters; **bold and italic** text, underline styles (double, curly, dotted, dashed) and underline colors. A program can ask for a **blinking cursor** (*Settings → Terminal → Behaviour → Blinking cursor*, on by default; only in the focused terminal).
- **Terminal font** (*Settings → Appearance → Fonts & scaling → Terminal font*): Cascadia Mono (built-in, the default), Hack (built-in) or **any installed monospace font**, e.g. a Nerd Font. Paneldeck draws Powerline separators, box-drawing and block characters itself, so they line up without gaps. Missing characters fall back to the Windows system fonts.
- **Bundled console host:** the installer and the portable ZIP include a newer ConPTY from Microsoft (`conpty.dll` and `OpenConsole.exe` next to `paneldeck.exe`). It passes color queries and synchronized output through in the right order, so full-screen programs flicker less. *Settings → Terminal → Behaviour → Use the bundled console host (recommended)* is on by default; when it is off, or the files are missing or fail to start, sessions use the console host built into Windows (a notice appears if this happens repeatedly). The setting applies to new sessions.
- Every shell gets `TERM_PROGRAM=Paneldeck` and `TERM_PROGRAM_VERSION`. Paneldeck answers color queries (OSC 4/10/11/12), size queries (CSI 14t/16t) and XTVERSION – also for sessions in the background – and reports focus changes to programs that ask for them (DECSET 1004). `reset` restores colors that a program changed to the theme.
- **Profiles** (*Settings → Terminal → Profiles*) bundle a shell, a startup command, environment variables and the appearance – e.g. "Production" in red or "Claude in WSL". Projects and folders can preset a profile for new sessions.
- **Environment:** new terminals read the environment variables fresh from Windows, so a variable set with `setx` applies at once. *Settings → Terminal → Shell & environment → Inherit Paneldeck's environment* (off by default) gives them exactly the environment Paneldeck was started with instead. Paneldeck's own variables and those of the profile apply in both cases; internal `PANELDECK_*` variables of a Paneldeck that started this one are never passed on.

### Shell integration
With *Settings → Terminal → Shell & environment → Shell integration* (on by default) Paneldeck learns from the shell where a prompt and a command start and end, the exit code and duration, and the current folder (OSC 133 A/B/C/D, OSC 7 and OSC 9;9). That powers jumping between commands, the file tree, the restart folder, the Claude status and `run_command` for agents. It works for **PowerShell, cmd, bash (Git Bash, WSL), zsh and fish** without changing any of your files:
- **bash** via `PROMPT_COMMAND`/`PS0`.
- **zsh** via a temporary `ZDOTDIR`: its `.zshenv` restores your own `ZDOTDIR` at once (a `ZDOTDIR` from the profile's environment variables, or from `~/.zshenv`, is respected) and loads your `.zshenv`; zsh then reads your `.zprofile`, `.zshrc` and `.zlogin` as usual and Paneldeck adds `precmd`/`preexec` hooks. Oh My Zsh, Powerlevel10k and Starship keep working. `run_command` removes zsh's mark for output without a final line break (`%`), so `printf x` returns exactly `x`.
- **fish** via `fish --init-command` (runs after `config.fish`) with handlers for `fish_prompt`, `fish_preexec` and `fish_postexec`. fish 4 sends its own marks; Paneldeck counts each only once.
- The helper files live in the data folder under `shell-integration` (Linux/macOS: `0700`) and are removed when Paneldeck exits.
- **WSL:** Paneldeck reads the login shell of a distribution (`getent passwd`), its `/etc/shells` and whether WSL can read the helper files, in the background – at start for distributions that are already running, otherwise when the first session starts – and remembers the result until Paneldeck exits (a failed query is repeated after 45 seconds). Paths go to WSL through `WSLENV` with `/p`, so WSL converts them with its own mount settings. The session starts at once; until the shell is known it gets the bash integration, and fish gets its own through `XDG_DATA_DIRS` (the entry removes itself again). zsh gets its `ZDOTDIR` only once the query confirmed that WSL can read the file – otherwise zsh would not find your files – so the very first zsh session of a distribution that was not running yet may start without integration. Shell lists show the result, e.g. **WSL: Ubuntu (zsh)**; if the query fails, the bash integration stays and the entry is marked **(shell unknown)**; another login shell (e.g. nushell) starts without integration, marked **(…, without integration)**.
- **Shell per profile:** for a profile with a WSL shell, *Settings → Terminal → Profiles → Shell in WSL* picks *Automatic* (the login shell) or a shell from the distribution's `/etc/shells`; it then starts as `wsl.exe … -e <shell> -l`. A profile with `wsl.exe -d <distro> -e zsh` (or `fish`) as its own program gets the integration of that shell as well.
- **Nested shells** (ssh, tmux, a sub-shell, a REPL): when, after a command started, further input goes to it and no prompt mark arrives any more, the sidebar shows **without shell integration** and `run_command` waits until the output is quiet and returns `quality: approx` (exit code `null`). *Settings → Terminal → Other machines* has snippets for bash, zsh and fish to paste into the startup file on the other machine; then prompts, command starts and exit codes arrive from there again (the folder is not sent).
- **Quoting:** the Claude start and inserted paths (drag and drop, file tree) are quoted for the shell that really runs in the session – a multi-line system prompt keeps its line breaks in bash and zsh (`$'…'`) and in fish (`'…'\n'…'`); fish gets its own quoting rules (`\'` and `\\` inside `'…'`); with an unknown shell the lines are joined with spaces.
- **`/etc/zshenv`:** zsh reads `/etc/zshenv` (Debian/Ubuntu: `/etc/zsh/zshenv`) before Paneldeck's `.zshenv`. If it sets `ZDOTDIR` **unconditionally**, zsh never reads Paneldeck's file and starts without integration (your configuration loads normally). If it sets `ZDOTDIR` **only when it is not set yet** (e.g. `: ${ZDOTDIR:=$HOME/.config/zsh}`), Paneldeck's `ZDOTDIR` is already set at that point, so the default is skipped; Paneldeck then restores "not set" and zsh reads your files from `$HOME` instead of that folder. In that case put `ZDOTDIR=…` into the profile's environment variables (Paneldeck passes it on as your `ZDOTDIR`).
- Limits: zsh in MSYS2/Git Bash and nushell have no integration.

## Keyboard
- **Kitty keyboard protocol:** programs that switch it on (e.g. Claude Code) get unambiguous keys – Shift+Enter, Ctrl+Backspace, Esc and Alt combinations arrive as `CSI u` sequences. Flags that a crashed program left behind are cleared at the next shell prompt.
- **win32-input-mode** under ConPTY: PowerShell and cmd receive Ctrl+Space, Ctrl+Enter, Ctrl+/, Ctrl+Shift+letter, Esc and the numpad keys as real key events; Ctrl+3 … Ctrl+0 reach the terminal.
- **Ctrl+Backspace** sends `0x08` like Windows Terminal (PowerShell deletes the previous word; in bash it deletes one character). Alt+punctuation (e.g. Alt+. in bash) works; Alt+digit reaches the terminal when there is no session with that number (otherwise it switches to it). Left Ctrl+Alt works as AltGr (e.g. Ctrl+Alt+Q for `@` on German layouts), and IME input (Japanese, Chinese, Korean) is shown at the cursor.
- *Settings → Terminal → Behaviour → Shift+Enter = new line in PowerShell* (off by default): PSReadLine inserts a new line instead of running the command. Programs inside PowerShell that don't use the kitty keyboard protocol then receive a plain Enter.
- **Broadcast** encodes keys separately for every target terminal.

## Links, clipboard and paste
- **Links** in the terminal open only on **Ctrl+click**. Programs can also set links themselves (**OSC 8**, the visible text can differ from the target); the tooltip shows the real target and its host. For these links:
  - `http`/`https` links with a plain host name open directly; every other link – other schemes, a user name in the address (`user@host`), host names with non-ASCII characters – first asks *Open link?* with the full target.
  - Never opened, not even after asking: overlong or disguised targets (control, bidi or invisible characters, also percent-encoded), script schemes, misused Windows protocol handlers (including the Office handlers), `file:` links to anything but a local drive path, and alternate data streams.
  - Network and device paths such as `\\.\GLOBALROOT\…` or `\??\UNC\…` never count as local – neither for links nor for the working folder reported by the shell (OSC 7, OSC 9;9).
  - Executable files and scripts (every type in `PATHEXT`, `.py`, `.pyw`, `.pl`, `.rb`, `.ahk`, `.php`, `.lua` and similar, also e.g. `.settingcontent-ms`, `.library-ms`, `.chm`, `.msc`, and names with trailing dots or spaces) are never started; Explorer only shows them selected in their folder.
- **Copy from programs (OSC 52):** programs can put text on the Windows clipboard – e.g. Claude Code in a WSL or SSH session; a short notice names the session. *Settings → Terminal → Clipboard & paste → Allow programs to copy to the clipboard (OSC 52)* is on by default. It is write-only (programs can never read the clipboard), only the focused session in the foreground window may copy, at most 1 MB and at most once every 0.3 s (larger texts show a notice; a sequence above 2 MiB is cut off and ignored without it), and an empty text never clears the clipboard. Note: an agent with *Control* access can make the focused session copy text, too.
- **Paste:** pasted text is filtered like in Windows Terminal (control characters including ESC and C1 are removed), so hidden Enter sequences cannot slip through. *Settings → Terminal → Clipboard & paste → Warn before pasting multiple lines* (on by default) asks *Paste multiple lines?* when the program does not use bracketed paste – otherwise the shell could run every pasted line as a command right away. *Paste* is enabled after a short delay. Every pane frames pasted text according to its own bracketed-paste mode; with broadcast on, the question also appears when any target pane does not use bracketed paste.

## Notifications, bell and progress
Under *Settings → General → Notifications*:
- **Notifications from programs** (OSC 9, OSC 777; on by default): a program can send a notification; it reaches you only for sessions you are not looking at, through the usual ways (toast, flashing taskbar), and at most a few per minute.
- **Bell:** a bell (BEL) in a session you are not looking at always marks the session in the sidebar; **Toast on bell** (off by default) also shows a toast or notice.
- **Show progress** (on by default): progress reported by programs (OSC 9;4 – normal, error, paused or indeterminate) appears in the sidebar and on the taskbar button.
- Notification texts and session names in toasts are cleaned (control, bidi and invisible characters removed, length limited); toasts always name Paneldeck and the session. Window titles set by programs are cleaned the same way.

## Mouse wheel
- **Plain shell:** the wheel scrolls Paneldeck's scrollback.
- **Programs with mouse support** (e.g. `htop`, `vim` with `mouse=a`, `tmux`, Midnight Commander): Paneldeck reports wheel and clicks to the program in every mouse encoding (SGR, UTF-8 and the normal encoding). The normal encoding can only carry positions up to column/row 94 – ConPTY would garble larger values – so beyond that Paneldeck sends nothing instead of a wrong position; most programs use SGR anyway.
- **Full-screen programs without mouse support** (e.g. `less`, `man`): the wheel sends arrow keys, so the text scrolls – but only if the program allows it (alternate scroll mode, DECSET 1007, on by default). The setting *Settings → Terminal → Behaviour → Mouse wheel in full-screen programs* chooses **Send arrow keys** (default) or **Off**.
- **Shift+wheel** always scrolls Paneldeck's scrollback, even when the program uses the mouse. Full-screen programs have no scrollback, so Shift+wheel does nothing there.
- **After a crashed full-screen program** that did not switch its modes back, the wheel at the shell prompt behaves like in a plain shell again (no arrow keys into the command line, no garbled mouse codes) until you run the next command. This needs shell integration (the shell reports its prompt); without it, the wheel keeps behaving as in the crashed program.

## Starting sessions
- **Ctrl+Shift+T** or *New session …* in the sidebar opens a session; *New Claude session …* (spark button) starts one with Claude Code (see [Claude Code](claude-code.md)). The speech-bubble button starts a **chat with a local model** instead of a terminal (see [Chats with local models](chat.md)).
- On a fresh start Paneldeck opens **no terminal**: the empty Terminal Hub shows a short hint with *New terminal* (and *New Claude session …* in Claude mode) and the shortcuts. Sessions from the previous run are restored as before. See [Multiple windows](windows.md#the-empty-terminal-hub).
- From outside: the Explorer context menu (*Open in Paneldeck* / *Start with Claude in Paneldeck*), `paneldeck.exe --open <folder>`, or a folder dropped onto `paneldeck.exe` (see [Command line](command-line.md) and [Windows integration](windows-integration.md)).

### WSL start folders
A WSL session can start in a folder **inside WSL**:
- The folder field of *New session* has a **Windows path / WSL path** switch. With *WSL path* you pick one of the installed distributions (the default first; templates and Docker Desktop are hidden) and type a Linux path – absolute or `~` – with completion and a check whether the folder exists. *Choose folder* opens in the distribution's home folder, and the choice becomes the Linux path. *Recently used WSL folders* are kept per distribution.
- Default folders of tree folders and projects whose shell is WSL can be Linux paths as well.
- *Open in Paneldeck* in Explorer on a `\\wsl.localhost\<distro>\…` folder opens a WSL session of that distribution in the matching Linux path.
- A WSL session without a start folder starts in the Linux home (`~`). A restored WSL session whose saved folder cannot be used starts in `~` with a note. Folders containing `"` or `\` are rejected.

### Path kinds: Windows, WSL and Git Bash
Wherever you enter, pick, drop, insert or click a path, Paneldeck uses the path kind of the target shell and converts in both directions:
- **Folder fields** – *New session*, session settings, terminal templates, *Start folder* of profiles, the folder of a process, default folders of tree folders and projects and the working folder of a planning project (following the default shell) – are the same field everywhere: for a WSL shell with the *Windows path / WSL path* switch, completion, check and recently used folders; for Git Bash also `/c/x` and `~`; for every shell `~` and `~/x` (the home folder of the target – the Linux home of the distribution, otherwise your Windows user folder). What a typed path stands for is shown small underneath. Folders are stored as you entered them; only a `\wsl.localhost\<distro>\…` path of the session's own distribution becomes the Linux path.
- **Drag & drop and *Insert path*** (file tree, double-click) convert for the terminal: in WSL `C:\x` becomes `/mnt/c/x` (or the mount point set in `/etc/wsl.conf`) and `\wsl.localhost\<distro>\x` becomes `/x`; in Git Bash `C:\x` becomes `/c/x`. A file of another WSL distribution is not inserted – a note says why.
- ***New session here*** in the file tree on a WSL folder starts a WSL session of that distribution, like *Open in Paneldeck* in Explorer.
- **Ctrl+click** on a Linux path in the terminal output (`/home/me/x.rs:12`, `~/notes.md`, `/mnt/c/…`, Git Bash `/c/…`) opens text files in the Paneldeck editor at that line and folders in Explorer. Links set by programs (OSC 8, `file:///home/…`) from a WSL session point to the file in that distribution.
- **cmd.exe** cannot start in a network or WSL folder; such a session starts in your user folder with a note.

## Organization
- **Projects** with their own layout, plus **folders**, groups, colors, tags, filters (`Filter: name or #tag`) and notes. The sidebar shows the sessions as a list or a folder tree; drag & drop moves sessions and folders.
- Folders can have a working folder and **defaults for new sessions** (profile); *Save as template …* stores a group of sessions as a **session template**.
- **Template library** (section *Templates* at the bottom of the sidebar, collapsible, with search from five templates): a **terminal template** is one complete session – name, profile/shell, start folder (also a WSL path), tree folder, colour, tags, notes, Claude on/off with [start options](claude-code.md#start-options), conversation and start prompt. Create one from a session (context menu *Save as terminal template …*) or from scratch (**+**); edit, duplicate or delete it in its context menu. Start it by double-click, by dragging it onto a tree folder (starts there), into the session list (its own folder) or onto a pane (replace or split left/right/top/bottom; Esc cancels the drag), from *Start template here* in a folder's context menu or from the command palette. Repeated starts count up: `API`, `API #2`, `API #3`. Group templates share the library and also keep colour, tags, notes and Claude start options. `bypassPermissions` is never stored in a template; extra folders, allowed tools, an MCP config and `--safe-mode` only apply to templates you start yourself, never to agents – and only after a confirmation that lists them (*Start* / *Start without these options* / *Cancel*); such templates are marked with ⚠.
- **Panes:** split right (**Ctrl+Shift+D**) or below (**Ctrl+Shift+E**), rearrange by drag & drop, minimize a pane (**Ctrl+Shift+W**), or detach a session into its own window (see [Panes and minimizing](#panes-and-minimizing)).
- **Several windows:** **Ctrl+click** on the *Terminal Hub* tab opens a further window with its own sessions (see [Multiple windows](windows.md)).
- **Colors** of sessions, folders, projects and profiles come from the editable color palette (*Settings → Appearance → Color palettes*, see [Language and appearance](#language-and-appearance)).
- On restart Paneldeck restores sessions, projects and layout; the scrollback of each terminal is saved in the data folder (`scrollback/`).
- **Remember sessions** (*Settings → General → Language & startup*, on by default): when it is off, every start is fresh – no terminals, chats, projects or folders from the last run, and chat histories are deleted on exit. Settings, the to-do list and tickets stay. Turning it off asks first and backs up the current state as `state.json.bak-<date>` (only the newest is kept). An update restart still restores the sessions once. While it is off, `state.json` only holds the trimmed state, so after a crash the backup `state.json.bak-<date>` is still there.

## Panes and minimizing
- **Pane header buttons** (left to right): *Link ticket …* (only when ticket links are available), *Split right*, *Split below*, *Open in own window*, **Reload** (see [Reload and session settings](#reload-and-session-settings)), **Minimize pane** and *Close session* (×). A detached window has *Dock back* (×, **Ctrl+Shift+W**) and *Minimize*.
- **Minimize** takes the pane out of the split layout; its neighbour takes the space, and the terminal or chat **keeps running**. This also works for the last pane – the Terminal Hub then shows "All panes are minimized". Minimize is in the pane header, the context menus of the pane and of the session in the sidebar, the command palette (*Minimize pane*) and on **Ctrl+Shift+W**. In a detached window, *Minimize* closes the window without docking the session back.
- **Sidebar:** a **dimmed** name means the session is not in the layout right now; a small **underline marker** means it is minimized. The tooltip says what a click does.
- **Bringing a session back** – click it in the sidebar or use *Switch to:* in the palette:
  - already in the layout → it just gets the focus;
  - empty Terminal Hub → it becomes the only pane;
  - **minimized → it opens alone:** it replaces the layout of the window or project, and the panes that were visible become minimized sessions that keep running. A short notice says how many panes were minimized. The old place in the split is not remembered;
  - only switched away (not minimized) → it replaces the focused pane.
- **Ctrl+Tab** / **Ctrl+Shift+Tab** also reach minimized sessions: a minimized session is shown in the focused pane, and the pane it replaces is minimized.
- Agents choose where a session appears with `placement` (see [Agent interface](agent-interface.md#placement-and-visibility)).
- Minimized sessions stay minimized after a restart. Panes keep a **minimum size** of about 120 × 70 px, also in deep splits and while dragging a divider.

## Reload and session settings
- **Reload** (button in the pane header – also in detached windows –, *Reload …* in the sidebar context menu, *Reload session …* in the palette, optional shortcut *Reload session* without a default) restarts the session's shell, or Claude Code according to the session's options. While a program is running it asks first (*Reload session?*); if the session has background programs, see [Closing sessions](#closing-sessions-and-background-programs). *Restart* of an ended session and *Restart ended sessions* ask first in the same way.
- **Session settings** (*Settings …* in the sidebar context menu, *Session settings …* in the palette) change an existing session: profile, shell, start folder, name, color, tree folder, tags, notes, Claude on/off, the Claude start options (see [Claude Code](claude-code.md#start-options)) and the session's [environment variables](#environment-variables). Changes that only take effect on the next start offer *Reload now?*. For a WSL session the start folder has the same **Windows path / WSL path** switch as *New session*, so Linux paths work here too.

## Environment variables
Every terminal session can have its **own environment variables** (e.g. `API_URL=http://localhost:3000`, `NODE_ENV=development`) – tab **Environment** in *New session*, in the session settings and in the template editor.

![The Environment tab of the session settings with normal, secret, prepended and removed variables](../images/session-env.png)

- **Table:** *Name*, *Value*, *Secret*, *Mode*, *Remove* (and *Path* for WSL), **+ Variable**, up to 100 variables. **Paste KEY=VALUE …** takes over several `KEY=VALUE` lines at once (comments, empty lines and `export ` are ignored; an existing name gets the new value). **Import from .env …** reads a `.env` file once (not linked) and shows a preview with a checkbox per line; names that look like secrets become secret.
- **Secret:** the value is stored **encrypted** (like the process list: Windows DPAPI for your user, on Linux/macOS the keyring or the master password), masked in the table and never typed into a terminal, copied, exported or given to agents. The checkbox is ticked automatically for names containing `TOKEN`, `KEY`, `SECRET`, `PASS`, `PWD` or `AUTH`. Normal values are readable in `state.json`.
- **Order:** profile < template < session – a variable of the same name wins over the profile's (and the template's). On Windows names are case-insensitive.
- **Mode:** *Replace* (default), *Prepend* or *Append* puts the value before or after the inherited value with the platform separator (`;` on Windows, `:` on Linux/macOS) – for `PATH` and other lists. **Remove** removes an inherited variable.
- **Values are literal:** `%VAR%` and `$VAR` are not expanded.
- **Protected names:** `PANELDECK_*` and Paneldeck's internal variables cannot be set by a profile, a template or a session (a profile could overwrite `PANELDECK_SESSION`/`PANELDECK_SESSION_KEY` before 3.2.0). Names that shell integration sets itself (`PROMPT`, `PROMPT_COMMAND`, `PS0`, `ZDOTDIR`, `WSLENV`) get a warning icon: Paneldeck's value wins, `WSLENV` is merged.
- **WSL:** all variables reach WSL via `WSLENV`; *Path* converts a Windows path (`/p`, a list with `;` as `/l`) and is only available with *Replace*. *Prepend*, *Append* and *Remove* act on the Linux values, so Paneldeck types them as a visible command (with a leading space, in the syntax of the detected login shell, fish included) before the start command; without shell integration, for secret values and for values that cannot be typed literally they are left out with a note.
- **Names** must not contain `=`, `:`, `/`, spaces or invisible characters (`:` and `/` would break `WSLENV`).
- **Claude sessions:** Claude Code and every tool it starts see all values, secret ones too. Names that Claude Code evaluates itself (`ANTHROPIC_*`, `CLAUDE_CODE_*`) get a warning.
- **Running session:** after saving changed variables of a running session, Paneldeck asks **Restart / Set now / Later**. *Set now* first clears the input line (Ctrl+U in bash/zsh/fish, Esc in PowerShell and cmd) and then types the normal values into the shell as a visible command with a leading space (PowerShell `$env:NAME = '…'`, cmd `set "NAME=…"`, bash/zsh `export NAME='…'`, fish `set -gx NAME '…'`, also in WSL) – only for a shell with shell integration that is waiting at its prompt; otherwise the button is greyed out with the reason. *Prepend*/*Append* checks whether the variable exists (cmd `if defined`, conditionals in PowerShell/fish, `${NAME:+…}` in bash/zsh); in Git Bash they only apply after a restart (Windows paths in a `:` list). Secret values, deleted rows and changed *Prepend*/*Append* variables only apply after a restart. The orange dot compares with what the running shell has (taken at its start plus what *Set now* typed).
- **Pane header:** `$ n` shows how many variables the session has; the tooltip lists them (normal values with their value, secret ones as ••••). An **orange dot** means a change only applies after a restart.
- **Split and duplicate** copy the variables (independent afterwards). The sidebar context menu *Environment variables* has *Edit …*, *Copy variables* / *Paste variables* (between sessions; secret values stay inside Paneldeck and never reach the clipboard) and **Copy as .env** (secret values empty; *Prepend*/*Append* is written as a comment line `# paneldeck: prepend` / `# paneldeck: append` before the variable, which *Paste KEY=VALUE …* and the import read back – other `.env` tools ignore it).
- **Templates:** a session copies the template's variables when it starts. *Save as terminal template …* takes the session's secret values only when you tick *Include the session's secret values*; a group template keeps only their names. Encrypted values only work for your user on this computer – on another one they must be entered again.
- **Locked restore:** if a secret value cannot be decrypted at start (Linux/macOS: master password not entered yet), the session waits: *Secret variables locked – unlock and start*. If decrypting is impossible (another user or computer), *Edit variables …* opens the tab to enter the values again.
- Chats and the [process list](processes.md) do not get these variables; agents only see names and flags (see [Agent interface](agent-interface.md#environment-variables)).

## Closing sessions and background programs
- **Close** a session with the × in the pane header, the context menus or a **middle-click** on the session in the sidebar (with the same confirmation as the close button, if *Settings → General → Window & tray → Confirm close* is on).
- **Delete folders:** the trash button on a folder in the sidebar (appears on hover) closes all its sessions – including subfolders, minimized sessions and chats; the confirmation lists them and enables the button after 3 seconds – and then deletes the folder with its subfolders. A completely empty folder (no sessions in any window, no subfolders) is deleted at once. Sessions of the folder in other windows move to the parent folder. The folder context menu also has *Delete folder with its sessions …* (the same) and *Delete folder (content stays) …*: its sessions and subfolders move up one level, its defaults (working folder, profile) pass to subfolders without their own, and a name that already exists there gets a free name such as `c (2)`. Deleting a project or a template asks in the same way.
- **Close all sessions at once:** a button right of the filter field (all sessions of all projects and windows), *Close all sessions of the project …* in the project context menu, the command palette and an optional shortcut *Close all sessions* (no default). The confirmation lists what will end and enables *Close all* after 3 seconds. Git worktrees and branches are kept.
- **Background programs (Job Objects):** every terminal's shell runs in its own Windows Job Object, so programs started from a session stay part of it, even when started detached (`Start-Process`, `cmd /c start`, a double fork). This includes long-lived apps such as `code .`, a browser or `wt`. When you close or reload a session, close a window or quit Paneldeck and such programs are still running, the confirmation lists them – name, PID and window title, programs with an open window marked – and offers **Keep running** or **End all** (when reloading: *Reload, keep running* / *Reload and end all*; for a window: *Close, keep running* / *Close and end all*). **"End all" terminates them immediately, without saving** – better save and close programs with an open window yourself first. It is enabled after 3 seconds, also when quitting. Programs inside a session cannot break away from its job (`CREATE_BREAKAWAY_FROM_JOB` fails); this is intended.
  - Listed are programs with a window and everything the shell itself started. Helper processes with a hidden console that belong to a program still running in the foreground (e.g. the MCP servers and tool calls of Claude Code) are not counted – so windowless background tasks of a running program are not listed while it runs. About 6 seconds after closing, reloading or restarting, Paneldeck checks the old session again: if such processes are still running, a notification names them and offers *End all*.
  - Closing a session with a **Git worktree** also lists its background programs; the worktree question has an *End background processes* check box.
- **Agent chain:** sessions that agents created are marked; their context menu has *Reset agent chain* and the tooltip names the chain (see [Agent interface](agent-interface.md#security)).

## Convenience
- **Command palette** (**Ctrl+Shift+P**): all commands, sessions and – in expert mode – tickets.
- **Search** in the scrollback (**Ctrl+Shift+F**) and across all sessions (**Ctrl+Shift+G**); jump between commands (**Ctrl+Shift+Up/Down**, needs shell integration).
- **Prompt library**, **prompt composer** (**Ctrl+Shift+M**) and a **queue** per session (**Ctrl+Shift+Q**).
- **Broadcast** (**Ctrl+Shift+B**): type into all visible panes at once.
- **File tree** (**Ctrl+Shift+O**): its root is always the working folder set for the session (a Linux folder of a WSL session via `\\wsl.localhost`), also when the shell or Claude changes into a subfolder; the shell's current folder is expanded and highlighted, and a note shows where the shell is when it is outside the root. Network and WSL folders are read in the background. **Changes** with diff, stage and commit (**Ctrl+Shift+H**), git info in the header. Reading changes never runs commands from a repository's own Git configuration (external diff, textconv, filters – except the standard Git LFS filter) and does not look into submodule working trees; a changed submodule commit still shows.
- Drag & drop of files, images from the clipboard (stored in the data folder for 14 days), clickable links (Ctrl+click, see [Links, clipboard and paste](#links-clipboard-and-paste)).
- Tray icon, transparency, themes (JSON, see [Data folder](data-and-backups.md)), smooth animations.

## Keyboard shortcuts
All shortcuts can be changed under *Settings → Shortcuts*.

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+T` | New session |
| `Ctrl+Shift+D` / `Ctrl+Shift+E` | Split pane right / below |
| `Ctrl+Shift+W` | Minimize pane (in a detached window: dock back) |
| `Ctrl+Shift+R` | Rename session |
| `Ctrl+Shift+P` | Commands (palette) |
| `Ctrl+Shift+F` | Search scrollback |
| `Ctrl+Shift+G` | Search all sessions |
| `Ctrl+Shift+B` | Toggle broadcast |
| `Ctrl+Shift+N` | Notes |
| `Ctrl+Shift+O` | File tree |
| `Ctrl+Shift+K` | CLAUDE.md / Claude files |
| `Ctrl+Shift+H` | Changes (diff) |
| `Ctrl+Shift+Q` | Session queue |
| `Ctrl+Shift+M` | Prompt composer |
| `Ctrl+Shift+Up` / `Ctrl+Shift+Down` | Jump to previous / next command |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous session (also minimized ones) |
| `Ctrl+1` / `Ctrl+2` (also `Alt+Shift+1` / `Alt+Shift+2`) | *Terminal Hub* / *Todo list* tab |
| `Alt+Shift+3` / `Alt+Shift+4` | *Editor* / *Time* tab |
| `Ctrl`+click on a title bar tab | Open the tab in a new window |
| (none) | *Reload session*, *Close all sessions* – assign a key under *Settings → Shortcuts* |
| `Ctrl+Shift+1`…`9` (fixed) | Switch to project 1–9 |
| `Alt+1`…`9` (fixed) | Session 1–9 of the current project |
| `Ctrl+Alt+arrows` (fixed) | Focus the neighbouring pane |
| `Ctrl+Alt+S` (fixed) | Open the settings (in every tab and window; if they are open, bring them to the front) |

Modifiers must match exactly (`Ctrl+Shift+1` is not `Ctrl+1`). `Ctrl+Alt+S` cannot be assigned to another action (recording it is refused; an old saved binding is ignored). Ctrl+Alt is AltGr on Windows: if the key types a character on your layout (e.g. "ś" on Polish), the character is typed and the settings stay closed. The fixed shortcuts are only used when their target exists; otherwise the key goes to the terminal. Custom shortcuts need Ctrl or Alt (F keys also work alone); while recording, Esc cancels. *Settings*, the update button and the MCP status are in the window header, right of the tabs. Dialog windows can be moved by their title bar, modal dialogs by the slim strip at the top; they open centred and stay inside the window.

The shortcuts of the to-do list are listed in [Todo list and tickets](todo-and-tickets.md#keyboard-shortcuts).

## Language and appearance
- English or German: *Settings → General → Language & startup → Language* (default: English). `--lang en|de` switches the language for one start only (see [Command line](command-line.md#--lang-ende)).
- Themes, terminal font, font size and transparency: *Settings → Appearance* (pages *Theme*, *Fonts & scaling*, *Transparency & animation*); custom themes are JSON files in `themes/` in the data folder (an example is included). Since 2.6.0 the built-in **theme editor** changes terminal and interface colours, generates themes from a few colours and checks them – see [Themes and the theme editor](themes.md).
- **Color palette** (*Settings → Appearance → Color palettes*): by default one shared palette for the Terminal Hub (session, folder, project and profile colors), the tags of the to-do list and expert mode (projects, types, statuses, dropdown values, charts) – or, with *Separate palette per area*, one per area (both are kept when you switch). Add colors (color wheel or hex), give them an optional name (shown in the tooltip, e.g. "Cool blue (#2288FF)"), drag to reorder and delete them; deleting offers *Undo* for a few seconds. *Restore defaults* re-adds deleted default colors. An area's own palette starts with that area's previous colors; *Copy from shared palette* replaces it with a copy of the shared one (can be undone). Every color picker also offers *Custom color …* for a one-off color that is not added to the palette. Existing items keep their color.
