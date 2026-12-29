[← README](../../README.md) · **English** · [Deutsch](../de/windows.md)

# Multiple windows and the empty Terminal Hub

## Opening a tab in a new window
**Ctrl+click** on a tab in the title bar (*Terminal Hub* or *Todo list*) does not switch the tab but opens a **new window** showing that tab. The tab tooltips say so ("Ctrl+click: open in a new window").

- A new window opens slightly offset, with the same size, its own title bar and its [number](#window-numbers) in the title ("#2 · Paneldeck"; with a focused session "#2 · <session> – Paneldeck"). It can be moved, maximized, resized and minimized like the main window (the Windows 11 Snap Layouts menu is only available on the main window).
- All windows run in the **same process**: they use the same data folder and profile and share settings, database, tray, agent interface and backups. A further window is not a new instance (unlike a [profile](command-line.md#profiles-and-several-instances)).
- A **Terminal Hub window has its own sessions**: its own sidebar, layout, active project and tab. A new Terminal Hub window starts **empty**; sessions you create or split there appear only in that window. Moving sessions between windows is not possible in 2.1.0.
- A **To-do list window** shows the same data as the main window: a card or ticket created or changed in one window appears in the others right away.
- Each window keeps its own view: tab, scroll positions, text fields, open dialogs and accent color do not bleed into other windows; an *Undo* toast acts in its own window.

## Window numbers
*(Since 3.12.1.)* Every Paneldeck window has a number. The main window is always **1**, further windows count from **2**.

- **In the title:** while more than one window is open, the title bar, the taskbar and Alt+Tab show the number in front of the title – `#1 · …` for the main window, `#2 · …` for the next one. When the last further window closes, the number disappears. Detached terminals and the settings window have none.
- **A new window gets the smallest free number.** If you close window 2 while window 3 is open, the next new window is 2 again. Open windows keep their number, also after a restart.
- **For agents** the same number is the `window_id` ("open this in window 2") – see [Agents](#agents).

## Where files and tickets open
*(Since 3.12.1.)* All windows share the same editor and the same to-do list; only the tab belongs to each window. The order below decides which window shows what you click. It applies to:

- **files in a terminal** that open in the [editor](editor.md) with Ctrl+click: paths in Linux spelling in Git Bash and WSL sessions (`/c/work/a.txt`, `~/a.txt`, `src/main.rs:12`). In PowerShell and cmd only `~/…` and `/mnt/c/…` count as such; Windows paths (`C:\…`) and relative paths there still open in the default program, and so do all paths on Linux and macOS;
- **tickets**: the ticket chip of a session (sidebar and pane header) and ticket results in the command palette.

The order:

1. The window you clicked in already shows the matching tab (editor or to-do list): it opens right there.
2. Another window shows it: the one you **used last** comes to the front – also when it is minimized – and gets the keyboard. The window you clicked in stays as it is, so your terminal remains visible.
3. No window shows it: the window you clicked in switches its tab, as before.

`paneldeck --edit <file>` and *Open in Paneldeck* in Explorer have no clicked window; they follow the same order starting from the main window. A click in a [detached](terminals.md) terminal starts from the window the session belongs to.

## Working across windows
- The command palette and links find sessions of every window: picking a session of window 2 in the main window brings window 2 to the front with that session. The same goes for a ticket's terminal chip.
- A session detached from window 2 returns to window 2 when its detached window is closed.
- Notices of a session (finished, approval needed) appear in the session's own window, and the taskbar button of that window flashes.
- With *Close → tray*, the main window can go to the tray while the other windows stay open and keep updating.

## Closing and restoring
- Closing a further window **always asks first** ("Close window?") when sessions are still running in it, when one of its sessions is detached or when a session has a Git worktree – even if *Confirm close* is switched off, because a whole window ends many sessions at once:
  - it says how many sessions are still running; they end when you click **Close window**;
  - **detached sessions** stay open in their own windows and move to the main window;
  - **sessions with a Git worktree** are never closed silently: each has a **Close …** button that opens the usual worktree question (keep, remove or merge the worktree). *Close window* stays disabled until they are closed.

  - **background programs** that sessions of the window started and that would keep running (e.g. an editor or a browser, see [Closing sessions and background programs](terminals.md#closing-sessions-and-background-programs)) are listed; the buttons are then *Close, keep running* and *Close and end all* (enabled after 3 seconds; ends them immediately, without saving).

  *Cancel* (or `Esc`) keeps the window. A window without sessions (or with only ended sessions) closes without asking.
- **Closing the main window closes all windows** (with *Close → tray* it goes to the tray instead).
- When Paneldeck quits with further windows open, the next start restores them at their position and size, with their sessions. A window whose saved position is no longer on any monitor is moved onto a visible one. Restored windows don't take the focus from the main window, and when Paneldeck starts in the tray (`--tray`, *Start with Windows*) they stay hidden until the main window is shown.
- The windows are stored in `state.json` (field `extra_windows`, and `window` per session; there the main window is 0 and further windows count from 1). An older Paneldeck (2.0.0) can still read this file and shows all sessions in the main window.

## Agents
An agent stays in the window it runs in: sessions it creates and files it shows appear there. For a chat with a local model that is the window you last used that shows the chat; agents outside Paneldeck use window 1. Only when you name another window ("start the server in window 2") does the agent pass its number as `window_id` to `create_session` or `editor_open`; `list_windows` tells it which windows are open. A number that does not exist returns `window_not_found`, and nothing is created or opened. Agents never take the keyboard and never bring a window to the front; the window never changes the project or the rights of a session.

`list_sessions` reports the window of each session twice: `window_id` is the number in the title (1 = main window), `window` the older field that counts from 0 (0 = main window). `focus_session` shows a session in its own window. A `screenshot` of a session in another window returns `not_visible` with an explanation. See [Agent interface](agent-interface.md).

## The empty Terminal Hub
Paneldeck **always starts without an open terminal** when there is nothing to restore (first start, or all sessions were closed). Instead, the empty Terminal Hub shows a centered hint with **New terminal** (and **New Claude session …** in Claude mode) and the shortcuts for the palette, a new session and splitting – in your language and with your own key bindings.

- Sessions of the previous run are restored as before; no extra terminal is opened.
- Closing the last terminal brings the empty hub back.
- A new Terminal Hub window (Ctrl+click) starts empty as well.
- If the active project of a window has no sessions, the hint says so.
