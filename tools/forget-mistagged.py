#!/usr/bin/env python3
"""Drop a log's rows that are filed under the wrong game.

The parser keys its history on the game as well as the source log, so
re-parsing a log under a corrected game tag *adds* rows rather than replacing
them. The log then exists twice, once under each tag, and the export happily
carries both — which is how four EverQuest logs came to be filed as EverQuest
Legends and stayed that way through several refreshes without a word.

A log is from one game. Any row whose source is this log and whose game is not
this log's game is therefore provably wrong, and is the only thing removed.
Nothing here guesses: the game comes from the caller, which got it from the
config entry naming that log.

Run before parsing, so the daemon is not holding the database.

Usage:
    tools/forget-mistagged.py ~/.config/norrlog/history.db <log path> <game>
"""

import argparse
import os
import sqlite3
import sys

# The spellings Game::parse accepts, folded to what the parser actually
# stores. Duplicated from norrlog-core because this runs before anything
# Rust does, and getting it wrong is not survivable: the first version
# compared the config's "eql" against the stored "everquest-legends", decided
# every Legends row was mis-filed, and deleted 14,648 of them. They came back
# only because the parse that follows rebuilt them.
ALIASES = {
    "eq": "everquest", "everquest": "everquest", "classic": "everquest",
    "eql": "everquest-legends", "legends": "everquest-legends",
    "everquest legends": "everquest-legends", "eq legends": "everquest-legends",
}


def slug(name):
    return ALIASES.get(name.strip().lower().replace("_", " ").replace("-", " "),
                       name.strip().lower())


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("history")
    ap.add_argument("log")
    ap.add_argument("game")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    if not os.path.exists(args.history):
        # Nothing parsed yet is the normal first run, not a problem.
        return 0

    con = sqlite3.connect(args.history)
    # Every table that files a row against both a game and a source log. Found
    # rather than listed, so a table the parser grows later is covered without
    # anybody remembering to add it here.
    tables = []
    for (name,) in con.execute(
        "SELECT name FROM sqlite_master WHERE type='table'"
    ).fetchall():
        cols = {r[1] for r in con.execute(f"PRAGMA table_info('{name}')")}
        if {"game", "source"} <= cols:
            tables.append(name)

    # What games this source is actually filed under. One is the normal case
    # and means there is nothing to do — whatever it is called, the log is not
    # filed twice. Acting only on a genuine split is the safety property that
    # matters here: a name this does not recognise then costs nothing, where
    # deleting on a spelling mismatch costs the log.
    seen = set()
    for t in tables:
        for (g,) in con.execute(
            f"SELECT DISTINCT game FROM {t} WHERE source = ?", (args.log,)
        ):
            seen.add(g)
    if len(seen) < 2:
        return 0

    want = slug(args.game)
    if want not in {slug(g) for g in seen}:
        # The log is split across games and none of them is the one asked for.
        # Report rather than delete: this is a question about the config, and
        # guessing which of two unrecognised tags to keep is how data goes.
        print(f"  {os.path.basename(args.log)}: filed under "
              f"{'/'.join(sorted(seen))}, none matching {args.game} — left "
              f"alone, check the config", file=sys.stderr)
        return 0

    doomed = [g for g in seen if slug(g) != want]
    total, hits = 0, []
    for t in tables:
        marks = ",".join("?" * len(doomed))
        n = con.execute(
            f"SELECT COUNT(*) FROM {t} WHERE source = ? AND game IN ({marks})",
            (args.log, *doomed),
        ).fetchone()[0]
        if n:
            hits.append((t, n))
            total += n

    if not total:
        return 0

    others = sorted(doomed)
    what = ", ".join(f"{n} in {t}" for t, n in hits)
    print(f"  {os.path.basename(args.log)}: {total} row(s) filed as "
          f"{'/'.join(others)} rather than {args.game} ({what})",
          file=sys.stderr)

    if args.dry_run:
        print("  --dry-run: nothing removed", file=sys.stderr)
        return 0

    for t, _ in hits:
        marks = ",".join("?" * len(doomed))
        con.execute(
            f"DELETE FROM {t} WHERE source = ? AND game IN ({marks})",
            (args.log, *doomed),
        )
    con.commit()
    print(f"  removed {total} mis-filed row(s)", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
