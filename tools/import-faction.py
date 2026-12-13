#!/usr/bin/env python3
"""Work out which creatures move which factions, from a log.

The client prints faction adjustments one line per faction, and — this is the
part that makes attribution possible — it prints them *before* the death
message they belong to, not after:

    Your faction standing with Guardians of the Vale has been adjusted by 5.
    Your faction standing with Ashen Order has been adjusted by 5.
    You gain experience! (0.242%)
    You receive 1 copper from the corpse.
    You have slain orc pawn!

So a run of adjacent faction lines is attributed to the next death message
within a few lines. Looking backwards instead finds the wrong kill or none at
all: on a real log that rule attributes 171 bursts out of 5,061, where
looking forward attributes 3,045.

The rest are not kills, and most of them are hand-ins. Those the client does
announce, and it announces them the other way round — the offer first, then
the thanks and the faction:

    You offered 200 Small Piece of High Quality Ore to Crusader Iktra.
    Crusader Iktra says, 'Thank you, Ogre...'
    Your faction standing with New Sebilisian Expedition has been adjusted by 10.

So a burst with no death after it is attributed backwards instead, to the
offer still standing. Order matters: the kill rule is tried first, because a
hand-in made in the middle of a fight would otherwise collect the fight's
faction. On a real log that split leaves six bursts out of five thousand
unaccounted for, against two thousand before hand-ins were read at all.

What this makes answerable is the question a quest page actually gets asked —
not how much faction somebody earned, but what each item is worth. Metal Bits
move New Sebilisian Expedition by 5 a time and a Small Piece of High Quality
Ore by 10, and that is a fact about the two items rather than about anyone's
afternoon. The *counts* are a floor: the client collapses repeated messages,
so 400 bits produced 60 acknowledgements and the total is understated.

A burst with neither a death after it nor an offer before it is left alone.

Where this belongs, eventually: norrlog already has a typed Faction event
and an NPC tracker that ties faction to trades. Correlating it with deaths is
the same kind of work and would be better done there, once, against the event
stream rather than here against the text. This is the short path to the data,
not the right home for it.

Usage:
    tools/import-faction.py LOGFILE [-o faction.json] [--game eql]
"""

import argparse
import calendar
import collections
import json
import re
import sys
import time

# Every line opens with "[Thu Jul 30 11:08:54 2026] ". It has to come off
# before anything else is matched: a pattern anchored at the start of the
# line otherwise captures the timestamp as part of whatever it is reading,
# which is exactly how "[Fri Aug 07 10:55:46 2026] A dar ghoul knight" once
# became a creature in its own right.
STAMP = re.compile(r"^\[[^\]]{10,40}\]\s*")

FACTION = re.compile(r"Your faction standing with (.+?) has been adjusted by (-?\d+)\.")
# "You have slain X!" is only printed for your own killing blow; the other
# form covers a group-mate's, and is anchored because the victim's name opens
# the line — which is why the timestamp must already be gone.
SLAIN = re.compile(r"You have slain (.+?)!")
SLAIN_BY = re.compile(r"^(.+?) has been slain by (.+?)!")
# The zone matters as much as the creature. An orc centurion in West
# Commonlands moves Freeport's factions; one in Crushbone, with the same name
# and a different faction table entirely, moves Faydwer's. Pooling them
# invents a creature that moves nine factions when neither does.
ENTERED = re.compile(r"^You have entered (.+?)\.\s*$")
# The client reuses "You have entered ..." for rule announcements that are not
# places at all — "an area where Bind Affinity is allowed" is the one this log
# carries. Taking it as a zone files kills under a zone that does not exist
# and splits a real one's tally in two.
NOT_A_ZONE = re.compile(r"^an? (?:area|zone)\b", re.I)
# How far past a burst to look for the death that caused it. The lines
# between are experience, coin and the corpse's parting words.
LOOKAHEAD = 8
# Handing something to an NPC. The count is what the client stacked into one
# offer, so "You offered 400 Metal Bits" is four hundred items in one gesture
# and not four hundred gestures.
OFFERED = re.compile(
    r"^You offered (?:(?P<count>\d+) )?(?P<item>.+?) to (?P<npc>.+?)\.\s*$"
)
# How long after an offer its faction can still be arriving. A four-hundred
# item hand-in is acknowledged one line at a time and takes a while; an hour
# later is a different event.
TURNIN_WINDOW = 300
# The client's timestamp: "[Thu Jul 30 11:08:54 2026]".
CLOCK = re.compile(r"^\[([^\]]{10,40})\]\s*")
TIME_FORMAT = "%a %b %d %H:%M:%S %Y"


