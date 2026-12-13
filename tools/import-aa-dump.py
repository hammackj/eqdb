#!/usr/bin/env python3
"""Read the alternate advancement catalogue the client prints into a log.

Asking the client to list your abilities writes a block like this:

    Ability #119: Mental Clarity
    Description: This passive ability increases your mana regeneration by 1 point.
    Cost per Level: 2
    Ability #119: Mental Clarity
    Description: This passive ability increases your mana regeneration by 2 points.
    Cost per Level: 3

which is a better source than the wiki page eqdb has been using, in three
ways:

  * **It has ids.** The wiki names abilities and nothing else, so two
    abilities that share a name are one row and a rename loses the history.
    The client gives `#119`, which is the ability's actual identity.
  * **It has every rank's cost.** The wiki prints `?` where nobody filled the
    table in, and those gaps are exactly the ranks nobody has bought. Here
    each rank appears as its own block with its own cost.
  * **It has every rank's description.** Mental Clarity rank 1 restores one
    point of mana and rank 2 restores two, which the single wiki sentence
    cannot say.

# Reading it back out of a log

The blocks are printed at whatever moment the command was run, interleaved
with whatever else was happening — the first dump in the test log lands in
the middle of a fight. Three things make that survivable:

  * A block is three consecutive parts in a fixed order, so the parser is a
    small state machine rather than a search.
  * A description can wrap onto a line the client does not stamp. An
    unstamped line is therefore a continuation and is appended, which is the
    only reason Healing Gift's second sentence is not lost.
  * Anything else between the parts abandons the block rather than letting an
    ability collect the next cost that happens along.

# Rank is not a number the client prints

The obvious reading — the nth appearance of an ability in a dump is its nth
rank — is wrong, and wrong in a way that quietly imports character
progression into a reference page. **The client lists only the ranks you can
still buy.** Healing Adept reads 2 and 4 in the first dump and 4 and 6 in a
later one, because a rank was purchased in between; taking position at face
value files the same rank as rank 1 three times with three different costs.

What is stable is the description. It states the magnitude — 2%, then 5%,
then 10% — and across five dumps 127 distinct (ability, description) pairs
carried exactly one cost each, with no exceptions. So a rank is identified by
its description, and its cost travels with it.

Ordering them cannot use cost either: Unbound Wrath has three ranks that all
cost nothing. But within any one dump the ranks do appear in ascending order,
so each dump contributes a fragment of the ladder — [2%, 5%] from one, [5%,
10%] from another — and chaining the fragments reconstructs the whole of it.
An edge is only drawn where the cost does not fall, because two listings
close enough together to look like one would otherwise chain the end of the
first to the start of the second.

Where two fragments never overlap, and so cannot be chained, cost breaks the
tie: Mental Clarity was seen at 1 and 2 points of regeneration in one set of
dumps and at 3 and 4 in another, with nothing joining them, and its costs of
2, 3, 4 and 5 put the four in the order the descriptions confirm.

The numbering that comes out is a position in the **observed** ladder. A rank
bought before the first dump was never listed in any of them and is simply
missing, which would shift everything after it down by one. That is why the
number is reported as an observed position rather than as the ability's rank,
and why the wiki catalogue is still worth having beside it: it knows how many
ranks there are.

Usage:
    tools/import-aa-dump.py LOGFILE [-o aa-dump.json] [--game eql]
"""

import argparse
import collections
import json
import re
import sys

STAMP = re.compile(r"^\[([^\]]{10,40})\]\s*")
# A class marker, typed in game before running the listing:
#
#     /say AA: Shadowknight
#
# The client's listing says which abilities a character can buy and never
# says what that character is, so without this the class has to be carried
# in a filename and hoped for. Said out loud it is in the log, beside the
# dump it describes, and sixteen of these are one afternoon's work rather
# than sixteen careful file names.
CLASSMARK = re.compile(r"^You say, 'AA:?\s+(?P<class>[A-Za-z ]{2,20})'\s*$", re.I)

