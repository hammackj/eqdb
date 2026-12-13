#!/usr/bin/env python3
"""Put eqmaps' zone maps on eqdb's zone pages.

eqmaps (~/Projects/eqmaps) draws every zone of the live client from its
geometry into `out-live/<short>.txt`, and its `export_web.py` turns one into a
web SVG whose viewBox is in EverQuest map coordinates -- the same space eqdb's
NPC markers are in, so a marker is a circle at (x, y) with no projection.

# Which map is which zone

A map is named by the zone's short name (`everfrost`); an eqdb zone page by
its display name ("Everfrost Peaks"), since that is what a log says. Three
things join them, tried in order:

1. `zone_shortnames` in the site database -- the zones the collector has seen
   a zone-in for, which carries both. A mission instance (`polove_mission`)
   has no map of its own and is drawn with the zone it copies (`polove`).
2. The client's Atlas (`Atlas/default/*.xml`): each link on it opens a zone
   map by short name and carries the display name as its tooltip,
   `FileToOpen = "everfrost" ToolTip = "Everfrost Peaks"`.
3. Where the Atlas has two maps under one name -- "The Overthere" is
   `overthere` on the Kunark page and `overtheretwo` on the Empires of
   Kunark / Ring of Scale page -- the page says which expansion each is,
   and the one matching the expansion eqdb files the zone under is taken.
   Where eqdb files it under both, the newest -- as the zone list does.
   Failing that, a Legacy copy (`old...`) gives way to the other; failing
   that, no map rather than a guess.
4. ALIASES, for the names a log gives that the Atlas spells differently.

# What is written

assets/maps/<short>.svg   one per matched zone, from export_web.py
assets/maps/index.json    {display name: short}, which the zone page reads
                          when the database has no short name for it

eqmaps' build directory is rebuilt in place, so it is checked first with
eqmaps' own `release.check_build`, which refuses a half-written build.

Usage:
    tools/import-zone-maps.py --game-dir G [--eqmaps ~/Projects/eqmaps] [--db eqdb.sqlite]
"""
import argparse
import collections
import glob
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile

# The Atlas page a link sits on, to the expansion(s) it draws. Only needed to
# tell two maps of one name apart, so only the pages that hold such pairs.
ATLAS_EXPANSIONS = {
    "kunark": ["Ruins of Kunark"],
    "kunark_eok_ros": ["Empires of Kunark", "Ring of Scale"],
    "luclin": ["Shadows of Luclin"],
    "terrorofluclin": ["Terror of Luclin"],
    "velious": ["Scars of Velious"],
    "tov": ["Torment of Velious"],
    "houseofthule": ["House of Thule"],
    "antonica_swest": ["EverQuest"],
    "antonica_nwest": ["EverQuest"],
    "antonica_ncentral": ["EverQuest"],
    "antonica_neast": ["EverQuest"],
    "antonica_seast": ["EverQuest"],
    "faydwer": ["EverQuest"],
    "odus": ["EverQuest"],
}


# Names a log gives that the Atlas spells differently ("Clan Crushbone" is
# "Crushbone" there, "The City of Guk" is "Upper Guk"). Each short name here
# is one eqmaps draws; checked against out-live when this was written.
ALIASES = {
    "clan crushbone": "crushbone",
    "the castle of mistmoore": "mistmoore",
    "the city of guk": "guktop",
    "the ruins of old guk": "gukbottom",
    "the plane of fear": "fearplane",
    "the southern plains of karana": "southkarana",
    "lake rathetear": "lakerathe",
    "north desert of ro": "northro",
    "the mines of gloomingdeep": "tutorialb",
    "gloomingdeep": "tutorialb",
    "arcstone, isle of spirits": "arcstone",
    "arcstone, shattered isle": "arcstoneruins",
    "arcstone, shattered isles": "arcstoneruins",
    "plane of guile": "poguile",
}


def fold(z):
    z = " ".join((z or "").lower().replace("’", "'").split())
    z = z[4:] if z.startswith("the ") else z
    return re.sub(r"[^a-z0-9]", "", z)


def atlas(game_dir):
    """{folded display name: {short: {atlas page}}}"""
    out = collections.defaultdict(lambda: collections.defaultdict(set))
    for f in glob.glob(os.path.join(game_dir, "Atlas", "*", "*.xml")):
        page = os.path.splitext(os.path.basename(f))[0].lower()
        text = open(f, errors="replace").read()
        for m in re.finditer(r'FileToOpen\s*=\s*"([^"]+)"\s*ToolTip\s*=\s*"([^"]+)"', text):
            short = m.group(1).strip().lower()
            if short.endswith(".xml") or not short:
                continue  # a link to another Atlas page, not a zone
            out[fold(m.group(2))][short].add(page)
    return out


