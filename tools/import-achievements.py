#!/usr/bin/env python3
"""Read the achievement catalogue out of the client's own dump.

`/outputfile achievements` writes the whole achievement window as an indented
tree, tab per level, with a status letter in front of every row:

    Untapped Potential: Races
    C   Race Unlock - Iksar
    C       Get maximum faction with New Sebilisian Expedition.
    I       This achievement will autocomplete if your character was created as a Iksar.

Three things come out of that, and one deliberately does not.

**The category, the achievement and its requirements** are facts about the
game. Until now eqdb knew achievements only as bare names shouted into the
log when somebody finished one, which meant it knew 97 of them and nothing
about any of them — not what they ask for, not what they belong to, and
nothing at all about the ones nobody has finished. This file has the lot.

**The status letter is not taken.** `C` means this character has done it and
`I` means they have not, which is the same kind of fact as a character's level
or their AA purchases, and is left behind for the same reason. It also makes
the output identical between two players, which is what lets it be shared.

Requirements are kept as separate lines rather than joined into a paragraph,
because they are a checklist and each one is a separate thing to go and do.

Usage:
    tools/import-achievements.py Name_server-Achievements.txt [-o achievements.json]
"""

import argparse
import collections
import json
import re
import sys

# "C\tRace Unlock - Iksar" — a status letter, then tabs for depth.
ROW = re.compile(r"^(?P<status>[A-Z])?(?P<tabs>\t+)(?P<text>.*)$")
# Lines the client writes to pad the tree.
BLANK = re.compile(r"^\s*$")


def parse(lines):
    """Categories, each with achievements, each with its requirements."""
    categories = collections.OrderedDict()
    category = None
    achievement = None
    orphans = 0

    for raw in lines:
        # The file is written with CRLF line endings.
        line = raw.rstrip("\r\n")
        if BLANK.match(line):
            continue

        m = ROW.match(line)
        if not m:
            # No leading tab: a category heading, which carries no status
            # letter because there is nothing to complete.
            category = line.strip()
            if category:
                categories.setdefault(category, collections.OrderedDict())
            achievement = None
            continue

        depth = len(m.group("tabs"))
        text = m.group("text").strip()
        if not text:
            continue

        if depth == 1:
            if category is None:
                # An achievement before any heading. Filed under a category
                # that says so rather than under a guess.
                category = ""
                categories.setdefault(category, collections.OrderedDict())
            achievement = text
            categories[category].setdefault(achievement, [])
        else:
            # Deeper than one tab is a requirement of the achievement above
            # it. Depth beyond two is not modelled separately: nothing in the
            # observed file goes deeper, and flattening is honest where
            # inventing a hierarchy would not be.
            if achievement is None:
                orphans += 1
                continue
            categories[category][achievement].append(text)

    return categories, orphans


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("dump")
    ap.add_argument("-o", "--out", default="achievements.json")
    ap.add_argument("--game", default="unknown",
                    help="which game the dump is from; never inferred")
    args = ap.parse_args()

    with open(args.dump, errors="replace") as f:
        categories, orphans = parse(f.read().splitlines())

    rows = []
    for category, achievements in categories.items():
        for name, requirements in achievements.items():
            rows.append({
                "name": name,
                "category": category,
                "game": args.game,
                "requirements": requirements,
            })

    out = {
        "note": (
            "The achievement catalogue as the client's own window lists it, "
            "with each achievement's category and the requirements beneath "
            "it. The completion letter in front of every row says whether one "
            "particular character has done it and is not carried: that is "
            "progression, not a fact about the game, and dropping it is what "
            "makes two players' dumps identical."
        ),
        "source": args.dump.rsplit("/", 1)[-1],
        "achievements": rows,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    withreq = sum(1 for r in rows if r["requirements"])
    reqs = sum(len(r["requirements"]) for r in rows)
    print(f"{len(rows)} achievements in {len(categories)} categories -> {args.out}")
    print(f"  {reqs} requirements across {withreq} of them")
    if orphans:
        print(f"  {orphans} requirement line(s) had no achievement above them",
              file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