# What the site calls each class, and what somebody is likely to type.
CLASSES = [
    "Bard", "Beastlord", "Berserker", "Cleric", "Druid", "Enchanter",
    "Magician", "Monk", "Necromancer", "Paladin", "Ranger", "Rogue",
    "Shadowknight", "Shaman", "Warrior", "Wizard",
]
ALIASES = {
    "brd": "Bard", "bst": "Beastlord", "bl": "Beastlord", "ber": "Berserker",
    "brs": "Berserker", "clr": "Cleric", "dru": "Druid", "enc": "Enchanter",
    "chanter": "Enchanter", "mag": "Magician", "mage": "Magician",
    "mnk": "Monk", "nec": "Necromancer", "necro": "Necromancer",
    "pal": "Paladin", "pally": "Paladin", "rng": "Ranger", "rog": "Rogue",
    "sk": "Shadowknight", "shd": "Shadowknight", "shadow knight": "Shadowknight",
    "shm": "Shaman", "war": "Warrior", "wiz": "Wizard",
}
ALIASES.update({c.lower(): c for c in CLASSES})


def class_name(raw):
    """A typed class to the site's spelling, or None if it is not one."""
    return ALIASES.get(" ".join(raw.split()).strip().lower())
ABILITY = re.compile(r"^Ability #(?P<id>\d+):\s*(?P<name>.+?)\s*$")
DESCRIPTION = re.compile(r"^Description:\s*(?P<text>.*?)\s*$")
COST = re.compile(r"^Cost per Level:\s*(?P<cost>-?\d+)\s*$")

# Two dumps of the same catalogue, minutes apart, are two statements about
# the same thing. Two lines of one dump are never this far apart: the client
# writes the whole list in one go, inside a single second.
NEW_DUMP_SECONDS = 120

