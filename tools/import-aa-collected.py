#!/usr/bin/env python3
"""Read the AA ranks the norrlog collector has seen into eqdb's AA catalogue.

The collector's `aa` records (layout aa-2026-12-07) are one per AA rank, as
the game sends them at login: each character gets its current rank of every
ability and the next one, so ladders fill in as characters log in and buy
ranks. A record carries the numbers (level, cost, recast, spell, shared
timer, classes, prerequisites, effects) but not the words: `name_sid` and
`desc_sid` index the client's dbstr_us.txt (type 1 the name, type 4 the
rank's description), read here from the game install.

Ranks are grouped into abilities by `name_sid`. Two abilities can share a
name (one per class); they stay separate here and share one page on the site.

Read-only against the store (open a `.backup` snapshot while the game runs)
and the install. Only game 'eq', only kind 'aa', never the `raw` column.

Usage:
    tools/import-aa-collected.py --store SNAP.sqlite --game-dir "$GAME" -o collected-aa.json
    eqdb-ingest --aa-collected collected-aa.json --db eqdb.sqlite
"""
import argparse
import collections
import json
import os
import re
import sqlite3
import sys

LAYOUTS = {"aa-2026-12-07"}


def dbstr(path):
    """{(id, type): text} for the types used here."""
    out = {}
    with open(path, encoding="latin-1") as fh:
        for line in fh:
            f = line.rstrip("\n").split("^")
            if len(f) >= 3 and f[1] in ("1", "4") and f[0].isdigit():
                out[(int(f[0]), f[1])] = f[2]
    return out


def plain(text):
    """The client's markup to text: <c "#hex">..</c> colour runs dropped,
    <br> to a line break."""
    t = re.sub(r"<c\s+\"[^\"]*\">", "", text or "")
    t = t.replace("</c>", "")
    t = re.sub(r"\s*<br\s*/?>\s*", "\n", t, flags=re.I)
    return t.strip()


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--store", required=True, help="a snapshot of the collector's store")
    ap.add_argument("--game-dir", required=True, help="the EverQuest install, for dbstr_us.txt")
    ap.add_argument("-o", "--out", required=True)
    args = ap.parse_args()

    strings = dbstr(os.path.join(args.game_dir, "dbstr_us.txt"))
    conn = sqlite3.connect(f"file:{os.path.abspath(args.store)}?mode=ro", uri=True)
    rows, odd, taken = [], collections.Counter(), []
    for key, data, layout, hsh in conn.execute(
            "SELECT key, data, layout, hash FROM records WHERE kind = 'aa' AND game = 'eq'"):
        taken.append({"kind": "aa", "game": "eq", "key": key, "hash": hsh})
        if layout not in LAYOUTS:
            odd[layout] += 1
        try:
            rows.append(json.loads(data))
        except ValueError:
            continue
    for layout, n in odd.items():
        print(f"import-aa-collected: {n} record(s) in layout {layout!r}; read anyway",
              file=sys.stderr)

    by = collections.defaultdict(list)
    for r in rows:
        if r.get("name_sid") is not None:
            by[int(r["name_sid"])].append(r)

    aas, unnamed = [], 0
    for sid, ranks in sorted(by.items()):
        name = strings.get((sid, "1"), "").strip()
        if not name:
            unnamed += 1
            continue
        ranks.sort(key=lambda r: r.get("rank", 0))
        top = ranks[-1]
        descs = [plain(strings.get((int(r.get("desc_sid") or 0), "4"), "")) for r in ranks]
        activated = any(r.get("spell") or r.get("recast") for r in ranks) or \
            any("when activated" in d.lower() for d in descs)
        aas.append({
            "id": sid,
            "name": name,
            "classes": int(top.get("classes") or 0),
            "max_rank": int(max(r.get("max_rank") or 0 for r in ranks)),
            "type": int(top.get("type") or 0),
            "timer": int(top.get("timer") or 0),
            "order": int(top.get("order") or 0),
            "activated": bool(activated),
            "ranks": [{
                "rank": int(r.get("rank") or 0),
                "id": int(r.get("id") or 0),
                "level": int(r.get("level") or 0),
                "cost": int(r.get("cost") or 0),
                "total_cost": int(r.get("total_cost") or 0),
                "recast": int(r.get("recast") or 0),
                "spell": int(r.get("spell") or 0),
                "timer": int(r.get("timer") or 0),
                "requires": r.get("requires") or [],
                "effects": r.get("effects") or [],
                "description": d,
            } for r, d in zip(ranks, descs)],
        })

    doc = {
        "note": ("AA ranks the norrlog collector read from the game, named from the "
                 "client's dbstr_us.txt. Ladders are partial: a rank appears once a "
                 "character has held it or been offered it next."),
        "game": "everquest",
        "source": "norrlog collector",
        "aas": aas,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, ensure_ascii=False)
    taken_path = os.path.join(os.path.dirname(os.path.abspath(args.out)), "collected-aa-taken.json")
    with open(taken_path, "w", encoding="utf-8") as fh:
        json.dump(taken, fh)
    seen = sum(len(a["ranks"]) for a in aas)
    print(f"  aa: {len(aas)} abilities, {seen} rank(s) seen"
          + (f", {unnamed} with no name in dbstr" if unnamed else "")
          + f" -> {args.out}; {len(taken)} record(s) in {taken_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
