#!/usr/bin/env python3
"""Click test on macOS (#415): drives a copy of Paneldeck with real keystrokes (AppleScript / System Events) and checks the
result through the agent interface (`paneldeck mcp`). It takes keyboard focus while it runs – only start it after
announcing it and with the user's go (CLAUDE.md "UI-Tests – Regeln"); the user must not touch mouse or keyboard.

Usage:  python3 tools/clicktest-macos.py <paneldeck program> [--out <folder for screenshots>] [--no-shots] [--keep]

Needs: macOS, and the app that runs this script (Terminal, iTerm2, …) allowed under *System Settings → Privacy & Security
→ Accessibility* (System Events sends the keys) and *Screen Recording* (screenshots of the test window). The instance runs from a copy of the program with its own data folder,
a fake HOME and a fake `claude` in PATH (never the real ~/.claude); one instance at a time (lock /tmp/paneldeck-ui-lock);
it is ended afterwards. The clipboard is saved and restored (text only).

Also checked (CLAUDE.md "macOS-Regeln" 3): app menu titles, ⌘, opens the settings, ⌃⌘F full screen, a Dock click restores the minimized
window, ⌘Q asks while a program runs and quits otherwise; "Start Claude here" from Finder asks first.

Checked (Cmd instead of Ctrl, CLAUDE.md "macOS-Regeln" 1): ⇧⌘T new session, typing with Option characters (`@`, `|`, `~`
on German keyboards), ⌘C without selection does not interrupt, Ctrl+C interrupts, ⌘V pastes, other Cmd keys never reach
the shell, Ctrl+Tab next session, editor ⌘N/⌥⌫/⌘Z/⌘←, ⌥⇧4/⌥⇧1 tab switch. Screenshots (look at them): command palette
(shortcuts with ⌘ symbols), editor find with replace (⌥⌘F), Settings → Shortcuts.
"""
import argparse
import json
import os
import plistlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("--out", default=None, help="folder for screenshots (default: a new temp folder)")
ap.add_argument("--keep", action="store_true", help="keep the work folder (data, logs)")
ap.add_argument("--no-shots", action="store_true", help="no screenshots (without the Screen Recording right)")
args = ap.parse_args()
if sys.platform != "darwin":
    sys.exit("clicktest-macos.py runs on macOS only")

SRC = os.path.abspath(args.exe)
WORK = tempfile.mkdtemp(prefix="pd-click-")
OUT = os.path.abspath(args.out) if args.out else tempfile.mkdtemp(prefix="pd-click-shots-")
os.makedirs(OUT, exist_ok=True)
HOME, DATA, PROJ, FAKEBIN, APP = (os.path.join(WORK, d) for d in ("home", "data", "proj", "fakebin", "app"))
for d in (HOME, DATA, PROJ, FAKEBIN, APP):
    os.makedirs(d)
EXE = os.path.join(APP, "paneldeck")
shutil.copy2(SRC, EXE)
with open(os.path.join(FAKEBIN, "claude"), "w") as f:
    f.write("#!/bin/sh\necho \"fake-claude $*\" >> \"%s/calls.txt\"\n" % FAKEBIN)
os.chmod(os.path.join(FAKEBIN, "claude"), 0o755)
# A program that outlives its session (for the quit question): Apple's own binaries hide their environment from
# Paneldeck on macOS 27, so the job tag would not be found – an ad-hoc signed copy of `sleep` is an ordinary program.
SLEEPER = os.path.join(PROJ, "pd-sleeper")
shutil.copyfile("/bin/sleep", SLEEPER)
os.chmod(SLEEPER, 0o755)
subprocess.run(["codesign", "-f", "-s", "-", SLEEPER], capture_output=True)
ENV = {k: v for k, v in os.environ.items() if not k.startswith("PANELDECK_") and not k.startswith("CLAUDE")}
# An empty ~/.zshrc: without one zsh starts its new-user wizard, which would eat the keystrokes.
open(os.path.join(HOME, ".zshrc"), "w").close()
ENV.update(HOME=HOME, PATH=FAKEBIN + ":/usr/bin:/bin:/usr/sbin:/sbin", SHELL="/bin/zsh")

LOCK = "/tmp/paneldeck-ui-lock"
passed = failed = 0


def check(name, ok, detail=""):
    global passed, failed
    if ok:
        passed += 1
        print("  ok    " + name)
    else:
        failed += 1
        print("  FAIL  %s  %s" % (name, str(detail)[:600]))


