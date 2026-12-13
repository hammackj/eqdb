#!/usr/bin/env python3
"""Read levels and rare markers out of consider lines.

Considering something prints one line that carries three separate things:

    A noxious spider - a rare creature - scowls at you, ready to attack
      -- looks like it would wipe the floor with you! (Lvl: 45)

    Sergeant Slate glares at you threateningly
      -- he appears to be quite formidable. (Lvl: 41)

Two of them are facts about the creature and are taken:

  * **Level.** Nothing else in a log states it. A creature's level is not in
    its death message, its loot, or its melee, so this line is the only place
    it appears at all.

  * **Rare.** The client interjects "- a rare creature -" between the name
    and the attitude. Its absence is weaker evidence than its presence: a
    creature seen once as ordinary may still have a rare version, so an
    unmarked creature is recorded as "not seen rare" rather than "common".

The third is not taken. The attitude — scowling, glowering, regarding you
indifferently — is a function of *your* faction standing, not of the
creature, and would change for a different character. It belongs with the
progress this project already leaves behind.

Levels are kept per value rather than averaged: one name can cover spawns at
several levels, and a mean of 30 and 41 describes neither.

Usage:
    tools/import-consider.py LOGFILE [-o consider.json] [--game eql]
"""

import argparse
import collections
import json
import re
import sys

STAMP = re.compile(r"^\[[^\]]{10,40}\]\s*")
# <name>[ - a rare creature -] <attitude> -- <difficulty> (Lvl: N)
CONSIDER = re.compile(
    r"^(?P<name>.+?)"
    r"(?P<rare>\s+-\s+a rare creature\s+-\s+|\s+)"
    r"(?:scowls|glowers|glares|regards|judges|looks|kindly|warmly|amiably|con)"
    r".*?--.*?\(Lvl:\s*(?P<level>\d+)\)\s*$"
)


def strip_article(name):
    """Match the parser's convention, which files creatures without one."""
    n = name.strip()
    for a in ("a ", "an ", "A ", "An "):
        if n.startswith(a):
            return n[len(a):]
    return n


def parse(lines):
    seen = collections.defaultdict(lambda: {"levels": collections.Counter(), "rare": False})
    display = {}
    for raw in lines:
        line = STAMP.sub("", raw)
        m = CONSIDER.match(line)
        if not m:
            continue
        name = strip_article(m.group("name"))
        if not name or len(name) > 64:
            continue
        key = name.lower()
        display.setdefault(key, name)
        seen[key]["levels"][int(m.group("level"))] += 1
        if "rare creature" in m.group("rare"):
            seen[key]["rare"] = True
    return seen, display


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("log")
    ap.add_argument("-o", "--out", default="consider.json")
    ap.add_argument("--game", default="unknown")
    args = ap.parse_args()

    with open(args.log, errors="replace") as f:
        lines = f.read().splitlines()
    seen, display = parse(lines)

    rows = []
    for key, d in sorted(seen.items()):
        rows.append({
            "creature": display[key],
            "game": args.game,
            "levels": [{"level": lv, "times": n} for lv, n in sorted(d["levels"].items())],
            "rare": d["rare"],
            "considers": sum(d["levels"].values()),
        })

    out = {
        "note": (
            "Levels and rare markers read from consider lines, which are the "
            "only place a log states a creature's level. The attitude in the "
            "same line is the observer's faction standing and is not carried. "
            "An unmarked creature is one nobody has seen a rare version of, "
            "which is not the same as one that has none."
        ),
        "source": args.log.rsplit("/", 1)[-1],
        "considers": rows,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    rare = sum(1 for r in rows if r["rare"])
    multi = sum(1 for r in rows if len(r["levels"]) > 1)
    print(f"{len(rows)} creatures considered -> {args.out}")
    print(f"  {sum(r['considers'] for r in rows)} consider lines, {rare} marked rare")
    print(f"  {multi} seen at more than one level")
    return 0


if __name__ == "__main__":
    sys.exit(main())
