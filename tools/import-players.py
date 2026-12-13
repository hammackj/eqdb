#!/usr/bin/env python3
"""Take the roster of player characters out of a log's /who output.

A melee line does not know what it is looking at. Somebody swinging a sword
next to you produces exactly the shape a monster does, so the bestiary fills
up with the group: `Grevan`, `Shootyhoops`, `Rathyl pet`. Most are caught by
noticing nobody ever killed them — but a groupmate who *dies* has a death
against their name, which is the same evidence a real creature leaves, and no
amount of counting separates the two.

/who separates them, by saying so outright:

    [10 MNK/NEC] Darmoss (Iksar) <Nephilim> ZONE: Befallen (befallen)
    [ANONYMOUS] Sneaky

That is the game answering the question rather than the log being guessed at,
which is the same standard the rest of this project holds itself to. An
anonymous player hides their level and class and is still plainly a player,
so the second form counts too.

# What this cannot do

It knows the players somebody ran /who on. A player who never appeared in one
is invisible here, and falls back to the zero-kill rule that catches the rest.
So this narrows the gap rather than closing it, and the honest summary is the
count: this log names 114 players across 288 rows.

Pets are not inferred. "Rathyl pet" looks like a player's pet and probably is,
but a great many real monsters own pets too — a froglok gaz shaman's pet is a
creature you fight — and guessing from the owner's name would delete them.

Usage:
    tools/import-players.py eqlog_Name_server.txt [-o players.json]
"""

import argparse
import json
import os
import re
import sys

# "[10 MNK/NEC] Darmoss (Iksar)" — level, class, name, race. The AFK prefix
# rides in front of the bracket when somebody is away.
#
# The class field is anything up to the bracket, because the two games write
# it differently and an alternation of the two shapes would be a third thing
# to keep right. Legends lists the classes a character has taken, slashed:
#
#     [10 DRU/MNK/MAG] Metavahn (Human)
#
# EverQuest gives the level title, sometimes with the base class after it:
#
#     [50 Ranger] Freyatte (Wood Elf)
#     [85 Stormcaller (Druid)] Agia (Wood Elf)
#
# The first pass here only accepted `[A-Z/ ]+`, which is the Legends form and
# nothing else — so every EverQuest player fell straight through and the
# roster came back with the one anonymous row it happened to catch. Nothing
# said so, because a roster that finds nobody looks exactly like a log where
# nobody ran /who.
WHO = re.compile(
    r"^\[[^\]]+\] (?:AFK +)?\[(?P<level>\d+) (?P<classes>[^\]]+)\] "
    r"(?P<name>[A-Za-z`']+)(?: \((?P<race>[^)]*)\))?"
)
# "[ANONYMOUS] Sneaky" — level and class withheld, name still given.
ANON = re.compile(
    r"^\[[^\]]+\] (?:AFK +)?\[ANONYMOUS\] (?P<name>[A-Za-z`']+)"
)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("log")
    ap.add_argument("-o", "--out", default="players.json")
    ap.add_argument("--game", default="unknown",
                    help="which game the log is from; never inferred")
    args = ap.parse_args()

    seen, rows, anon = {}, 0, 0
    with open(args.log, errors="ignore") as fh:
        for line in fh:
            m = WHO.match(line)
            if m:
                rows += 1
                # Last reading wins: a character levels, and the newest row is
                # the truest. Nothing downstream reads the level yet; it is
                # carried so a roster is legible to a person checking it.
                seen[m.group("name")] = {
                    "name": m.group("name"),
                    "level": int(m.group("level")),
                    "classes": m.group("classes").strip().split("/"),
                    "race": (m.group("race") or "").strip(),
                }
                continue
            a = ANON.match(line)
            if a:
                rows += 1
                anon += 1
                seen.setdefault(a.group("name"), {
                    "name": a.group("name"),
                    "level": 0,
                    "classes": [],
                    "race": "",
                })

    players = [seen[k] for k in sorted(seen, key=str.lower)]
    out = {
        "note": (
            "Player characters named by /who. Used to keep people out of the "
            "bestiary: a groupmate who dies leaves the same evidence a "
            "creature does, so counting kills cannot tell them apart. Covers "
            "only players somebody ran /who on."
        ),
        "source": os.path.basename(args.log),
        "game": args.game,
        "players": players,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=2, ensure_ascii=False)

    print(f"{len(players)} player(s) from {rows} /who row(s) -> {args.out}")
    if anon:
        print(f"  {anon} row(s) were anonymous; the name still counts")
    if not players:
        print("  no /who output in this log; the bestiary keeps whatever the "
              "zero-kill rule leaves", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
