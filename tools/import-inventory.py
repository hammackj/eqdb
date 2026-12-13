#!/usr/bin/env python3
"""Take the item-to-ID mapping out of an inventory dump.

`/outputfile inventory` writes a tab-separated snapshot of what a character
is carrying:

    Location                Name                                  ID     Count  Slots
    Any Slot                Enchanted Fine Steel Morning Star +4   5214   1      10
    Ear                     Diamondine Earring +5                 10165   1      10

Only two of those five columns describe the *game*. The name and the ID do;
where the item is, how many there are and what it is stacked in describe one
player's bags on one afternoon, and are dropped here the same way character
progression is dropped everywhere else in this project.

The ID is worth having because it is the first canonical key for an item
eqdb has had. Everything else keys on names, which vary by article, case and
grade suffix and cannot survive a rename. The ID is also **grade
independent** — in a real dump, six items held at two or three grades each
kept a single ID between them — which is direct confirmation that a grade is
a property of a copy rather than of an item, the assumption the whole
base-name model rests on.

Grades are recorded as *seen*, not as facts about the item: holding a +4 says
a +4 exists, and says nothing about +1 through +3.

Usage:
    tools/import-inventory.py Name_server-Inventory.txt [-o inventory.json]
"""

import argparse
import collections
import csv
import json
import re
import sys

GRADE = re.compile(r"^(?P<base>.*?)\s*\+(?P<grade>\d{1,2})$")
# Rows the client writes for an empty slot.
EMPTY = {"", "Empty"}


def split_grade(name):
    m = GRADE.match(name.strip())
    if not m:
        return name.strip(), 0
    grade = int(m.group("grade"))
    # Match the site's own bound; anything beyond it is part of the name.
    if not 1 <= grade <= 10:
        return name.strip(), 0
    return m.group("base").strip(), grade


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("inventory")
    ap.add_argument("-o", "--out", default="inventory.json")
    ap.add_argument("--game", default="unknown",
                    help="which game the character plays; never inferred")
    args = ap.parse_args()

    with open(args.inventory, encoding="utf-8", errors="replace") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))

    if not rows or "ID" not in (rows[0].keys() if rows else {}):
        print("import-inventory: no ID column; is this an inventory dump?", file=sys.stderr)
        return 1

    # base name -> {id -> set(grades)}
    seen = collections.defaultdict(lambda: collections.defaultdict(set))
    display = {}
    for r in rows:
        name = (r.get("Name") or "").strip()
        raw_id = (r.get("ID") or "").strip()
        if name in EMPTY or not raw_id.isdigit() or raw_id == "0":
            continue
        base, grade = split_grade(name)
        if not base:
            continue
        key = base.lower()
        display.setdefault(key, base)
        seen[key][int(raw_id)].add(grade)

    items, conflicts = [], 0
    for key, ids in sorted(seen.items()):
        # One name with two IDs is a real thing to notice, not something to
        # average away: it means two different items share a display name.
        if len(ids) > 1:
            conflicts += 1
            print(f"import-inventory: {display[key]!r} has several ids "
                  f"{sorted(ids)} — recording all", file=sys.stderr)
        for item_id, grades in sorted(ids.items()):
            items.append({
                "item": display[key],
                "item_id": item_id,
                "game": args.game,
                "grades_held": sorted(grades),
            })

    out = {
        "note": (
            "Item names paired with the game's own item ID, taken from an "
            "inventory dump. Location, stack count and container are not "
            "carried: they describe one character's bags, not the game. The "
            "ID is grade independent, so it keys the item and not the copy."
        ),
        "source": args.inventory.rsplit("/", 1)[-1],
        "items": items,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    graded = sum(1 for i in items if any(g > 0 for g in i["grades_held"]))
    print(f"{len(items)} item/id pairs -> {args.out}")
    print(f"  {len(seen)} distinct items, {graded} held at a grade above base")
    if conflicts:
        print(f"  {conflicts} name(s) map to more than one id")
    return 0


if __name__ == "__main__":
    sys.exit(main())
