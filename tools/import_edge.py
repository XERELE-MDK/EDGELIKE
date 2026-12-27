#!/usr/bin/env python3
"""Imports into Leafstack the PDFs open in Microsoft Edge (read-only on the Edge side).

Importe dans Leafstack les PDF ouverts dans Microsoft Edge.

Lit le profil Edge sans rien y modifier : le fichier de session (fenêtres
ouvertes, groupes, vue split) et, pour les espaces de travail fermés, les
enregistrements « edge_workspace » de la synchro. Aucune autre donnée n'est lue
(ni cookies, ni mots de passe, ni historique).

Usage : import_edge.py [--profile FOLDER] [--dry-run]   (ou --profil, --essai)
"""
import argparse
import ctypes
import ctypes.util
import os
import shutil
import sqlite3
import struct
import subprocess
import sys
import time
import urllib.parse
from collections import defaultdict
from pathlib import Path


def tr(en, fr):
    """Même règle que le programme : la première variable remplie décide."""
    names = ("LEAFSTACK_LANG", "LC_ALL", "LC_MESSAGES", "LANG")
    lang = next((os.environ[n] for n in names if os.environ.get(n)), "")
    return fr if lang == "fr" or lang.startswith("fr_") else en


# Couleurs de groupe d'Edge -> indices de GROUPS (src/colors.rs).
COLORS = {0: 7, 1: 3, 2: 2, 3: 8, 4: 9, 5: 0, 6: 10, 7: 1, 8: 5}


# ---------- Fichier de session (format SNSS de Chromium) ----------

class Pickle:
    def __init__(self, data):
        self.b, self.o = data[4:4 + struct.unpack_from("<I", data)[0]], 0

    def num(self, fmt):
        v = struct.unpack_from("<" + fmt, self.b, self.o)[0]
        self.o += struct.calcsize(fmt)
        return v

    def raw(self, n):
        v = self.b[self.o:self.o + n]
        self.o += (n + 3) & ~3
        return v

    def s8(self):
        return self.raw(self.num("I")).decode("utf-8", "replace")

    def s16(self):
        return self.raw(self.num("I") * 2).decode("utf-16-le", "replace")


def read_session(path):
    """Fenêtres ouvertes : {guid du workspace ou None: [onglets]}."""
    data = path.read_bytes()
    if data[:4] != b"SNSS":
        raise ValueError(f"{path.name} : format inconnu")
    window, index, selected, group, meta, split, guid = {}, {}, {}, {}, {}, {}, {}
    nav, closed_tabs, closed_windows = defaultdict(dict), set(), set()
    o = 8
    while o + 2 <= len(data):
        n = struct.unpack_from("<H", data, o)[0]
        o += 2
        if n == 0 or o + n > len(data):
            break  # Edge était en train d'écrire la suite.
        cmd, p = data[o], data[o + 1:o + n]
        o += n
        if cmd == 0:
            w, t = struct.unpack_from("<ii", p)
            window[t] = w
        elif cmd == 2:
            t, i = struct.unpack_from("<ii", p)
            index[t] = i
        elif cmd == 6:
            q = Pickle(p)
            t, i = q.num("i"), q.num("i")
            nav[t][i] = q.s8()
        elif cmd == 7:
            t, i = struct.unpack_from("<ii", p)
            selected[t] = i
        elif cmd == 16:
            closed_tabs.add(struct.unpack_from("<i", p)[0])
        elif cmd == 17:
            closed_windows.add(struct.unpack_from("<i", p)[0])
        elif cmd == 25:
            t, _, high, low, has = struct.unpack_from("<iiQQB", p)
            group[t] = (high, low) if has else None
        elif cmd == 27:
            q = Pickle(p)
            key = (q.num("Q"), q.num("Q"))
            meta[key] = (q.s16(), q.num("I"), bool(q.num("I")))
        elif cmd == 48:
            q = Pickle(p)
            w = q.num("i")
            guid[w] = q.s8()
        elif cmd == 136:
            t, _, high, low, has = struct.unpack_from("<iiQQB", p)
            split[t] = (high, low) if has else None
    out = defaultdict(list)
    for t in sorted(window, key=lambda t: index.get(t, 0)):
        if t in closed_tabs or window[t] in closed_windows or not nav.get(t):
            continue
        pages = nav[t]
        url = pages.get(selected.get(t)) or pages[max(pages)]
        g = group.get(t)
        out[guid.get(window[t])].append(
            {"url": url, "group": g and (g, *meta.get(g, ("Groupe", 0, False))), "split": split.get(t)}
        )
    return out


# ---------- Synchro (LevelDB) ----------

def varint(b, o):
    r = s = 0
    while True:
        c = b[o]
        o += 1
        r |= (c & 127) << s
        s += 7
        if c < 128:
            return r, o


