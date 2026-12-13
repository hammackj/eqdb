#!/usr/bin/env python3
"""Read a community item catalogue into eqdb's reference table.

# What this is, and why it is kept apart from everything else

Every other importer here reads something the contributor saw: a log they
played, a window they dumped, a tooltip they photographed. This one reads a
catalogue somebody else assembled — the `items.txt` distributed with
MQ2LinkDB, which is the EverQuest community's long-running item collection.

It is not an observation and it is not the client's own file, so it does not
travel in a bundle and it is not treated as evidence. It goes into a
reference table with a `source` on every row, and the site shows a row from
it only for an item eqdb has independently met — through an inventory dump, a
tooltip screenshot, or a log. The catalogue fills in the numbers for an item
already known to exist; it never introduces one.

That rule is the point. 144,618 items published on the strength of a file
somebody downloaded would be a different site than this one. 144,618 items
sitting ready to explain the next item somebody actually loots is a
reference.

# It carries its own attribution, and this keeps it

The file has `submitter`, `verified` and `verifiedby` on every row — 52
submitters and 31 verifiers across the collection. Most consumers throw those
away. They are kept here and travel with the row, because a number is worth
more when it can say who established it and when.

# Two columns lie about their name

`nodrop` is inverted: 1 means the item *can* be dropped. Cloth Cap reads 1.
Reading it the natural way would mark every item in EverQuest as no-drop.

`norent` is inverted the same way and for the same reason it is easy to miss:
142,844 items read 1, and the ones reading 0 are the summoned and temporary
items that really do vanish. `magic` is *not* inverted — Cloth Cap reads 0 —
so the two cannot simply be assumed to travel together.

`fvnodrop` is not inverted, and is a separate fact rather than a stronger
one: 1 means the item stays no-drop even on Firiona Vie, where the ruleset
otherwise makes no-drop items tradeable. Jann's Veil reads 0/1 — no-drop
everywhere. Honed Wurmslayer reads 0/0 — no-drop on a standard server and
tradeable on FV. Both match what a screenshot of each showed.

# What ships, and what does not

Every row carries `source`, and the rows also carry the submitter and the
verifier the file named -- 51 and 29 handles, which are real people. None of
it is served: no page renders it, no API field carries it, and the database
is not reachable over HTTP.

It is still kept out of the deployed file. `deploy/deploy.sh --data` strips
`submitter`, `verified_by` and `source` from a copy and ships that, because
the deployed database sits on a public server's disk and "nothing reads it"
is a weaker promise than "it is not there" -- a backup, or one `file_server`
line in the Caddyfile, would publish it without anybody revisiting the
question.

The local database keeps all three. A number is worth more when it can say
who established it, and that value is entirely internal. So keep passing
--source; it is not going anywhere public.

Usage:
    tools/import-item-catalogue.py items.txt --game eq \\
        --source "MQ2LinkDB items.txt, redguides.com" -o item-catalogue.json
"""

import argparse
import json
import sys

# The columns worth carrying, named as eqdb names things. Everything else in
# the file's 315 stays in the file: unknown offsets, per-slot augment
# scratch, mount and familiar internals, and the placement fields.
STATS = {
    "ac": "ac", "hp": "hp", "mana": "mana", "endurance": "endurance",
    "astr": "str", "asta": "sta", "aagi": "agi", "adex": "dex",
    "awis": "wis", "aint": "int", "acha": "cha",
    "heroic_str": "heroic_str", "heroic_sta": "heroic_sta",
    "heroic_agi": "heroic_agi", "heroic_dex": "heroic_dex",
    "heroic_wis": "heroic_wis", "heroic_int": "heroic_int",
    "heroic_cha": "heroic_cha",
    "mr": "magic", "fr": "fire", "cr": "cold", "dr": "disease",
    "pr": "poison", "svcorruption": "corruption",
    "attack": "attack", "regen": "hp_regen", "manaregen": "mana_regen",
    "enduranceregen": "end_regen", "haste": "haste",
    "healamt": "heal_amount", "spelldmg": "spell_damage",
    "clairvoyance": "clairvoyance", "damage": "damage", "delay": "delay",
    "therange": "range", "backstabdmg": "backstab_damage",
}

# Spell references. These join to the spell tables on id, which is how an
# item page can name the effect rather than printing a number.
EFFECTS = ["clickeffect", "proceffect", "worneffect", "focuseffect",
           "scrolleffect", "bardeffect"]


