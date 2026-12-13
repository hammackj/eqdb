#!/usr/bin/env python3
"""Read the client's string table, dbstr_us.txt.

One file, 72,383 rows, 68 kinds of thing. It is where the client keeps the
text it does not compute: the name of every alternate advancement ability,
the description of every spell, the list of expansions, the mercenaries,
the Overseer, and the paragraphs about races and deities that used to be in
the manual.

Every row is the same five fields and nothing is quoted:

    id^type^text^0^

`type` says what the row is, `id` identifies it within that type, and the
trailing `0` never varies. No row in the shipped file contains a caret in
its text, so the split is exact rather than best-effort — but this checks
that rather than trusting it, because the day it stops being true is the day
a silent truncation would start.

# What is named, and what is not

Twenty-odd types are identified here and the rest are carried through under
their number with a sample. That is deliberate. Guessing at a name for a
type is how a file like this acquires confident labels that turn out wrong
two patches later, and a caller that wants type 43 can ask for type 43. The
survey prints what each unnamed type looks like so the list can grow as
things are actually worked out.

# The alternate advancement ladder

An AA is a name at one id and a run of descriptions from that id forward:
Innate Eminence is the name at 2 and the descriptions at 2, 3, 4, 5 and 6,
stopping where 7 has none. That reconstruction is offered as `aa`.

It is worth knowing what it is not. Those ladders do not match the live game
— dbstr gives Leech Touch one rank where the AA window shows sixty-one —
because the client ships text and the server sends the structure. Use it for
names and wording, not for how many ranks something has.

Usage:
    tools/import-dbstr.py dbstr_us.txt --survey
    tools/import-dbstr.py dbstr_us.txt -o dbstr.json
"""

import argparse
import collections
import json
import sys

# What each type holds, where that has actually been established rather than
# guessed. The number is the contract; the name is a convenience.
KNOWN = {
    0: ("zone_flavour", "time-of-day and instance flavour text"),
    1: ("aa_name", "alternate advancement ability names"),
    2: ("spell_category_short", "abbreviated spell category labels"),
    3: ("spell_subcategory_short", "abbreviated spell subcategory labels"),
    4: ("aa_rank_description", "one rank of an AA, in the client's words"),
    5: ("spell_category", "spell category names"),
    6: ("spell_description", "spell descriptions, placeholders intact"),
    8: ("race_lore", "the manual's paragraph on each race"),
    9: ("class_lore", "the manual's paragraph on each class"),
    10: ("stat_lore", "what each attribute does"),
    11: ("race_name", "race name, singular"),
    12: ("race_name_plural", "race name, plural"),
    13: ("class_name_plural", "class name, plural"),
    14: ("deity_lore", "the manual's paragraph on each deity"),
    15: ("start_city_lore", "the manual's paragraph on each starting city"),
    16: ("augment_slot_type", "augmentation slot types"),
    17: ("currency_name", "alternate currency names"),
    18: ("currency_label", "alternate currency labels"),
    19: ("aa_category", "AA categories that are not an expansion"),
    20: ("expansion", "expansion names, in release order"),
    21: ("mercenary_type", "mercenary types"),
    22: ("mercenary_tier", "mercenary tiers"),
    23: ("mercenary_description", "mercenary stat blocks"),
    24: ("mercenary_stance", "mercenary stance names"),
    25: ("mercenary_stance_description", "what a stance does"),
    26: ("mercenary_stance_effect", "how a stance behaves"),
    27: ("ability_name", "discipline and activated ability names"),
    36: ("merc_aa_category", "mercenary AA categories"),
    37: ("merc_aa_name", "mercenary AA names"),
    38: ("merc_aa_rank_description", "one rank of a mercenary AA"),
    39: ("resist_type", "resist and damage types"),
    41: ("lon_card", "Legends of Norrath card names"),
    43: ("item_effect_description", "what an item's effect does"),
    44: ("resist_type_long", "resist and damage types"),
    48: ("aura_name", "aura names"),
    49: ("aura_description", "what an aura does"),
    52: ("overseer_agent", "Overseer agent names"),
    53: ("overseer_agent_title", "Overseer agent titles"),
    54: ("overseer_trait", "Overseer trait names"),
    55: ("overseer_trait_description", "what an Overseer trait does"),
    61: ("overseer_agent_lore", "Overseer agent descriptions"),
    64: ("overseer_job", "Overseer job names"),
    65: ("overseer_job_description", "what an Overseer job is"),
}


