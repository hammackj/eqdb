#!/usr/bin/env python3
"""Add the client's own expansion list and zone table to the expansion catalogue.

assets/expansions.json is eqrng's zone-to-expansion catalogue with the
expansion names corrected to the client's. It stops where eqrng stopped:
33 expansions and 390 zones, so a zone from a newer expansion, or one eqrng
never listed (The Great Divide, Skyfire, the Temple of Droga), has no
expansion and cannot be filed under one.

The client knows all of them:

  * dbstr_us.txt type 20 names every expansion in release order, from 0
    ("EverQuest") -- 34 of them since Favors of Fortune.
  * Resources/ZoneNames.txt is `id^name^?^?^expansion^expansion` for every
    zone, the expansion counted from 1, so 1 is EverQuest and 34 Favors of
    Fortune. 0 is a zone that belongs to none (Sunset Home).

This writes the catalogue with both: the client's expansions (release order
from the client, which agrees with the asset's `sort_order`), and every zone
the client names added to eqrng's. eqrng's rows stay -- its names are not
always the client's ("Commonlands" against "West Commonlands") and a log may
write either -- and where the two disagree about a zone, the page takes the
earliest expansion, which is where the zone was released.

Usage:
    tools/import-expansions-client.py "$GAME" --base assets/expansions.json \\
        -o build/expansions.json
"""
import argparse
import json
import pathlib
import sys


def client_expansions(game):
    """[(release order from 1, name)] from dbstr_us.txt type 20."""
    out = []
    for line in (game / "dbstr_us.txt").read_text(errors="replace").splitlines():
        f = line.split("^")
        if len(f) >= 3 and f[1] == "20" and f[0].isdigit():
            out.append((int(f[0]) + 1, f[2].strip()))
    return sorted(out)


def client_zones(game):
    """[(zone name, expansion order)] from Resources/ZoneNames.txt."""
    out = []
    for line in (game / "Resources" / "ZoneNames.txt").read_text(errors="replace").splitlines():
        f = line.split("^")
        if len(f) >= 5 and f[0].isdigit() and f[4].strip().isdigit():
            n = int(f[4])
            if n > 0 and f[1].strip():
                out.append((f[1].strip(), n))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("game_dir")
    ap.add_argument("--base", default="assets/expansions.json")
    ap.add_argument("-o", "--out", default="build/expansions.json")
    args = ap.parse_args()

    game = pathlib.Path(args.game_dir)
    if not (game / "dbstr_us.txt").is_file() or not (game / "Resources" / "ZoneNames.txt").is_file():
        print(f"import-expansions-client: no dbstr_us.txt or Resources/ZoneNames.txt under "
              f"{game}; nothing written", file=sys.stderr)
        return 0
    base = json.load(open(args.base, encoding="utf-8"))
    exps = client_expansions(game)
    if not exps:
        print("import-expansions-client: dbstr_us.txt names no expansions; nothing written",
              file=sys.stderr)
        return 0
    name_of = dict(exps)

    # The asset's expansions, by release order, give way to the client's
    # spelling; any the client has that the asset lacks are added.
    by_order = {e["sort_order"]: e["name"] for e in base.get("expansions", [])}
    renamed = {by_order[o]: n for o, n in exps if o in by_order and by_order[o] != n}
    expansions = [{"name": n, "sort_order": o} for o, n in exps]

    zones, seen = [], set()
    for z in base.get("zones", []):
        e = renamed.get(z["expansion"], z["expansion"])
        k = (z["zone"].lower(), e)
        if k not in seen:
            seen.add(k)
            zones.append({"zone": z["zone"], "expansion": e})
    added = 0
    for zone, n in client_zones(game):
        e = name_of.get(n)
        if not e:
            continue
        k = (zone.lower(), e)
        if k not in seen:
            seen.add(k)
            zones.append({"zone": zone, "expansion": e})
            added += 1

    new = [n for o, n in exps if o not in by_order]
    doc = {
        "note": base.get("note", []) + [
            "",
            "Merged by tools/import-expansions-client.py with the client's own list:",
            "dbstr_us.txt type 20 for the expansions and Resources/ZoneNames.txt for",
            "every zone's expansion, so zones newer than eqrng's catalogue, or never",
            "in it, have one too.",
        ],
        "source": base.get("source", ""),
        "expansions": expansions,
        "zones": zones,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, ensure_ascii=False, indent=1)
    print(f"  expansions: {len(expansions)}" + (f" (new: {', '.join(new)})" if new else "")
          + f"; zones: {len(zones)}, {added} from the client")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