def num(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        try:
            return int(float(v))
        except (TypeError, ValueError):
            return 0


def item_row(iid, name, g, game):
    """One catalogue row from a source row, where g(column) gives a column's
    text and "" for a column the source lacks. Shared with
    tools/catalogue-add-collected.py: the collector's item records carry the
    same column names, so they go through exactly this."""
    stats = {}
    for col, label in STATS.items():
        v = num(g(col))
        if v:
            stats[label] = v

    effects = {}
    for col in EFFECTS:
        v = num(g(col))
        # -1 is the file's "none"; 0 is too, for the ones that use it.
        if v > 0:
            effects[col.replace("effect", "")] = v

    return {
        "id": iid,
        "name": name,
        "game": game,
        "lore": g("lore"),
        "icon": num(g("icon")),
        "itemtype": num(g("itemtype")),
        "slots": num(g("slots")),
        "size": num(g("size")),
        # Tenths of a stone in the file; the client shows 7.2 for 72.
        "weight": num(g("weight")),
        "req_level": num(g("reqlevel")),
        "rec_level": num(g("reclevel")),
        "classes": num(g("classes")),
        "races": num(g("races")),
        "stack_size": num(g("stacksize")),
        # See the module docstring: nodrop is inverted, fvnodrop is not.
        "no_drop": num(g("nodrop")) == 0,
        "no_drop_fv": num(g("fvnodrop")) == 1,
        # Inverted, like nodrop. 142,844 items read 1 and the handful
        # that read 0 are the summoned and temporary ones — 214 of the
        # 224 items whose name starts "Summoned:" read 0. Taken at face
        # value this marked almost every item in EverQuest NO RENT.
        "no_rent": num(g("norent")) == 0,
        "magic": num(g("magic")) == 1,
        "attunable": num(g("attunable")) == 1,
        "prestige": num(g("prestige")) == 1,
        "heirloom": num(g("heirloom")) == 1,
        "tradeskills": num(g("tradeskills")) == 1,
        "stats": stats,
        "effects": effects,
        "augslots": [num(g(f"augslot{i}type")) for i in range(1, 7)],
        # The collection's own attribution, kept rather than stripped.
        "submitter": g("submitter"),
        "verified": g("verified"),
        "verified_by": g("verifiedby"),
        "collected": g("updated") or g("created"),
    }


def main():
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("items", help="the catalogue, pipe separated with a header")
    ap.add_argument("--game", default="unknown")
    ap.add_argument("--source", required=True,
                    help="where this came from, carried onto every row. Kept "
                         "locally and stripped from the copy deploy.sh ships "
                         "-- see the note above")
    ap.add_argument("-o", "--out", default="item-catalogue.json")
    args = ap.parse_args()

    f = open(args.items, errors="replace")
    hdr = f.readline().rstrip("\n").split("|")
    idx = {n: i for i, n in enumerate(hdr)}
    for needed in ("id", "name", "nodrop", "fvnodrop"):
        if needed not in idx:
            print(f"import-item-catalogue: no {needed!r} column; this is not "
                  f"the format this reads", file=sys.stderr)
            return 1

    rows, short, seen = [], 0, set()
    for line in f:
        p = line.rstrip("\n").split("|")
        if len(p) < len(hdr):
            short += 1
            continue
        iid = num(p[idx["id"]])
        name = p[idx["name"]].strip()
        if not iid or not name:
            continue
        if iid in seen:
            continue
        seen.add(iid)

        def g(col):
            return p[idx[col]] if col in idx else ""

        rows.append(item_row(iid, name, g, args.game))

    out = {
        "note": (
            "A community item catalogue, not an observation. Every row says "
            "where it came from and who submitted and verified it. eqdb keeps "
            "this as a reference and shows a row only for an item it has "
            "independently met, through an inventory dump, a tooltip or a "
            "log — the catalogue explains an item that is already known to "
            "exist and never introduces one."
        ),
        "source": args.source,
        "game": args.game,
        "items": rows,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, ensure_ascii=False)

    submitters = len({r["submitter"] for r in rows if r["submitter"]})
    with_stats = sum(1 for r in rows if r["stats"])
    with_fx = sum(1 for r in rows if r["effects"])
    print(f"{len(rows)} items -> {args.out}")
    print(f"  {with_stats} carry stats, {with_fx} carry a spell effect")
    print(f"  {submitters} submitters named in the collection")
    if short:
        print(f"  {short} row(s) had too few columns and were skipped",
              file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