def snappy(b):
    name = ctypes.util.find_library("snappy")
    if not name:
        raise RuntimeError("bibliothèque « snappy » introuvable (paquet snappy)")
    lib, n = ctypes.CDLL(name), ctypes.c_size_t()
    size = ctypes.c_size_t(len(b))
    if lib.snappy_uncompressed_length(b, size, ctypes.byref(n)):
        raise ValueError("bloc de synchro illisible")
    out = ctypes.create_string_buffer(n.value)
    if lib.snappy_uncompress(b, size, out, ctypes.byref(n)):
        raise ValueError("bloc de synchro illisible")
    return out.raw[:n.value]


def table(path):
    """(clé, numéro de séquence, présent, valeur) d'un fichier .ldb."""
    d = path.read_bytes()

    def entries(off, size):
        b = d[off:off + size]
        b = snappy(b) if d[off + size] == 1 else b
        end, o, key = len(b) - 4 * (struct.unpack("<I", b[-4:])[0] + 1), 0, b""
        while o < end:
            shared, o = varint(b, o)
            fresh, o = varint(b, o)
            size, o = varint(b, o)
            key = key[:shared] + b[o:o + fresh]
            o += fresh
            yield key, b[o:o + size]
            o += size

    foot = d[-48:]
    o = 0
    for _ in range(2):
        _, o = varint(foot, o)
    off, o = varint(foot, o)
    size, o = varint(foot, o)
    for _, handle in entries(off, size):
        a, o = varint(handle, 0)
        n, _ = varint(handle, o)
        for key, value in entries(a, n):
            tag = struct.unpack("<Q", key[-8:])[0]
            yield key[:-8], tag >> 8, tag & 255 == 1, value


def journal(path):
    """Même chose pour le journal .log, qui contient les derniers changements."""
    d, parts, o = path.read_bytes(), b"", 0
    while o + 7 <= len(d):
        if 32768 - o % 32768 < 7:
            o += 32768 - o % 32768
            continue
        n, kind = struct.unpack_from("<HB", d, o + 4)
        if kind == 0:
            break
        chunk = d[o + 7:o + 7 + n]
        o += 7 + n
        parts = chunk if kind in (1, 2) else parts + chunk
        if kind not in (1, 4) or len(parts) < 12:
            continue
        seq, count = struct.unpack_from("<QI", parts)
        q = 12
        for i in range(count):
            put = parts[q] == 1
            n, q = varint(parts, q + 1)
            key = parts[q:q + n]
            q += n
            value = b""
            if put:
                n, q = varint(parts, q)
                value = parts[q:q + n]
                q += n
            yield key, seq + i, put, value


def fields(b):
    """Décode un niveau de protobuf : {champ: valeur}."""
    out, o = {}, 0
    while o < len(b):
        tag, o = varint(b, o)
        kind = tag & 7
        if kind == 0:
            v, o = varint(b, o)
        elif kind == 2:
            n, o = varint(b, o)
            v = b[o:o + n]
            o += n
        else:
            n = 4 if kind == 5 else 8
            v = b[o:o + n]
            o += n
        out[tag >> 3] = v
    return out


def read_sync(folder):
    """Espaces de travail : ({guid: nom}, {guid: [url dans l'ordre]})."""
    last = {}
    files = [(table, f) for f in folder.glob("*.ldb")] + [(journal, f) for f in folder.glob("*.log")]
    for reader, f in files:
        for key, seq, put, value in reader(f):
            if key.startswith(b"edge_workspace-dt") and seq >= last.get(key, (-1,))[0]:
                last[key] = (seq, put, value)
    names, tabs = {}, defaultdict(list)
    for _, put, value in last.values():
        spec = fields(fields(value).get(2, b"")) if put else {}
        if 4 in spec:
            names[spec[1].decode()] = fields(spec[4]).get(1, b"").decode("utf-8", "replace")
        elif 5 in spec:
            t = fields(spec[5])
            place = fields(t.get(2, b"")).get(4, b"")
            tabs[t[1].decode()].append((place, t.get(3, b"").decode("utf-8", "replace")))
    return names, {g: [u for _, u in sorted(v)] for g, v in tabs.items()}


# ---------- Import ----------

def pdf_path(url):
    u = urllib.parse.urlsplit(url)
    path = urllib.parse.unquote(u.path)
    return path if u.scheme == "file" and path.lower().endswith(".pdf") else None


