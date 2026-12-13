#!/usr/bin/env python3
"""Add the items the collector has read to eqdb's item catalogue.

The catalogue (item_catalogue) came from MQ2LinkDB's items.txt through
tools/import-item-catalogue.py, and it stops where that file stopped: an item
newer than it -- the Fossilized Kismet line, most of a new expansion -- is met
(the collector saw it) but has no catalogue row, so its page has no icon and
no stats.

The collector (norrlogd's packet reader, store at
~/.local/share/norrlog-collector/collected.sqlite) records every item the game
sends in full, and its records use the same column names as items.txt
(astr, nodrop, clickeffect, ...). So each one goes through
import-item-catalogue's own `item_row`, the same mapping with the same
inversions, rather than a second copy of it.

`eqdb-ingest --items` replaces the catalogue wholesale, and the items.txt it
was built from is not kept. So this writes a whole catalogue file: every row
the database already holds, read back out of it, plus a row for each
collector item whose id the catalogue lacks. An id already there is left as
the catalogue has it. Each added row says where it came from (`source`), so
the community catalogue is not credited with the game's own data.

Before trusting the mapping it is checked: every item in both is converted
and compared with the catalogue's row, and the agreement is printed.

Read-only against both databases (the store is opened ?mode=ro; take a
`.backup` snapshot while the game is running). Only game 'eq', only kind
'item', and never the `raw` column.

Usage:
    tools/catalogue-add-collected.py --store SNAP.sqlite [--db eqdb.sqlite] -o catalogue.json
    eqdb-ingest --items catalogue.json --db eqdb.sqlite
"""
import argparse
import importlib.util
import json
import os
import sqlite3
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location(
    "import_item_catalogue", os.path.join(HERE, "import-item-catalogue.py"))
iic = importlib.util.module_from_spec(spec)
spec.loader.exec_module(iic)

SOURCE = "EverQuest client, read by the norrlog collector"
# Columns the collector names differently from items.txt.
WIRE_ALIASES = {"therange": "range"}
# What the comparison looks at: the fields a page shows.
COMPARED = ("icon", "itemtype", "slots", "size", "weight", "req_level", "rec_level",
            "classes", "races", "stack_size", "no_drop", "no_drop_fv", "no_rent",
            "magic", "stats", "effects")


def ro(path):
    return sqlite3.connect(f"file:{os.path.abspath(path)}?mode=ro", uri=True)


def catalogue_rows(db):
    """The catalogue as eqdb holds it, in the file shape --items reads."""
    db.row_factory = sqlite3.Row
    out = []
    for r in db.execute("SELECT * FROM item_catalogue ORDER BY id"):
        d = dict(r)
        row = {k: d[k] for k in ("id", "name", "lore", "icon", "itemtype", "slots", "size",
                                 "weight", "req_level", "rec_level", "classes", "races",
                                 "stack_size", "submitter", "verified", "verified_by",
                                 "collected")}
        for k in ("no_drop", "no_drop_fv", "no_rent", "magic", "attunable", "prestige",
                  "heirloom", "tradeskills"):
            row[k] = bool(d[k])
        for k in ("stats", "effects", "augslots"):
            row[k] = json.loads(d[k] or ("[]" if k == "augslots" else "{}"))
        row["source"] = d["source"]
        out.append(row)
    return out


def collected_rows(store, game):
    rows = {}
    for key, data in store.execute(
            "SELECT key, data FROM records WHERE kind = 'item' AND game = 'eq'"):
        d = json.loads(data)
        try:
            iid = int(d.get("id") or key)
        except (TypeError, ValueError):
            continue
        name = str(d.get("name") or "").strip()
        if not iid or not name:
            continue

        def g(col, d=d):
            v = d.get(WIRE_ALIASES.get(col, col), "")
            return "" if v is None else str(v)

        row = iic.item_row(iid, name, g, game)
        row["source"] = SOURCE
        rows[iid] = row
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--store", required=True, help="a snapshot of the collector's store")
    ap.add_argument("--db", default="eqdb.sqlite")
    ap.add_argument("-o", "--out", required=True)
    args = ap.parse_args()

    db = ro(args.db)
    have = catalogue_rows(db)
    sources = {r["source"] for r in have}
    base_source = max(sources, key=lambda s: sum(1 for r in have if r["source"] == s)) \
        if have else SOURCE
    by_id = {r["id"]: r for r in have}
    wire = collected_rows(ro(args.store), "eq")

    # How far the two agree where both have the item.
    both = [i for i in wire if i in by_id]
    agree = {f: 0 for f in COMPARED}
    for i in both:
        for f in COMPARED:
            agree[f] += wire[i][f] == by_id[i][f]
    if both:
        print(f"  checked against {len(both)} item(s) in both:")
        print("   " + ", ".join(f"{f} {100 * agree[f] / len(both):.0f}%" for f in COMPARED))

    added = [wire[i] for i in sorted(wire) if i not in by_id]
    for r in have:
        if r["source"] == base_source:
            del r["source"]  # the file's own; only a different one is carried per row
    out = {
        "note": ("The community item catalogue as eqdb held it, plus the items the "
                 "norrlog collector read from the game that the catalogue lacks; "
                 "each of those says so in its own source."),
        "source": base_source,
        "game": "eq",
        "items": have + added,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, ensure_ascii=False)
    print(f"  {len(have)} catalogue row(s) kept, {len(added)} added from the collector "
          f"({sum(1 for r in added if r['stats'])} with stats) -> {args.out}")
    for r in added[:8]:
        print(f"    + {r['id']} {r['name']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
