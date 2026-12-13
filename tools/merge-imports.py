#!/usr/bin/env python3
"""Fold several importers' output for the same kind into one file.

Every log-reading importer here takes one log and writes one file. A
contributor with a character on Firiona Vie and one on a Legends server has
two logs, and the export wants one file per kind — so the per-log outputs are
concatenated before it runs.

Concatenating is safe because each row already names the game it belongs to.
The importer is told `--game` per log, so a faction hit read from the
EverQuest log is stamped `everquest` before it ever reaches this. Merging
without that stamp would file one game's evidence under the other, which is
exactly the mistake the per-log invocation exists to prevent.

No deduplication. The lists are keyed differently by kind — a faction row is
creature-and-zone, an AA row is an ability id, a player row is a name — and
the export and ingest already resolve duplicates by their own keys. Guessing
at a shared key here would be a fourth opinion about identity.

Usage:
    tools/merge-imports.py --out faction.json faction.a.json faction.b.json
"""

import argparse
import json
import os
import sys


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("inputs", nargs="*")
    ap.add_argument("-o", "--out", required=True)
    args = ap.parse_args()

    present = [p for p in args.inputs if os.path.exists(p)]
    if not present:
        # Nothing to merge is not an error: a log may simply hold no consider
        # lines. Write an empty document so the export finds the file it was
        # told about rather than failing on a missing path.
        with open(args.out, "w", encoding="utf-8") as fh:
            json.dump({"note": "no input files held anything", "merged_from": []}, fh)
        print(f"  {os.path.basename(args.out)}: nothing to merge")
        return 0

    merged, lists, note, sources = {}, {}, None, []
    dropped = set()
    for path in present:
        with open(path, encoding="utf-8") as fh:
            doc = json.load(fh)
        sources.append(os.path.basename(path))
        for k, v in doc.items():
            if isinstance(v, list):
                lists.setdefault(k, []).extend(v)
            elif k == "note" and note is None:
                note = v
            else:
                # Scalars that agree are kept. One that does not agree is
                # dropped rather than resolved: keeping the first made a
                # merged inventory claim `source` was one of the three files
                # it came from, which is worse than saying nothing, and
                # `merged_from` already names them all.
                if k in merged and merged[k] != v:
                    dropped.add(k)
                merged.setdefault(k, v)

    for k in dropped:
        merged.pop(k, None)
        print(f"merge-imports: {k!r} differs between inputs and is left out; "
              f"see merged_from", file=sys.stderr)
    out = dict(merged)
    if note:
        out["note"] = note
    out["merged_from"] = sources
    out.update(lists)
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=2, ensure_ascii=False)

    counts = ", ".join(f"{len(v)} {k}" for k, v in sorted(lists.items()))
    print(f"  {os.path.basename(args.out)}: {counts or 'nothing'} "
          f"from {len(present)} file(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