def lock():
    while True:
        try:
            os.mkdir(LOCK)
            return
        except FileExistsError:
            if time.time() - os.stat(LOCK).st_mtime > 600:
                os.rmdir(LOCK)  # orphaned (older than 10 minutes)
                continue
            print("waiting for the UI lock …")
            time.sleep(5)


def osa(script):
    r = subprocess.run(["osascript", "-e", script], capture_output=True, text=True)
    return r.returncode == 0, (r.stdout + r.stderr).strip()


def screen_locked():
    """Locked screen: windows get no keys and System Events sees no windows – every check would fail for that reason."""
    r = subprocess.run(["ioreg", "-n", "Root", "-d1", "-a"], capture_output=True)
    try:
        users = plistlib.loads(r.stdout).get("IOConsoleUsers", [])
    except Exception:
        return False
    return any(u.get("CGSSessionScreenIsLocked") for u in users)


def end_sleeper():
    """The sleeper may be started with another spelling of its path: find it by its program file, not by the command line."""
    r = subprocess.run(["lsof", "-t", SLEEPER], capture_output=True, text=True)
    for pid in r.stdout.split():
        subprocess.run(["kill", pid])


if screen_locked():
    shutil.rmtree(WORK, ignore_errors=True)
    sys.exit("The screen is locked – unlock the Mac, then run the click test again.")

hub = None


def send(event):
    """Send one key event, but only to the test instance: a key sent after it has ended, or while another app is in
    front, would land there (Esc once cancelled the command that ran this script; ⌘Q would quit the terminal). The
    check and the key are one script, so nothing can come between them."""
    if hub is None or hub.poll() is not None:
        raise SystemExit("Stopped: the test instance has ended, no more keys are sent.")
    pid = hub.pid
    for _ in range(4):
        ok, out = osa(
            'tell application "System Events"\n'
            'if (count of (processes whose unix id is %d)) is 0 then return "gone"\n'
            'if unix id of (first process whose frontmost is true) is not %d then\n'
            'set frontmost of (first process whose unix id is %d) to true\n'
            'delay 0.25\n'
            'end if\n'
            'if unix id of (first process whose frontmost is true) is not %d then return "behind"\n'
            '%s\n'
            'return "sent"\n'
            'end tell' % (pid, pid, pid, pid, event))
        if ok and out == "sent":
            time.sleep(0.2)
            return
        if not ok and hub.poll() is None:
            raise SystemExit("System Events refused the key – allow this terminal app under Accessibility.\n" + out)
        if hub.poll() is not None:
            break
        time.sleep(0.5)
    raise SystemExit("Stopped: the test instance is not in front (%s), no more keys are sent." % out)


def mods(m):
    names = {"cmd": "command down", "shift": "shift down", "opt": "option down", "ctrl": "control down"}
    return " using {%s}" % ", ".join(names[x] for x in m) if m else ""


def keystroke(text, *m):
    send('keystroke %s%s' % (json.dumps(text), mods(m)))


def type_text(text):
    """Type like a person (one key per ~50 ms). All keys of a burst in one frame are not what users do, and a burst with
    a dead key (~ is Option+N on German keyboards) makes macOS stop delivering keys to the window (known limit, #415)."""
    for ch in text:
        keystroke(ch)
        time.sleep(0.05)


KEYCODES = {"return": 36, "tab": 48, "delete": 51, "escape": 53, "left": 123, "right": 124, "down": 125, "up": 126}


def key(name, *m):
    send('key code %d%s' % (KEYCODES[name], mods(m)))


