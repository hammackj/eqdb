#!/usr/bin/env python3
"""Read the achievement tables the client ships.

`tools/import-achievements.py` reads `/outputfile achievements`, which is one
character's window: what they have done and what they have not. This reads
the tables underneath it — every achievement in the game, its points, the
category tree it hangs in, and the components that make it up — none of which
depends on anybody having played.

Four files under `Resources/Achievements`:

    AchievementsClient.txt                     id, name, description, points
    AchievementCategories.txt                  the category tree
    AchievementCategoryAssociationsClient.txt  which achievement is in which
    AchievementComponentsClient.txt            the steps of each one

6,574 achievements against the 496 a log has shown, and 32,302 components
between them.

# Two fields are not decoded

`AchievementsClient.txt` has seven fields and this names four. One holds
1,541 distinct numbers and two are flags, and no reading of them has been
established. They are carried through under `unknown_3`, `flag_5` and
`flag_6` rather than being given names that sound right, on the grounds that
a wrong label is worse than an honest number — the same reason the dbstr
parser leaves 25 of its types unnamed.

# The category tree

Categories point at their parent, and the ones whose parent is not itself a
category are the roots — 39 of them. `path` is the walk back up, so an
achievement can be filed as "General Achievements: Advancement" without a
consumer having to climb the tree itself.

Usage:
    tools/import-achievements-client.py --resources ~/EverQuest/Resources \\
        --game eq -o achievements-client.json
"""

import argparse
import json
import os
import sys

# What a component's type field means. Only the shapes that actually occur.
COMPONENT_KIND = {
    "1": "task",
    "2": "item",
    "3": "achievement",
    "0": "unknown",
}


def rows(path, fields):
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


def main():
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--resources", required=True)
    ap.add_argument("--game", default="unknown")
    ap.add_argument("-o", "--out", default="achievements-client.json")
    args = ap.parse_args()

    base = os.path.join(args.resources, "Achievements")

    # parent^order^id^short^full^icon^
    cats = {}
    for r in rows(os.path.join(base, "AchievementCategories.txt"), 6):
        cats[r[2]] = {"id": r[2], "parent": r[0], "order": r[1],
                      "name": r[3], "display": r[4]}

    def path_of(cid):
        """The category and everything above it, outermost first."""
        seen, out = set(), []
        while cid in cats and cid not in seen:
            seen.add(cid)
            out.append(cats[cid]["name"])
            cid = cats[cid]["parent"]
        return list(reversed(out))

    for c in cats.values():
        c["path"] = path_of(c["id"])

    # category^?^achievement^
    category_of = {}
    for r in rows(os.path.join(base, "AchievementCategoryAssociationsClient.txt"), 3):
        category_of.setdefault(r[2], r[0])

    # achievement^index^type^value^description^
    steps = {}
    for r in rows(os.path.join(base, "AchievementComponentsClient.txt"), 5):
        steps.setdefault(r[0], []).append({
            "index": int(r[1]) if r[1].isdigit() else 0,
            "kind": COMPONENT_KIND.get(r[2], r[2]),
            "value": int(r[3]) if r[3].lstrip("-").isdigit() else 0,
            "text": r[4],
        })
    for v in steps.values():
        v.sort(key=lambda s: s["index"])

    out_rows, uncategorised = [], 0
    for r in rows(os.path.join(base, "AchievementsClient.txt"), 7):
        aid = r[0]
        cid = category_of.get(aid, "")
        cat = cats.get(cid)
        if not cat:
            uncategorised += 1
        out_rows.append({
            "id": int(aid) if aid.isdigit() else 0,
            "name": r[1],
            "description": r[2],
            "game": args.game,
            "points": int(r[4]) if r[4].isdigit() else 0,
            "category": cat["name"] if cat else "",
            "path": cat["path"] if cat else [],
            "components": steps.get(aid, []),
            # Not decoded. Carried rather than named or dropped.
            "unknown_3": r[3],
            "flag_5": r[5],
            "flag_6": r[6],
        })

    out = {
        "note": (
            "Every achievement the client knows, from Resources/Achievements. "
            "Not one character's window: nothing here says what anybody has "
            "done. Three of the seven columns in AchievementsClient.txt have "
            "no established meaning and are carried as unknown_3, flag_5 and "
            "flag_6 rather than being given names that merely sound right."
        ),
        "source": "Resources/Achievements",
        "game": args.game,
        "categories": sorted(
            ({"name": c["name"], "display": c["display"], "path": c["path"]}
             for c in cats.values()),
            key=lambda c: c["path"]),
        "achievements": out_rows,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    comps = sum(len(a["components"]) for a in out_rows)
    points = sum(a["points"] for a in out_rows)
    print(f"{len(out_rows)} achievements -> {args.out}")
    print(f"  {len(cats)} categories, {comps} components, {points} points in all")
    if uncategorised:
        print(f"  {uncategorised} achievement(s) are in no category",
              file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