MONTHS = {m: i for i, m in enumerate(
    "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split(), 1)}


def stamp_seconds(text):
    """A rough ordering key from the client's timestamp.

    Only differences matter here, and only against a two-minute threshold, so
    this deliberately does not care about time zones or month lengths.
    """
    # "Sat Aug 01 11:41:20 2026"
    parts = text.split()
    if len(parts) != 5:
        return None
    try:
        month = MONTHS[parts[1]]
        day = int(parts[2])
        h, m, s = (int(x) for x in parts[3].split(":"))
        year = int(parts[4])
    except (KeyError, ValueError):
        return None
    return ((year * 12 + month) * 31 + day) * 86400 + h * 3600 + m * 60 + s


def parse(lines, default_class=None):
    """Every dump in the log, each a list of (id, name, description, cost).

    Each entry carries the class in force when it was printed, which is the
    last `/say AA: <class>` before it, or `default_class` where the dump
    predates the marker convention.
    """
    dumps = []
    current = []
    in_force = default_class
    unknown_marks = []
    last_at = None
    pending = None       # the ability whose description we are still reading
    description = []

    def close():
        """Finish the ability being read, if it got as far as a cost."""
        nonlocal pending, description
        pending, description = None, []

    for raw in lines:
        m = STAMP.match(raw)
        stamped = m is not None
        at = stamp_seconds(m.group(1)) if m else None
        line = raw[m.end():] if m else raw

        # An unstamped line continues whatever the last stamped one said. It
        # is the only way a two-sentence description survives.
        if not stamped:
            if pending is not None and description is not None:
                text = line.strip()
                if text:
                    description.append(text)
            continue

        mark = CLASSMARK.match(line)
        if mark:
            said = mark.group("class")
            named = class_name(said)
            if named:
                # A marker starts a new dump even when the last one was
                # seconds ago: two classes back to back are two listings,
                # whatever the clock says.
                if current:
                    dumps.append(current)
                    current = []
                in_force = named
            else:
                unknown_marks.append(said.strip())
            close()
            continue

        ability = ABILITY.match(line)
        if ability:
            if last_at is not None and at is not None \
                    and at - last_at > NEW_DUMP_SECONDS and current:
                dumps.append(current)
                current = []
            last_at = at if at is not None else last_at
            close()
            pending = (int(ability.group("id")), ability.group("name"))
            description = []
            continue

        if pending is None:
            continue

        desc = DESCRIPTION.match(line)
        if desc:
            last_at = at if at is not None else last_at
            description = [desc.group("text")] if desc.group("text") else []
            continue

        cost = COST.match(line)
        if cost:
            last_at = at if at is not None else last_at
            ability_id, name = pending
            current.append({
                "ability_id": ability_id,
                "name": name,
                "description": " ".join(description).strip(),
                "cost": int(cost.group("cost")),
                "class": in_force,
            })
            close()
            continue

        # Anything else means the block was interrupted — combat, chat, a
        # zone line. The ability is abandoned rather than being given the
        # next cost that happens along.
        close()

    if current:
        dumps.append(current)
    for said in sorted(set(unknown_marks)):
        print(f"  ignoring marker {said!r}: not a class name", file=sys.stderr)
    return dumps


def ladder(aid, descriptions, after, cost_of):
    """Put one ability's ranks in order from the fragments the dumps gave.

    A plain topological sort. `after[(aid, x)]` holds the ranks some dump
    showed immediately before `x`, and a rank is emitted once everything
    before it has been.

    Ranks the fragments never connect are ordered by cost, which is what
    puts Mental Clarity's four ranks in the right order: two dumps showed 1
    and 2 points of regeneration, two later ones showed 3 and 4, and nothing
    joins the pairs. Ties in cost fall back to the description, so two runs
    over the same log always agree.
    """
    remaining = set(descriptions)
    done, out = set(), []
    while remaining:
        ready = sorted(
            (d for d in remaining
             if not (after[(aid, d)] & remaining) or after[(aid, d)] <= done),
            key=lambda d: (cost_of.get((aid, d), 0), d),
        )
        if not ready:
            # A cycle means two dumps disagreed about which rank came first,
            # which should not happen. Emit the rest in a stable order rather
            # than looping, so a surprise degrades instead of hanging.
            out.extend(sorted(remaining, key=lambda d: (cost_of.get((aid, d), 0), d)))
            break
        # One at a time, not the whole ready set. Emitting a batch orders it
        # internally by cost, which is wrong the moment two chains interleave:
        # Mental Clarity's 1-point and 3-point ranks are both ready at the
        # start, and taking both puts 3 points ahead of the 2 that unlocks
        # only after 1 is emitted.
        chosen = ready[0]
        out.append(chosen)
        done.add(chosen)
        remaining.discard(chosen)
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("log", nargs="+")
    ap.add_argument("-o", "--out", default="aa-dump.json")
    ap.add_argument("--class", dest="klass", default=None, type=class_name,
                    help="the class these dumps came from, for logs recorded "
                         "before the /say AA: marker convention. A marker in "
                         "the log wins over this.")
    ap.add_argument("--window", help="an aa-window.json from "
                    "tools/import-aa-window.py, whose tab becomes this "
                    "ability's category and whose Category column — which "
                    "holds expansion names — becomes its expansion")
    ap.add_argument("--game", default="unknown",
                    help="which game the log is from; never inferred")
    args = ap.parse_args()

    # Several logs pool into one set of dumps rather than being imported
    # separately, because the ladder is rebuilt by chaining fragments and a
    # fragment from another character is as good as one from this character's
    # own past. It is usually better: a level 130 shadowknight and a level 75
    # one can still buy different ranks of the same ability, and between them
    # they show 246 ranks that neither shows alone.
    dumps = []
    for path in args.log:
        with open(path, errors="replace") as f:
            dumps.extend(parse(f.read().splitlines(), args.klass))

    # A rank is identified by its description, never by where it appeared.
    # (ability_id, description) -> the cost every dump agreed on.
    cost_of = {}
    conflicts = []
    names = {}
    # Which classes were seen able to buy each ability. A set, because one
    # ability is commonly on several classes' lists and each dump only ever
    # proves the one it was taken from.
    classes_of = collections.defaultdict(set)
    for dump in dumps:
        for entry in dump:
            key = (entry["ability_id"], entry["description"])
            names.setdefault(entry["ability_id"], entry["name"])
            if entry.get("class"):
                classes_of[entry["ability_id"]].add(entry["class"])
            if key in cost_of and cost_of[key] != entry["cost"]:
                # The same rank at two prices. A patch between the dumps is
                # the likeliest cause, and choosing one would publish a
                # number that is either stale or premature.
                conflicts.append({
                    "ability_id": entry["ability_id"],
                    "name": entry["name"],
                    "description": entry["description"],
                    "costs": sorted({cost_of[key], entry["cost"]}),
                })
                continue
            cost_of[key] = entry["cost"]

    # Within one dump an ability's ranks are in ascending order, so each dump
    # contributes a fragment of the ladder. Chaining the fragments recovers
    # the order without ever asking what anybody had bought.
    after = collections.defaultdict(set)
    ranks_of = collections.defaultdict(set)
    for dump in dumps:
        run = collections.defaultdict(list)
        for entry in dump:
            run[entry["ability_id"]].append(entry["description"])
        for aid, seq in run.items():
            ranks_of[aid].update(seq)
            for earlier, later in zip(seq, seq[1:]):
                if earlier == later:
                    continue
                # A rank never costs less than the one before it. A drop
                # means the catalogue was listed twice close enough together
                # that the time gap did not separate them, and the "next"
                # rank is really the first rank of the second listing.
                # Chaining across that boundary is how Steadfast Will ended
                # up with its 90% rank ahead of its 80% one.
                if cost_of.get((aid, later), 0) < cost_of.get((aid, earlier), 0):
                    continue
                after[(aid, later)].add(earlier)

    rows = []
    # The window's reading of the same abilities, if there is one. Its tab is
    # what the catalogue has always called a category — General, Archetype,
    # Class, Special — and its own Category column is something else again:
    # the expansion an ability arrived in. Two different facts that happen to
    # share a word, kept apart rather than one overwriting the other.
    window = {}
    if args.window:
        with open(args.window, encoding="utf-8") as f:
            window = {a["name"]: a for a in json.load(f).get("abilities", [])}

    for aid in sorted(ranks_of):
        order = ladder(aid, ranks_of[aid], after, cost_of)
        ranks = [
            {
                "rank": i + 1,
                "cost": cost_of[(aid, d)],
                "description": d,
            }
            for i, d in enumerate(order)
            if (aid, d) in cost_of
        ]
        seen_in_window = window.get(names[aid], {})
        rows.append({
            "ability_id": aid,
            "name": names[aid],
            "game": args.game,
            "category": seen_in_window.get("tab", ""),
            "expansion": seen_in_window.get("category", ""),
            # The window's Cur/Max, which is the ability's real rank count.
            # A dump lists the next rank or two a character can buy and never
            # the whole ladder, so without this a sixty-one rank ability
            # reports as having the two that were seen.
            "ranks_total": seen_in_window.get("ranks", 0),
            # Only classes a dump actually showed. An empty list means the
            # dumps carried no marker, not that no class can buy it.
            "classes": sorted(classes_of.get(aid, ())),
            "ranks": ranks,
            # Every rank's cost in ladder order — the thing the wiki
            # catalogue prints as "?" for any rank nobody has bought.
            "costs": [r["cost"] for r in ranks],
        })

    out = {
        "note": (
            "The alternate advancement catalogue as the client itself printed "
            "it. Each block is one rank of one ability, with that rank's own "
            "cost and its own description. rank is the position of the block "
            "within a dump, since the client does not number them. Where two "
            "dumps disagree about a rank it is left out and reported as a "
            "conflict rather than resolved, because the likeliest cause is a "
            "patch between them. Nothing here says what anybody bought."
        ),
        "source": [p.rsplit("/", 1)[-1] for p in args.log],
        "dumps": len(dumps),
        "abilities": rows,
        "conflicts": conflicts,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    ranks = sum(len(r["ranks"]) for r in rows)
    described = sum(1 for r in rows for k in r["ranks"] if k["description"])
    print(f"{len(rows)} abilities over {ranks} ranks -> {args.out}")
    print(f"  from {len(dumps)} dump(s); {described} ranks carry a description")
    if args.window:
        got = sum(1 for r in rows if r["category"])
        print(f"  {got} of {len(rows)} carry a category from the window")
    seen = sorted({c for r in rows for c in r["classes"]})
    if seen:
        print(f"  classes: {', '.join(seen)}")
    else:
        print("  no class marker seen — say 'AA: <class>' before /alt list, "
              "or pass --class", file=sys.stderr)
    if conflicts:
        print(f"  {len(conflicts)} rank(s) priced differently by two dumps:")
        for c in conflicts[:5]:
            print(f"    #{c['ability_id']} {c['name']}: costs {c['costs']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