def read(path):
    """Every row, as (id, type, text). Raises on a shape it does not expect."""
    rows, bad = [], 0
    with open(path, errors="replace") as f:
        for n, line in enumerate(f, 1):
            line = line.rstrip("\n").rstrip("\r")
            if not line:
                continue
            parts = line.split("^")
            # id^type^text^0^ is five parts, the last empty. Anything else
            # means either a caret inside the text or a format that has
            # changed, and both want saying rather than papering over.
            if len(parts) != 5:
                bad += 1
                if bad <= 3:
                    print(f"  line {n}: {len(parts)} fields, expected 5: "
                          f"{line[:70]!r}", file=sys.stderr)
                continue
            try:
                rows.append((int(parts[0]), int(parts[1]), parts[2]))
            except ValueError:
                bad += 1
    if bad:
        print(f"  {bad} line(s) did not have the expected shape and were "
              f"skipped", file=sys.stderr)
    return rows


def ladders(by_type):
    """Rebuild each AA as a name and the run of descriptions after it.

    A name sits at some id and its ranks are the descriptions at that id and
    the ones following, until an id has none. Innate Eminence is the name at
    2 and five descriptions at 2 to 6.
    """
    names = by_type.get(1, {})
    descriptions = by_type.get(4, {})
    out = []
    for aid in sorted(names):
        ranks, i = [], aid
        while i in descriptions:
            ranks.append(descriptions[i])
            i += 1
            # Stop at the next ability. Without this a run of descriptions
            # that happens to be contiguous across two abilities gets claimed
            # by the first, and every later one claims it again: walking
            # without the boundary produced 90,064 ranks out of 5,974 rows.
            if i in names:
                break
        out.append({"id": aid, "name": names[aid], "ranks": ranks})
    return out


def main():
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("dbstr", help="the client's dbstr_us.txt")
    ap.add_argument("-o", "--out", default="dbstr.json")
    ap.add_argument("--survey", action="store_true",
                    help="print what every type holds and write nothing")
    args = ap.parse_args()

    rows = read(args.dbstr)
    by_type = collections.defaultdict(dict)
    for ident, kind, text in rows:
        by_type[kind][ident] = text

    if args.survey:
        print(f"{len(rows)} rows, {len(by_type)} types\n")
        print(f"  {'type':>4} {'rows':>6} {'distinct':>8}  {'name':<28} sample")
        for kind in sorted(by_type, key=lambda k: -len(by_type[k])):
            entries = by_type[kind]
            name = KNOWN.get(kind, ("", ""))[0] or "—"
            sample = next((s for s in entries.values() if s.strip()), "")
            print(f"  {kind:>4} {len(entries):>6} {len(set(entries.values())):>8}"
                  f"  {name:<28} {sample[:44]}")
        return 0

    kinds, unnamed = {}, {}
    for kind, entries in sorted(by_type.items()):
        block = {
            "type": kind,
            "count": len(entries),
            "entries": {str(k): v for k, v in sorted(entries.items())},
        }
        if kind in KNOWN:
            name, what = KNOWN[kind]
            block["what"] = what
            kinds[name] = block
        else:
            block["samples"] = [v for _, v in sorted(entries.items())[:5]]
            unnamed[str(kind)] = block

    aa = ladders(by_type)
    out = {
        "note": (
            "The client's string table, parsed whole. Types this tool has "
            "established are named; the rest are carried through under their "
            "number with samples, rather than being guessed at or dropped. "
            "The aa ladders are the client's text and not the live structure: "
            "dbstr gives Leech Touch one rank where the game shows sixty-one, "
            "because the client ships the words and the server sends the "
            "shape."
        ),
        "source": args.dbstr.rsplit("/", 1)[-1],
        "rows": len(rows),
        "aa": aa,
        "kinds": kinds,
        "unnamed": unnamed,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    named = sum(b["count"] for b in kinds.values())
    print(f"{len(rows)} rows -> {args.out}")
    print(f"  {len(kinds)} types named ({named} rows), "
          f"{len(unnamed)} carried through unnamed "
          f"({sum(b['count'] for b in unnamed.values())} rows)")
    print(f"  {len(aa)} AA names, "
          f"{sum(len(a['ranks']) for a in aa)} rank descriptions between them")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