class Bridge:
    def __init__(self):
        self.p = subprocess.Popen([EXE, "mcp", "--data-dir", DATA], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=ENV, text=True)
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "clicktest", "version": "1"}})
        self.p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        self.p.stdin.flush()

    def rpc(self, method, params=None):
        self.n += 1
        m = {"jsonrpc": "2.0", "id": self.n, "method": method}
        if params is not None:
            m["params"] = params
        self.p.stdin.write(json.dumps(m) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        return json.loads(line) if line else None

    def call(self, name, a=None):
        r = self.rpc("tools/call", {"name": name, "arguments": a or {}})
        return ((r or {}).get("result") or {})

    def tool(self, name, a=None):
        res = self.call(name, a)
        text = next((c.get("text", "") for c in res.get("content", []) if c.get("type") == "text"), "")
        try:
            return json.loads(text) if not res.get("isError") else {"error": text}
        except ValueError:
            return {"error": text}

    def shot(self, name):
        """Picture of the test window via `screencapture` (the MCP screenshot refuses while a dialog such as the
        palette is open). Needs *Screen Recording* for this terminal app (else use --no-shots)."""
        if args.no_shots:
            return
        ok, out = osa('tell application "System Events" to tell (first process whose unix id is %d) to get {position, size} of window 1' % hub.pid)
        try:
            x, y, w, h = (int(v) for v in out.replace(" ", "").split(","))
        except ValueError:
            print("  shot  %s failed: %s" % (name, out))
            return
        path = os.path.join(OUT, name + ".png")
        r = subprocess.run(["screencapture", "-x", "-R%d,%d,%d,%d" % (x, y, w, h), path], capture_output=True, text=True)
        print("  shot  " + (path if r.returncode == 0 else "%s failed: %s" % (name, r.stderr.strip())))

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(3)
        except Exception:
            self.p.kill()


def sessions(b):
    r = b.tool("list_sessions")
    return r.get("sessions", []), r.get("focused")


def term(b, sid, lines=60):
    return b.tool("read_terminal", {"session": sid, "lines": lines}).get("text", "")


def wait_for(fn, secs=6.0):
    end = time.time() + secs
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(0.3)
    return fn()


def editor_text(b):
    docs = b.tool("editor_list").get("docs", [])
    active = next((d for d in docs if d.get("active")), docs[0] if docs else None)
    if not active:
        return None
    return b.tool("editor_read", {"doc": active["id"]}).get("text")


def stop(*_):
    raise SystemExit("Stopped by a signal.")


for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
    signal.signal(sig, stop)  # so that `finally` ends the instance and restores the clipboard

clip = subprocess.run(["pbpaste"], capture_output=True).stdout
lock()
log = open(os.path.join(WORK, "hub.log"), "a")
try:
    # A first short start creates the database: settings without one bring the dialog "Data could not be loaded", which
    # would take the first keys.
    hub = subprocess.Popen([EXE, "--data-dir", DATA, "--no-update-check", "--no-tray"], cwd=PROJ, env=ENV, stdout=log, stderr=log)
    wait_for(lambda: os.path.exists(os.path.join(DATA, "paneldeck.db")) and os.path.exists(os.path.join(DATA, "ipc.json")), 30)
    time.sleep(1.5)
    hub.terminate()
    hub.wait(5)
    if os.path.exists(os.path.join(DATA, "ipc.json")):
        os.remove(os.path.join(DATA, "ipc.json"))
    with open(os.path.join(DATA, "settings.json"), "w") as f:
        json.dump({"mcp_level": "Control", "update_auto_check": False, "language": "En"}, f)
    # The tutorial card would be open at the first start; answered "never" it stays closed.
    with open(os.path.join(DATA, "tutorial.json"), "w") as f:
        json.dump({"version": 1, "card": "never"}, f)
    hub = subprocess.Popen([EXE, "--data-dir", DATA, "--no-update-check", "--no-tray"], cwd=PROJ, env=ENV, stdout=log, stderr=log)
    ipc = os.path.join(DATA, "ipc.json")
    wait_for(lambda: os.path.exists(ipc), 30)
    time.sleep(2.5)
    if not os.path.exists(ipc):
        raise SystemExit("hub did not start:\n" + open(os.path.join(WORK, "hub.log")).read()[-2000:])
    b = Bridge()
    b.shot("00-start")

    print("== Terminal")
    ss, focused = sessions(b)
    if not ss:
        r = b.tool("create_session", {"shell": "zsh", "cwd": PROJ, "name": "click"})
        b.tool("focus_session", {"session": r.get("id")})
        time.sleep(2)
        ss, focused = sessions(b)
    n0 = len(ss)
    keystroke("t", "cmd", "shift")
    ss = wait_for(lambda: (lambda s: s if len(s) > n0 else None)(sessions(b)[0]), 6) or sessions(b)[0]
    check("⇧⌘T opens a new session", len(ss) == n0 + 1, "%d → %d" % (n0, len(ss)))
    _, sid = sessions(b)
    wait_for(lambda: "%" in term(b, sid), 8)  # first prompt of zsh with shell integration
    time.sleep(0.5)

    type_text("echo pd-$((6*7)) \"a@b|c~d\"")
    key("return")
    got = wait_for(lambda: "pd-42 a@b|c~d" in term(b, sid))
    check("typing incl. Option characters (@ | ~) reaches the shell as text", got, term(b, sid)[-400:])

    type_text("sleep 2; echo alive-$((2+3))")
    key("return")
    time.sleep(0.4)
    keystroke("c", "cmd")
    check("⌘C without selection does not interrupt", wait_for(lambda: "alive-5" in term(b, sid), 6), term(b, sid)[-400:])

    type_text("sleep 20; echo late-$((3+4))")
    key("return")
    time.sleep(0.8)
    keystroke("c", "ctrl")
    time.sleep(0.8)
    type_text("echo after-$((4+5))")
    key("return")
    got = wait_for(lambda: "after-9" in term(b, sid), 6)
    check("Ctrl+C interrupts the program", got and "late-7" not in term(b, sid), term(b, sid)[-400:])

    subprocess.run(["pbcopy"], input=b"echo pasted-$((5+6))")
    keystroke("v", "cmd")
    time.sleep(0.4)
    key("return")
    check("⌘V pastes", wait_for(lambda: "pasted-11" in term(b, sid)), term(b, sid)[-400:])

    keystroke("j", "cmd")  # not bound: must not reach the shell as "j"
    type_text("echo cmdj-$((1+2))")
    key("return")
    t = wait_for(lambda: (lambda s: s if "cmdj-3" in s else None)(term(b, sid))) or term(b, sid)
    check("other Cmd keys never reach the program", "jecho cmdj" not in t and "cmdj-3" in t, t[-400:])

    if len(ss) >= 2:
        _, f0 = sessions(b)
        key("tab", "ctrl")
        check("Ctrl+Tab switches to the next session", wait_for(lambda: sessions(b)[1] != f0, 4), f0)

    print("== Command palette")
    keystroke("p", "cmd", "shift")
    time.sleep(1.0)
    b.shot("10-palette")
    key("escape")

    print("== Editor")
    keystroke("4", "opt", "shift")
    time.sleep(1.0)
    keystroke("n", "cmd")
    time.sleep(1.0)
    check("⌥⇧4 + ⌘N open a new editor document", wait_for(lambda: editor_text(b) is not None, 4), b.tool("editor_list"))
    type_text("one two")
    check("typing in the editor", wait_for(lambda: editor_text(b) == "one two", 4), repr(editor_text(b)))
    key("delete", "opt")
    check("⌥⌫ deletes a word", wait_for(lambda: editor_text(b) == "one ", 4), repr(editor_text(b)))
    keystroke("z", "cmd")
    check("⌘Z undoes", wait_for(lambda: editor_text(b) == "one two", 4), repr(editor_text(b)))
    key("left", "cmd")
    keystroke("X")
    check("⌘← jumps to the line start", wait_for(lambda: editor_text(b) == "Xone two", 4), repr(editor_text(b)))
    key("left", "opt")
    key("right", "opt")
    keystroke("Y")
    check("⌥←/⌥→ move by word", wait_for(lambda: (editor_text(b) or "").startswith("XoneY"), 4), repr(editor_text(b)))
    keystroke("f", "cmd", "opt")
    time.sleep(0.8)
    b.shot("20-editor-replace")
    key("escape")
    keystroke("1", "opt", "shift")
    time.sleep(0.8)

    print("== Settings → Shortcuts")
    keystroke("p", "cmd", "shift")
    time.sleep(0.6)
    type_text("Shortcuts")
    time.sleep(0.6)
    key("return")
    time.sleep(1.2)
    b.shot("30-settings-shortcuts")
    key("escape")

    print("== App menu, Dock, Cmd+Q")
    proc = '(first process whose unix id is %d)' % hub.pid
    ok, names = osa('tell application "System Events" to tell %s to get name of every menu item of menu 1 of menu bar item 2 of menu bar 1' % proc)
    check("app menu has Paneldeck titles and Settings …", ok and all(n in names for n in ("About Paneldeck", "Settings …", "Hide Paneldeck", "Quit Paneldeck")), names)
    # The settings are a window of their own ("Paneldeck – Settings"): seen through the window list, not the screenshot.
    windows = lambda: osa('tell application "System Events" to tell %s to get name of every window' % proc)[1]
    has_settings = lambda: "Settings" in windows()
    for _ in range(2):  # left open by the palette step?
        if has_settings():
            key("escape")
            time.sleep(0.6)
    before = has_settings()
    keystroke(",", "cmd")
    opened = wait_for(has_settings, 3)
    time.sleep(0.8)  # the new window gets the keyboard
    key("escape")
    closed = wait_for(lambda: not has_settings(), 3)
    check("⌘, opens the settings (Esc closes them)", not before and opened and closed, (before, opened, closed, windows()))
    full = lambda: osa('tell application "System Events" to tell %s to get value of attribute "AXFullScreen" of window 1' % proc)[1]
    keystroke("f", "cmd", "ctrl")
    entered = wait_for(lambda: full() == "true", 5)
    time.sleep(1.5)  # animation
    b.shot("40-full-screen")
    keystroke("f", "cmd", "ctrl")
    left = wait_for(lambda: full() == "false", 5)
    time.sleep(1.5)
    check("⌃⌘F switches full screen on and off", entered and left, (entered, left, full()))
    main = '(first window whose name ends with "Paneldeck")'  # "<session> – Paneldeck"
    osa('tell application "System Events" to tell %s to set value of attribute "AXMinimized" of %s to true' % (proc, main))
    time.sleep(1.2)
    _, mini = osa('tell application "System Events" to tell %s to get value of attribute "AXMinimized" of %s' % (proc, main))
    ok, out = osa('tell application "System Events" to tell process "Dock" to click UI element "paneldeck" of list 1')
    time.sleep(1.5)
    _, after = osa('tell application "System Events" to tell %s to get value of attribute "AXMinimized" of %s' % (proc, main))
    check("a click on the Dock icon brings the minimized window back", mini == "true" and after == "false", (mini, out, after))

    # "Start Claude here" from Finder: the Quick Action runs detached from everything Paneldeck knows, so Paneldeck asks.
    # Neither Enter nor Esc may start Claude, and the keys must not reach the terminal behind the question.
    calls = os.path.join(FAKEBIN, "calls.txt")
    count = lambda: (len(sessions(b)[0]), os.path.exists(calls) and open(calls).read())
    _, sid = sessions(b)
    before, text = count(), term(b, sid)
    subprocess.run(["/bin/sh", "-c", '"$0" "$@" </dev/null >/dev/null 2>&1 &', EXE, "--data-dir", DATA, "--claude", "--open", PROJ], env=ENV)
    time.sleep(2.5)
    b.shot("41-claude-question")
    key("return")
    time.sleep(1.5)
    check("Start Claude here (Finder) asks, Enter does not start it", count() == before and term(b, sid) == text, (before, count()))
    key("escape")
    time.sleep(1.0)
    check("Esc in that question starts nothing", count() == before and term(b, sid) == text, (before, count()))

    # Cmd+Q asks about programs that would outlive Paneldeck (detached from the terminal; a program in the terminal's
    # foreground ends with its session and is not asked about – on every platform). Esc cancels.
    _, sid = sessions(b)
    b.tool("send_text", {"session": sid, "text": "(perl -MPOSIX -e 'POSIX::setsid(); exec \"%s\", \"300\"' &); echo detached-ok\n" % SLEEPER})
    wait_for(lambda: "detached-ok\n" in term(b, sid), 4)
    time.sleep(2.0)  # the job's process list is refreshed every 1.5 s
    running = subprocess.run(["lsof", "-t", SLEEPER], capture_output=True, text=True).stdout.strip()
    check("the detached program for the quit question runs", running, term(b, sid)[-300:])
    keystroke("q", "cmd")
    time.sleep(2.0)
    check("⌘Q with a detached program asks instead of quitting", hub.poll() is None)
    key("escape")
    time.sleep(1.0)
    check("Esc in the question keeps Paneldeck running", hub.poll() is None)
    end_sleeper()
    time.sleep(2.0)
    b.close()
    # Without such programs Cmd+Q quits (through the same path as Quit in the menu bar icon).
    alive = hub.poll() is None
    if alive:
        keystroke("q", "cmd")
    try:
        hub.wait(8)
    except subprocess.TimeoutExpired:
        pass
    check("⌘Q without such programs quits", alive and hub.poll() is not None, "already ended before ⌘Q" if not alive else "")
finally:
    if hub and hub.poll() is None:
        hub.kill()
        hub.wait(5)
    end_sleeper()
    subprocess.run(["pbcopy"], input=clip)
    try:
        os.rmdir(LOCK)
    except OSError:
        pass
    if args.keep:
        print("work folder: " + WORK)
    else:
        shutil.rmtree(WORK, ignore_errors=True)

print("\nScreenshots: " + OUT)
print("Result: %d passed, %d failed" % (passed, failed))
sys.exit(1 if failed else 0)
