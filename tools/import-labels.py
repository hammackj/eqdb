#!/usr/bin/env python3
"""Take map markers out of the eqmaps label store.

eqmaps walks a zone and writes down where things stand:

    labels/freportw.jsonl
      {"npc": "Boomba the Big", "x": 32.86, "y": 24.29, "z": -24.81, ...}
      {"npc": "Blacksmithing Station", ..., "kind": "craft"}

Those are observations in exactly the sense the rest of this project means it
— somebody stood there, hailed the thing and typed /loc — so they travel in a
bundle keyed on who collected them, not as a committed asset. A second
contributor who walks West Freeport replaces their own rows and nobody else's.

# Why the shortname travels and the display name does not

A label file is named for the zone ARCHIVE (`freportw`), because that is what
a map is drawn from. eqdb names zones the way a player does ("West Freeport").
Joining the two needs `labels/zones.json`, which eqmaps learns from /who.

The mapping is carried *alongside* the markers rather than resolved here, and
the markers stay keyed on the shortname. Resolving would mean inverting the
mapping, and it does not invert: "The Plane of Hate" and "The Plane of Hate -
Solo" are both `hateplane`, so an inverted table has to pick one and would
file half the Plane of Hate's markers under a zone page nobody asked for.
Keyed on the archive, a marker is unambiguous, and the zone page looks up its
own shortname to find them — the direction that is a function.

Usage:
    tools/import-labels.py ../eqmaps/labels [-o labels.json] [--game eql]
"""

import argparse
import json
import os
import sys

# Kinds eqmaps files. A marker with no kind is an NPC, which is the common
# case and is left unwritten there; it is spelled out here so the bundle does
# not carry an empty string meaning something.
KIND_NPC = "npc"
KNOWN_KINDS = (KIND_NPC, "zone", "craft")


def read_store(store):
    """[(shortname, [record, ...]), ...] for every zone file in the store."""
    if not os.path.isdir(store):
        sys.exit(f"import-labels: no label store at {store}")
    out = []
    for name in sorted(os.listdir(store)):
        if not name.endswith(".jsonl"):
            continue
        rows = []
        with open(os.path.join(store, name), encoding="utf-8") as fh:
            for n, line in enumerate(fh, 1):
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                try:
                    rows.append(json.loads(line))
                except ValueError:
                    print(f"import-labels: {name}:{n} is not JSON, skipped",
                          file=sys.stderr)
        out.append((name[:-6], rows))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("store", help="the eqmaps labels/ directory")
    ap.add_argument("-o", "--out", default="labels.json")
    ap.add_argument("--game", default="unknown",
                    help="which game these were walked in; never inferred")
    args = ap.parse_args()

    zone_map = {}
    zpath = os.path.join(args.store, "zones.json")
    if os.path.exists(zpath):
        with open(zpath, encoding="utf-8") as fh:
            zone_map = json.load(fh)
    else:
        print("import-labels: no zones.json in the store; markers will load "
              "but no zone page can find them until eqmaps writes one",
              file=sys.stderr)

    markers, kinds, dropped = [], {}, 0
    for short, rows in read_store(args.store):
        for r in rows:
            name = (r.get("npc") or "").strip()
            if not name or "x" not in r or "y" not in r:
                dropped += 1
                continue
            kind = (r.get("kind") or KIND_NPC).strip() or KIND_NPC
            if kind not in KNOWN_KINDS:
                # Not fatal: a kind added in eqmaps should reach the site as
                # itself rather than be silently relabelled an NPC.
                print(f"import-labels: unknown kind {kind!r} on {name!r} "
                      f"in {short}", file=sys.stderr)
            kinds[kind] = kinds.get(kind, 0) + 1
            markers.append({
                "name": name,
                "zone_short": short,
                "game": args.game,
                "x": round(float(r["x"]), 4),
                "y": round(float(r["y"]), 4),
                "z": round(float(r.get("z", 0.0)), 4),
                "kind": kind,
            })

    zones = [{"zone": zone, "zone_short": short, "game": args.game}
             for zone, short in sorted(zone_map.items())]

    out = {
        "note": (
            "Where things stand in a zone, walked and /loc'd by hand. Markers "
            "are keyed on the zone archive's shortname, not its display name: "
            "several difficulty variants of a zone share one archive, so the "
            "display name does not key a map. The zone list pairs the two."
        ),
        "source": os.path.basename(os.path.abspath(args.store)),
        "zones": zones,
        "markers": markers,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=2, ensure_ascii=False)

    shorts = {m["zone_short"] for m in markers}
    unmapped = sorted(shorts - set(zone_map.values()))
    print(f"{len(markers)} marker(s) across {len(shorts)} zone(s) -> {args.out}")
    print("  " + ", ".join(f"{n} {k}" for k, n in sorted(kinds.items()))
          + f"; {len(zones)} zone name(s) mapped")
    if dropped:
        print(f"  {dropped} record(s) had no name or no position, skipped")
    if unmapped:
        # Loadable but unreachable: nothing can ask for these by zone name.
        print(f"  {len(unmapped)} zone(s) have markers but no display name "
              f"in zones.json: {', '.join(unmapped)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
