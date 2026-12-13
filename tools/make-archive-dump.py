#!/usr/bin/env python3
"""Write the archive's copy of the eqdb database: data/eqdb.sql.gz and data/schema.sql.

Works on a copy (never the database given) and takes out what was never the
site's to publish:

- player characters: the per-log table (character and server per log file),
  the names in melee tallies (relabelled "character 1", "character 2", ...),
  the player and pet rows that /con and kill tallies picked up ("Name`s pet",
  "Name`s Mount", ...);
- quest dialogue, which was the log verbatim: players' lines, other players'
  names and timestamps among the NPCs' words;
- EverQuest Legends rows that came in before the live/Legends split
  (screenshot item facts from its servers, the log-only achievements table);
- the community item catalogue's per-row submitter and verifier names, which
  the site never served either;
- upload bookkeeping (bundles).

Usage:
    sqlite3 eqdb.sqlite ".backup snap.sqlite"
    tools/make-archive-dump.py snap.sqlite [--out data]

Restore:
    gunzip -c data/eqdb.sql.gz | sqlite3 eqdb.sqlite
"""
import argparse
import gzip
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile

LEGENDS_SERVERS = ("freeport", "erudin", "halas", "test")
PLAYER_SUFFIXES = ("`s pet", "`s mount", "`s warder", "`s familiar", "`s ward")


def player_like(key):
    k = (key or "").lower()
    return any(k.endswith(s) for s in PLAYER_SUFFIXES)


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("db", help="a snapshot of eqdb.sqlite (read, not changed)")
    ap.add_argument("--out", default="data")
    ap.add_argument("--ingest", default="target/release/eqdb-ingest",
                    help="an eqdb-ingest binary; opening the copy with it levels the item index")
    ap.add_argument("--characters", default="",
                    help="comma-separated character names to remove wherever they appear as a creature")
    args = ap.parse_args()

    os.makedirs(args.out, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = os.path.join(tmp, "archive.sqlite")
        src = sqlite3.connect(f"file:{os.path.abspath(args.db)}?mode=ro", uri=True)
        dst = sqlite3.connect(work)
        src.backup(dst)
        src.close()
        c = dst
        chars = {n.strip().lower() for n in args.characters.split(",") if n.strip()}
        c.create_function("player_like", 1, lambda k: 1 if player_like(k) or (k or "").lower() in chars else 0)

        done = []

        def run(label, sql, *p):
            n = c.execute(sql, p).rowcount
            done.append((label, n))

        run("logs (character/server per log)", "DELETE FROM logs")
        # The character is part of a tally's key, so each becomes a neutral label
        # rather than a blank: "character 1", "character 2", ...
        names = [r[0] for r in c.execute(
            "SELECT DISTINCT character FROM creature_melee WHERE character <> '' ORDER BY character")]
        c.execute("UPDATE creature_melee SET character = '#' || character WHERE character <> ''")
        for i, name in enumerate(names, 1):
            c.execute("UPDATE creature_melee SET character = ? WHERE character = ?",
                      (f"character {i}", "#" + name))
        done.append(("melee tallies: characters relabelled", len(names)))
        for t, col in (("considers", "creature_key"), ("creatures", "name_key"), ("kills", "npc_key"),
                       ("creature_melee", "name_key"), ("npc_levels", "npc_key"),
                       ("faction_hits", "creature_key"), ("drops", "npc_key"),
                       ("drop_zones", "npc_key")):
            run(f"{t}: players and pets", f"DELETE FROM {t} WHERE player_like({col})")
        run("quest dialogue blanked", "UPDATE quests SET dialogue = '' WHERE dialogue <> ''")
        q = ",".join("?" * len(LEGENDS_SERVERS))
        run("item facts from Legends servers", f"DELETE FROM item_facts WHERE server IN ({q})", *LEGENDS_SERVERS)
        run("drops from Legends servers", f"DELETE FROM drops WHERE server IN ({q})", *LEGENDS_SERVERS)
        run("Legends servers", f"DELETE FROM servers WHERE server IN ({q})", *LEGENDS_SERVERS)
        run("log-only achievements (Legends)", "DELETE FROM achievements")
        run("catalogue submitter/verifier blanked",
            "UPDATE item_catalogue SET submitter = '', verified_by = '', source = '' "
            "WHERE submitter <> '' OR verified_by <> '' OR source <> ''")
        run("bundles (upload bookkeeping)", "DELETE FROM bundles")
        # Every quest is in the archive; the site's hold-back list means nothing here.
        run("quests marked published", "INSERT OR IGNORE INTO published (kind, key, marked) "
            "SELECT 'quest', name_key, (SELECT COALESCE(MAX(marked), 0) FROM published) FROM quests")
        c.commit()
        c.close()
        # The item list is derived (item_index); a Store open rebuilds it when its
        # count no longer matches, e.g. after the Legends item facts went.
        if not os.path.exists(args.ingest):
            sys.exit(f"make-archive-dump: no {args.ingest}; cargo build --release first")
        subprocess.run([args.ingest, "--releases", "--db", work], check=True,
                       stdout=subprocess.DEVNULL)
        c = sqlite3.connect(work)
        done.append(("item list rows after rebuild",
                     c.execute("SELECT COUNT(*) FROM item_index").fetchone()[0]))
        c.execute("VACUUM")
        c.close()

        for label, n in done:
            print(f"  {n:>7}  {label}")

        schema = subprocess.run(["sqlite3", work, ".schema"], check=True,
                                capture_output=True, text=True).stdout
        with open(os.path.join(args.out, "schema.sql"), "w", encoding="utf-8") as fh:
            fh.write(schema)
        dump = subprocess.Popen(["sqlite3", work, ".dump"], stdout=subprocess.PIPE)
        out = os.path.join(args.out, "eqdb.sql.gz")
        # mtime=0: the same database makes the same bytes.
        with open(out, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", compresslevel=9, mtime=0) as gz:
            shutil.copyfileobj(dump.stdout, gz)
        if dump.wait():
            sys.exit("make-archive-dump: sqlite3 .dump failed")
        print(f"  wrote {out} ({os.path.getsize(out) / 1e6:.1f} MB) and {args.out}/schema.sql")


if __name__ == "__main__":
    raise SystemExit(main())