def pick(cands, expansions, order):
    """One short name from {short: {pages}}, or None. Where the zone is filed
    under more than one expansion -- the client lists "The Overthere" under
    both Kunark and Ring of Scale -- the newest wins, as on the zone list,
    which files it under the newest too."""
    if len(cands) == 1:
        return next(iter(cands))
    newest = {}
    for s, pages in cands.items():
        hit = [order.get(e, -1) for p in pages for e in ATLAS_EXPANSIONS.get(p, [])
               if e in expansions]
        if hit:
            newest[s] = max(hit)
    if newest:
        top = max(newest.values())
        best = [s for s, o in newest.items() if o == top]
        if len(best) == 1:
            return best[0]
    rest = [s for s in cands if not s.startswith("old")]
    return rest[0] if len(rest) == 1 else None


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--game-dir", required=True, help="the live client, for its Atlas")
    ap.add_argument("--eqmaps", default=os.path.expanduser("~/Projects/eqmaps"))
    ap.add_argument("--build", default="out-live", help="eqmaps' build directory [out-live]")
    ap.add_argument("--db", default="eqdb.sqlite")
    ap.add_argument("--out", default="assets/maps")
    args = ap.parse_args()

    build = os.path.join(args.eqmaps, args.build)
    # eqmaps' own check: a missing or failed manifest, or a map newer than it.
    chk = subprocess.run([sys.executable, "-B", "-c",
                          "import sys, release; release.check_build(sys.argv[1], 'live')", build],
                         cwd=args.eqmaps, capture_output=True, text=True)
    if chk.returncode:
        sys.exit(f"import-zone-maps: eqmaps build not usable: {chk.stderr.strip() or chk.stdout.strip()}")

    db = sqlite3.connect(f"file:{os.path.abspath(args.db)}?mode=ro", uri=True)
    # Every zone a page exists for: where creatures are filed or markers stand.
    names = {r[0] for r in db.execute("SELECT DISTINCT zone FROM creatures WHERE zone <> ''")}
    shorts = dict(db.execute("SELECT MIN(zone), zone_short FROM zone_shortnames GROUP BY zone_short"))
    names |= set(shorts)
    exps = collections.defaultdict(set)
    for zone, exp in db.execute("SELECT zone, expansion FROM expansion_zones"):
        exps[fold(zone)].add(exp)
    order = dict(db.execute("SELECT name, sort_order FROM expansions"))
    by_name = {}
    for n, s in shorts.items():
        by_name.setdefault(n, s)
    at = atlas(args.game_dir)

    def has_map(s):
        return os.path.isfile(os.path.join(build, f"{s}.txt"))

    chosen, missing = {}, []  # display name -> (short as eqdb knows it, map short)
    for n in sorted(names):
        s = by_name.get(n)
        if s:
            m = s if has_map(s) else s.split("_")[0]  # polove_mission -> polove
            if has_map(m):
                chosen[n] = (s, m)
                continue
        f, base = fold(n), n.split(":")[0].strip()
        alias = ALIASES.get(n.lower()) or ALIASES.get(base.lower())
        cands = at.get(f) or at.get(fold(base))
        m = alias or (pick(cands, exps.get(f, set()) | exps.get(fold(base), set()), order)
                      if cands else None)
        if m and has_map(m):
            chosen[n] = (m, m)
        else:
            missing.append(n + (f" (two maps: {', '.join(sorted(cands))})" if cands else ""))

    os.makedirs(args.out, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        for m in sorted({m for _, m in chosen.values()}):
            r = subprocess.run([sys.executable, "-B", "export_web.py", "--maps", build,
                                "--out", tmp, "--zone", m],
                               cwd=args.eqmaps, capture_output=True, text=True)
            if r.returncode:
                print(f"import-zone-maps: {m}: {r.stderr.strip()}", file=sys.stderr)
        made = 0
        for n, (s, m) in chosen.items():
            src = os.path.join(tmp, f"{m}.svg")
            if os.path.isfile(src):
                shutil.copyfile(src, os.path.join(args.out, f"{s}.svg"))
                made += 1
    index = {n: s for n, (s, m) in sorted(chosen.items())
             if os.path.isfile(os.path.join(args.out, f"{s}.svg"))}
    with open(os.path.join(args.out, "index.json"), "w", encoding="utf-8") as fh:
        json.dump(index, fh, ensure_ascii=False, indent=1)
    print(f"  {len(index)} of {len(names)} zone(s) have a map in {args.out}")
    for n in missing:
        print(f"  no map: {n}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