def clock(line):
    """The line's timestamp and the line with it removed.

    Returns `None` for the time if the stamp is missing or unreadable, which
    only weakens the turn-in window: an unstamped line is never used to close
    one.
    """
    m = CLOCK.match(line)
    if not m:
        return None, line
    try:
        return calendar.timegm(time.strptime(m.group(1), TIME_FORMAT)), line[m.end():]
    except ValueError:
        return None, line[m.end():]


def within(now, then):
    """Whether a burst is close enough to an offer to be part of it."""
    if now is None or then is None:
        return True
    return 0 <= now - then <= TURNIN_WINDOW


def strip_article(name):
    """Drop the leading article the client puts on some death lines.

    The parser files creatures without it — "gnoll elite", not "a gnoll
    elite" — and a faction row that keeps the article never links up with the
    creature it is about. Matching that convention is what makes the two
    halves of a creature's page the same creature.
    """
    n = name.strip()
    for article in ("a ", "an ", "A ", "An "):
        if n.startswith(article):
            return n[len(article):]
    return n


def creature_key(name):
    return strip_article(name).lower()


def parse(rows):
    """Attribute every faction burst to the thing that caused it.

    `rows` is (timestamp, text) per line. Two causes are recognised and they
    are mutually exclusive, because the client orders them differently:

      * a **kill** prints faction *before* the death message, so a burst with
        a death just after it belongs to that death;
      * a **turn-in** prints faction *after* the offer, so a burst with no
        death after it belongs to the last offer still standing.

    Trying the kill rule first is what keeps the two apart. A hand-in made in
    the middle of a fight would otherwise swallow the fight's faction: the
    Wind Rune turn-ins sit among Crushbone kills, and a naive "everything
    after the offer" rule credited an orc's four factions to the rune.
    """
    # keyed on (creature, zone) -> faction -> [adjustments]
    hits = collections.defaultdict(lambda: collections.defaultdict(list))
    display = {}
    # keyed on (npc, item) -> faction -> [adjustments]
    turnins = collections.defaultdict(lambda: collections.defaultdict(list))
    offered = collections.Counter()
    handins = collections.Counter()
    tdisplay = {}
    bursts = attributed = unzoned = to_turnin = 0
    i, n = 0, len(rows)
    zone = ""
    # The offer a later burst would be attributed to, if one is still open.
    offer = None

    while i < n:
        when, line = rows[i]
        z = ENTERED.match(line)
        if z and not NOT_A_ZONE.match(z.group(1).strip()):
            zone = z.group(1).strip()

        # A death closes the open offer. Faction printed after a kill is the
        # kill's, and without this an offer stays open across a whole evening
        # and collects whatever it happens to precede.
        if SLAIN.search(line) or SLAIN_BY.match(line):
            offer = None

        o = OFFERED.match(line)
        if o:
            npc, item = o.group("npc").strip(), o.group("item").strip()
            count = int(o.group("count") or 1)
            key = (npc.lower(), item.lower())
            tdisplay.setdefault(key, (npc, item))
            offered[key] += count
            handins[key] += 1
            offer = (key, when)
            i += 1
            continue

        if not FACTION.search(line):
            i += 1
            continue

        burst = []
        while i < n:
            m = FACTION.search(rows[i][1])
            if not m:
                break
            burst.append((m.group(1).strip(), int(m.group(2))))
            i += 1
        bursts += 1

        creature = None
        for j in range(i, min(i + LOOKAHEAD, n)):
            s = SLAIN.search(rows[j][1])
            if s:
                creature = s.group(1)
                break
            sb = SLAIN_BY.match(rows[j][1])
            if sb:
                creature = sb.group(1)
                break

        if creature is None:
            # No death after it, so the open offer is the remaining candidate.
            # A large hand-in takes minutes to process, but not hours: a burst
            # long after the offer is something else entirely and is dropped.
            if offer and within(when, offer[1]):
                to_turnin += 1
                for faction, adj in burst:
                    turnins[offer[0]][faction].append(adj)
            continue

        attributed += 1
        if not zone:
            unzoned += 1
        key = (creature_key(creature), zone.lower())
        display.setdefault(key, (strip_article(creature), zone))
        for faction, adj in burst:
            hits[key][faction].append(adj)

    return {
        "hits": hits,
        "display": display,
        "turnins": turnins,
        "turnin_display": tdisplay,
        "offered": offered,
        "handins": handins,
        "bursts": bursts,
        "attributed": attributed,
        "to_turnin": to_turnin,
        "unzoned": unzoned,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("log")
    ap.add_argument("-o", "--out", default="faction.json")
    ap.add_argument("--game", default="unknown",
                    help="which game the log is from; never inferred")
    args = ap.parse_args()

    with open(args.log, errors="replace") as f:
        rows_in = [clock(line) for line in f.read().splitlines()]

    p = parse(rows_in)
    hits, display = p["hits"], p["display"]
    bursts, attributed, unzoned = p["bursts"], p["attributed"], p["unzoned"]

    # A creature name should be a creature name. Anything with a bracket in
    # it, or absurdly long, means a pattern has eaten part of the line and the
    # right response is to fail loudly rather than publish it.
    bad = [c for c, _ in display.values() if "]" in c or "[" in c or len(c) > 64]
    if bad:
        print(f"import-faction: {len(bad)} creature names look like parse errors, "
              f"e.g. {bad[0]!r}", file=sys.stderr)
        return 1

    rows = []
    for key, factions in sorted(hits.items()):
        creature, zone = display[key]
        for faction, adjs in sorted(factions.items()):
            counts = collections.Counter(adjs)
            rows.append({
                "creature": creature,
                "zone": zone,
                "faction": faction,
                # Every distinct adjustment seen, with how often. A creature
                # whose hit is always the same has one entry; one that varies
                # keeps both rather than being averaged into a figure that
                # was never observed.
                "adjustments": [{"amount": a, "times": c}
                                for a, c in sorted(counts.items())],
                "kills": len(adjs),
                "game": args.game,
            })

    turnins = []
    for key, factions_ in sorted(p["turnins"].items()):
        npc, item = p["turnin_display"][key]
        for faction, adjs in sorted(factions_.items()):
            counts = collections.Counter(adjs)
            turnins.append({
                "npc": npc,
                "item": item,
                "faction": faction,
                "adjustments": [{"amount": a, "times": c}
                                for a, c in sorted(counts.items())],
                # How many items went across, and in how many gestures. Both
                # are needed and neither substitutes for the other: one offer
                # of four hundred is not four hundred offers.
                "offered": p["offered"][key],
                "handins": p["handins"][key],
                "game": args.game,
            })

    out = {
        "note": (
            "Faction adjustments attributed to what caused them. A burst with "
            "a death just after it is that kill's — the client prints faction "
            "before the death message. A burst with no death after it is the "
            "last hand-in's, which the client prints the other way round, "
            "offer first. Kills are keyed on the zone as well as the "
            "creature, because the same name in two places is often two "
            "creatures with different faction tables. Hand-ins are keyed on "
            "the item and the NPC, which is what makes one item's worth "
            "comparable with another's. Bursts that are neither are dropped "
            "rather than guessed at."
        ),
        "source": args.log.rsplit("/", 1)[-1],
        "bursts_seen": bursts,
        "bursts_attributed": attributed,
        "bursts_to_turnins": p["to_turnin"],
        "hits": rows,
        "turnins": turnins,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    factions = {r["faction"] for r in rows}
    creatures = {r["creature"].lower() for r in rows}
    print(f"{len(rows)} creature/zone/faction rows -> {args.out}")
    print(f"  {len(creatures)} creatures across {len(hits)} creature-and-zone pairs, "
          f"{len(factions)} factions")
    if unzoned:
        print(f"  {unzoned} attributed before any zone line was seen; "
              f"their zone is blank")
    accounted = attributed + p["to_turnin"]
    print(f"  {len(turnins)} item/npc/faction rows from "
          f"{len(p['turnins'])} hand-in pairing(s)")
    print(f"  {attributed} of {bursts} bursts from kills, {p['to_turnin']} from "
          f"hand-ins, {bursts - accounted} from neither and dropped")
    return 0


if __name__ == "__main__":
    sys.exit(main())
