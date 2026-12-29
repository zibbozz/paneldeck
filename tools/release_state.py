#!/usr/bin/env python3
"""Checkpoint-Datei von tools/release.sh: dist/release-<v>/state.json (Stufen, SHA-256 ihrer Dateien, Defender-Ergebnisse).

Damit setzt `release.sh <v> --build` nach einem Abbruch fort (fertige Stufen, deren Dateien unverändert sind, werden übersprungen),
und `release.sh <v> --publish` prüft, dass dist/ genau der fertige, geprüfte Build dieses Commits ist.

Aufruf (aus dem Wurzelordner des Repositorys, mit PYTHONUTF8=1):
  init <state> <name>=<wert>…        neue Datei anlegen (die Paare landen unter "meta"; eine alte Datei wird ersetzt)
  meta <state> <name>                Wert aus "meta" ausgeben (leer, wenn nicht vorhanden oder keine Datei)
  meta-set <state> <name> <wert>     Wert in "meta" setzen
  status <state> <stufe>             Status der Stufe ausgeben – nur wenn sie festgehalten ist und jede ihrer Dateien noch da ist
                                     und denselben SHA-256 hat; sonst nichts
  done <state> <stufe> <status> [<datei> | @<name>=<wert>]…
                                     Stufe mit Status, den SHA-256 ihrer Dateien und Werten (@name=wert) festhalten. Gibt „same“
                                     aus, wenn dieselben Dateien/Werte schon genauso festgehalten waren, sonst „changed“
                                     (release.sh rechnet dann alle späteren Stufen neu)
  recorded <state> <stufe>           festgehaltenen Status ausgeben, ohne die Dateien zu prüfen (dafür: verify)
  value <state> <stufe> <name>       Wert (@name=wert) einer festgehaltenen Stufe ausgeben
  drop <state> <stufe>…              Stufen vergessen
  scan <state> <name> <sha256>       Defender-Ergebnis für <name> ausgeben, wenn es für genau diesen SHA-256 festgehalten ist
  scan-set <state> <name> <sha256> <status>
                                     Defender-Ergebnis festhalten (clean · ignored = Treffer, mit --ignore-defender übergangen ·
                                     unavailable = Prüfung nicht möglich)
  verify <state>                     jede festgehaltene Datei gegen ihren SHA-256 prüfen (Exit 1 mit einer Zeile je Abweichung)
  show <state>                       Übersicht der Stufen und Defender-Ergebnisse
  sha256 <datei>                     SHA-256 einer Datei (blockweise, auch für Dateien über 1 GB)
  json-get <datei> <name>            Wert aus einer flachen JSON-Datei ausgeben (leer, wenn nicht vorhanden)
  json-write <datei> <name>=<wert>…  flache JSON-Datei schreiben (atomar)
"""
import hashlib
import json
import os
import sys
import time


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def load(p):
    if not os.path.exists(p):
        return {}
    with open(p, encoding="utf-8") as f:
        return json.load(f)


def save(p, d):
    tmp = f"{p}.{os.getpid()}.tmp"  # je Prozess eigene Temp-Datei (parallele Schritte)
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        json.dump(d, f, indent=2, ensure_ascii=False, sort_keys=True)
        f.write("\n")
    os.replace(tmp, p)  # atomar: ein Absturz mitten im Schreiben hinterlässt nie eine halbe Datei


def now():
    return time.strftime("%Y-%m-%dT%H:%M:%S")


def files_ok(rec):
    for f, h in rec.get("files", {}).items():
        if not os.path.isfile(f) or sha256(f) != h:
            return False
    return True