def collect(profile):
    names, synced = read_sync(profile / "Sync Data/LevelDB")
    sessions = sorted((profile / "Sessions").glob("Session_*"), key=lambda f: f.stat().st_mtime)
    windows = read_session(sessions[-1]) if sessions else {}
    result = []
    for guid in [*windows, *(g for g in names if g not in windows)]:
        tabs = windows.get(guid) or [
            {"url": u, "group": None, "split": None} for u in synced.get(guid, [])
        ]
        result.append((names.get(guid, "Edge"), tabs))
    return result


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--profile", "--profil", dest="profil", type=Path, default=Path.home() / ".config/microsoft-edge/Default")
    ap.add_argument("--dry-run", "--essai", dest="essai", action="store_true",
                    help=tr("show the summary without writing anything", "afficher le bilan sans rien écrire"))
    args = ap.parse_args()

    found = collect(args.profil)
    # Installé pour l'utilisateur, par un paquet, ou seulement compilé.
    places = [Path.home() / ".local/bin/leafstack", Path(shutil.which("leafstack") or "/usr/bin/leafstack"),
              Path(__file__).resolve().parent.parent / "target/release/leafstack"]
    exe = next((p for p in places if p.exists()), places[-1])
    data = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "leafstack"
    if not args.essai:
        running = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "leafstack"], capture_output=True)
        if running.returncode == 0:
            sys.exit(tr("Close Leafstack before importing: it would overwrite its session.",
                        "Ferme Leafstack avant l'import : il réécrirait sa session par-dessus."))
        subprocess.run([exe, "--init"], check=True)
        shutil.copy2(data / "session.db", data / time.strftime("session-avant-import-%Y%m%d-%H%M%S.db"))
    has_db = (data / "session.db").exists()
    db = sqlite3.connect(f"file:{data / 'session.db'}?mode={'ro' if args.essai else 'rw'}", uri=True) if has_db else None

    def column(sql):
        return [r[0] for r in db.execute(sql)] if db else []

    ids = [i for t in ("workspace", "tab_group", "tab") for i in column(f"SELECT id FROM {t}")]
    next_id = max(ids, default=0)
    known, existing = set(column("SELECT path FROM tab")), set(column("SELECT name FROM workspace"))
    position = {t: max(column(f"SELECT position FROM {t}"), default=-1) for t in ("workspace", "tab_group", "tab")}
    rows = []

    def add(kind, *values):
        nonlocal next_id
        next_id += 1
        position[kind] += 1
        rows.append((kind, [position[kind], next_id, *values]))
        return next_id

    heads = tr("Tabs Imported Not-PDF Duplicates Missing", "Onglets Importés Pas-PDF Doublons Absents").split()
    print(f"{'Workspace':<18}{heads[0]:>8}{heads[1]:>10}{heads[2]:>9}{heads[3]:>11}{heads[4]:>9}")
    first_workspace = None
    for name, tabs in found:
        if name in existing:
            print(f"{name:<18} " + tr("already in Leafstack, left as is", "déjà présent dans Leafstack, laissé tel quel"))
            continue
        if not any(pdf_path(t["url"]) for t in tabs):
            print(f"{name:<18}{len(tabs):>8}   " + tr("no PDF, skipped", "aucun PDF, ignoré"))
            continue
        ws = add("workspace", name, None, 0)
        ws_row = rows[-1][1]
        first_workspace = first_workspace or ws_row
        groups, pairs, other, double, missing, count = {}, defaultdict(list), 0, 0, 0, 0
        for t in tabs:
            path = pdf_path(t["url"])
            if not path:
                other += 1
                continue
            real = os.path.realpath(path)
            if real in known:
                double += 1
                continue
            known.add(real)
            missing += not os.path.exists(real)
            gid = None
            if t["group"]:
                key, title, color, collapsed = t["group"]
                if key not in groups:
                    groups[key] = add("tab_group", ws, title or "Groupe", COLORS.get(color, 7), int(collapsed))
                gid = groups[key]
            tid = add("tab", ws, gid, None, real, 0, 0.0, 0.0, 0)
            ws_row[3] = ws_row[3] or tid
            count += 1
            if t["split"]:
                pairs[t["split"], gid].append(rows[-1][1])
        for pair in pairs.values():
            if len(pair) == 2:
                pair[0][4], pair[1][4] = pair[1][1], pair[0][1]
                pair[1][-1] = 1  # moitié droite
        print(f"{name:<18}{len(tabs):>8}{count:>10}{other:>9}{double:>11}{missing:>9}   "
              + tr(f"{len(groups)} groups", f"{len(groups)} groupes"))

    if args.essai or not rows:
        print("\n" + (tr("Dry run: nothing was written.", "Essai : rien n'a été écrit.") if args.essai
                      else tr("Nothing new to import.", "Rien de nouveau à importer.")))
        return
    with db:
        # Le workspace vide créé au premier lancement n'a plus d'utilité.
        db.execute("DELETE FROM workspace WHERE name IN ('Principal', 'Main') AND id NOT IN (SELECT workspace FROM tab)")
        if first_workspace and not column("SELECT 1 FROM tab"):
            db.execute("UPDATE workspace SET current = 0")
            first_workspace[4] = 1
        for kind, values in rows:
            db.execute(f"INSERT INTO {kind} VALUES ({','.join('?' * len(values))})", values)
    print("\n" + tr("Import finished. Edge was not modified.", "Import terminé. Edge n'a pas été modifié."))


if __name__ == "__main__":
    main()
