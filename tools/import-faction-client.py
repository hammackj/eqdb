#!/usr/bin/env python3
"""Read the faction tables the client ships.

`tools/import-faction.py` reads what a log saw: "your faction standing with
Guards of Qeynos got worse", one pair at a time, and only for the factions
somebody happened to anger. This reads the tables underneath that — every
faction in the game, what it is called, which expansion's window it sits in,
and which other factions move when it does.

Four files under `Resources/Faction`, all caret separated, plus the names,
which are not there.

    FactionBaseData.txt                    id, floor, ceiling
    FactionAssociations.txt                id, other id, adjustment
    FactionWindowCategories.txt            id, name, parent, display, icon
    FactionWindowCategoryAssociations.txt  category id, faction id

# The names are in dbstr

`FactionBaseData.txt` is 624 rows of numbers with no name in sight. The names
are in `dbstr_us.txt` under type 45, keyed by the same id: 65 is Brownies of
Faydwer, 106 is Pixies of Faydwer, 121 is Qeynos Citizens. Nothing in either
file says they belong together; the join was found by taking ids from one and
looking them up in the other, and it lands on all 624.

# What the associations are

`FactionAssociations.txt` is the interesting one, and it is not a log's kind
of fact. `65^51^-600` says that standing with faction 65 starts 600 lower if
you are a 51 — and 51 is not a faction. The middle column's 49 distinct
values are exactly the client's classes (1-16), races (51-62, plus 178, 180,
661 and 1106) and deities (201-216, plus 396 for Agnostic), every one of them
named in `dbstr_us.txt` under type 45. That is the same type the faction
names come from, which is how this came to be read as a faction-to-faction
ripple in the first place: the ids resolved against the wrong half of one
table and produced plausible nonsense.

The data settles it without needing the string table at all. Brownies of
Faydwer start -600 for most races, -700 for Dark Elf, -750 for Troll and Ogre
and -1000 for Iksar. That is a description of who the brownies dislike, and
there is no reading of it as a ripple.

9,818 of them, which is every starting standing in the game, and no amount of
playing would produce it: a character only ever has one race, one class and
one deity.

Usage:
    tools/import-faction-client.py --resources ~/EverQuest/Resources \\
        --dbstr ~/EverQuest/dbstr_us.txt --game eq -o faction-client.json
"""

import argparse
import json
import os
import sys


def rows(path, fields):
    """Every row of a caret file, checked for shape rather than trusted."""
    out, bad = [], 0
    with open(path, errors="replace") as f:
        for line in f:
            line = line.rstrip("\n").rstrip("\r")
            if not line:
                continue
            parts = line.split("^")
            if len(parts) < fields:
                bad += 1
                continue
            out.append(parts)
    if bad:
        print(f"  {os.path.basename(path)}: {bad} row(s) too short, skipped",
              file=sys.stderr)
    return out


def faction_names(dbstr):
    """id -> name, from dbstr type 45."""
    names = {}
    with open(dbstr, errors="replace") as f:
        for line in f:
            parts = line.rstrip("\n").split("^")
            if len(parts) >= 3 and parts[1] == "45" and parts[2].strip():
                names[int(parts[0])] = parts[2]
    return names


def main():
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--resources", required=True,
                    help="the client's Resources directory")
    ap.add_argument("--dbstr", required=True, help="the client's dbstr_us.txt")
    ap.add_argument("--game", default="unknown")
    ap.add_argument("-o", "--out", default="faction-client.json")
    args = ap.parse_args()

    base = os.path.join(args.resources, "Faction")
    names = faction_names(args.dbstr)

    categories = {}
    for r in rows(os.path.join(base, "FactionWindowCategories.txt"), 5):
        categories[r[0]] = {"id": int(r[0]), "name": r[1], "display": r[3]}

    in_category = {}
    for r in rows(os.path.join(base, "FactionWindowCategoryAssociations.txt"), 2):
        cat = categories.get(r[0])
        if cat:
            in_category[r[1]] = cat["name"]

    factions, unnamed = [], 0
    for r in rows(os.path.join(base, "FactionBaseData.txt"), 3):
        fid = int(r[0])
        name = names.get(fid)
        if not name:
            unnamed += 1
        factions.append({
            "id": fid,
            "name": name or "",
            "game": args.game,
            # Where standing can go. The client caps every faction, and the
            # pair is worth carrying: a page saying somebody is at 1,100 out
            # of 2,000 says more than one saying 1,100.
            "floor": int(r[1]),
            "ceiling": int(r[2]),
            "category": in_category.get(r[0], ""),
        })

    # Where standing starts, for each race, class and deity that it starts
    # somewhere other than zero for.
    ripples = {}
    for r in rows(os.path.join(base, "FactionAssociations.txt"), 3):
        try:
            src, dst, adjust = int(r[0]), int(r[1]), int(r[2])
        except ValueError:
            continue
        ripples.setdefault(src, []).append({
            "faction": dst,
            "name": names.get(dst, ""),
            "adjust": adjust,
        })
    for f in factions:
        f["affects"] = sorted(ripples.get(f["id"], []),
                              key=lambda a: (-abs(a["adjust"]), a["name"]))

    out = {
        "note": (
            "Every faction the client knows, from Resources/Faction, with "
            "names from dbstr_us.txt type 45 — the two are keyed on the same "
            "id and nothing in either file says so. `affects` is where "
            "standing starts: how much it is adjusted, before anything is "
            "killed or handed in, for one race, class or deity. Those are "
            "named in type 45 as well, which is why the ids in it read as "
            "factions and are not. No amount of play would produce this, "
            "since a character only ever has one race, one class and one "
            "deity. Nothing here is anybody's current standing."
        ),
        "source": "Resources/Faction + dbstr_us.txt",
        "game": args.game,
        "categories": [c["name"] for c in categories.values()],
        "factions": factions,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    edges = sum(len(f["affects"]) for f in factions)
    placed = sum(1 for f in factions if f["category"])
    print(f"{len(factions)} factions -> {args.out}")
    print(f"  {len(factions) - unnamed} named, {placed} in a window category, "
          f"{len(categories)} categories")
    print(f"  {edges} association(s) between them")
    if unnamed:
        print(f"  {unnamed} faction(s) have no name in dbstr and are carried "
              f"by id alone", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