class StateLock:
    """Sperre um Lesen-Ändern-Schreiben von state.json: parallel laufende Schritte (Smoke-Test im Hintergrund, Defender-Scans)
    schreiben gleichzeitig. Verwaiste Sperren (älter als 5 min) werden entfernt."""

    def __init__(self, p):
        self.lock = p + ".lock"

    def __enter__(self):
        start = time.time()
        while True:
            try:
                fd = os.open(self.lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
                os.write(fd, str(os.getpid()).encode())
                os.close(fd)
                return self
            except FileExistsError:
                try:
                    if time.time() - os.path.getmtime(self.lock) > 300:
                        os.remove(self.lock)
                        continue
                except OSError:
                    pass
                if time.time() - start > 600:
                    sys.exit(f"release_state: Sperre {self.lock} seit 10 min belegt")
                time.sleep(0.05)

    def __exit__(self, *exc):
        try:
            os.remove(self.lock)
        except OSError:
            pass


MUTATING = {"init", "meta-set", "done", "drop", "scan-set"}


def main():
    a = sys.argv[1:]
    if len(a) >= 2 and a[0] in MUTATING:
        with StateLock(a[1]):
            return main_unlocked(a)
    return main_unlocked(a)


def main_unlocked(a):
    if len(a) < 2:
        print(__doc__)
        sys.exit(2)
    cmd, p, rest = a[0], a[1], a[2:]
    if cmd == "sha256":
        print(sha256(p))
        return
    if cmd == "json-get":
        v = load(p).get(rest[0], "")
        print(v if not isinstance(v, (dict, list)) else json.dumps(v))
        return
    if cmd == "json-write":
        save(p, dict(x.split("=", 1) for x in rest))
        return
    if cmd == "init":
        save(p, {"format": 1, "created": now(), "meta": dict(x.split("=", 1) for x in rest), "stages": {}, "defender": {}})
        return
    d = load(p)
    if cmd == "meta":
        print(d.get("meta", {}).get(rest[0], ""))
    elif cmd == "meta-set":
        d.setdefault("meta", {})[rest[0]] = rest[1]
        save(p, d)
    elif cmd == "status":
        rec = d.get("stages", {}).get(rest[0])
        if rec and files_ok(rec):
            print(rec["status"])
    elif cmd == "done":
        stage, status, items = rest[0], rest[1], rest[2:]
        files, values = {}, {}
        for x in items:
            if x.startswith("@"):
                k, v = x[1:].split("=", 1)
                values[k] = v
            else:
                if not os.path.isfile(x):
                    sys.exit(f"release_state: {x} fehlt (Stufe {stage})")
                files[x] = sha256(x)
        old = d.get("stages", {}).get(stage)
        same = bool(old) and old.get("files") == files and old.get("values") == values
        d.setdefault("stages", {})[stage] = {"status": status, "files": files, "values": values, "time": now()}
        save(p, d)
        print("same" if same else "changed")
    elif cmd == "recorded":
        print(d.get("stages", {}).get(rest[0], {}).get("status", ""))
    elif cmd == "value":
        print(d.get("stages", {}).get(rest[0], {}).get("values", {}).get(rest[1], ""))
    elif cmd == "drop":
        for s in rest:
            d.get("stages", {}).pop(s, None)
        save(p, d)
    elif cmd == "scan":
        rec = d.get("defender", {}).get(rest[0])
        if rec and rec.get("sha256") == rest[1]:
            print(rec["status"])
    elif cmd == "scan-set":
        d.setdefault("defender", {})[rest[0]] = {"sha256": rest[1], "status": rest[2], "time": now()}
        save(p, d)
    elif cmd == "verify":
        bad = []
        for s, rec in d.get("stages", {}).items():
            for f, h in rec.get("files", {}).items():
                if not os.path.isfile(f):
                    bad.append(f"{f} fehlt (Stufe {s})")
                elif sha256(f) != h:
                    bad.append(f"{f} wurde seit dem Build verändert (Stufe {s})")
        for b in bad:
            print(b)
        sys.exit(1 if bad else 0)
    elif cmd == "show":
        m = d.get("meta", {})
        print("  " + " · ".join(f"{k}={v}" for k, v in sorted(m.items())))
        for s, rec in sorted(d.get("stages", {}).items(), key=lambda x: x[1].get("time", "")):
            print(f"  {s:12} {rec['status']:9} {rec['time']}  {len(rec.get('files', {}))} Datei(en)")
        for n, rec in sorted(d.get("defender", {}).items()):
            print(f"  Defender {n}: {rec['status']}")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
