#!/usr/bin/env python3
"""Fold a client diff into `assets/patches.json`, which only ever grows.

`tools/snapshot-client.py` keeps a dated copy of the client's data files and
`tools/diff-client.py` says what moved between two of them. Both are for a
person at a terminal on patch day. This turns that into something the site can
show: what changed, when, and — for a spell — what it used to be.

# Why an asset rather than a derivation

A diff is only computable while both snapshots exist, and a snapshot is 3.3 MB
of compressed client files. Keeping every one forever to answer "what did this
spell used to cost" is the expensive way round. The *answer* is a few hundred
bytes a patch, so it is written down once and committed, and the snapshots can
be pruned without losing the history.

That also makes the history checkable: the asset says a spell's Shadowknight
level went from 8 to 5 on a given day, and the two snapshots that established
it are named in the row.

# What a change is worth saying

The raw diff is field-by-field on the parser's own struct, and most of it is
not readable — `effects` is a list of slots with `spa`, `calc` and `base2` in
it. Each field is therefore rendered into a sentence at import, while both
sides are still in hand, rather than at display time:

    classes    Shadowknight 8 -> 5
    effects    slot 1: max 12 -> 16

Anything with no renderer falls back to naming the field and saying it moved,
which is honest and still tells a reader where to look.

The game is stamped on the file rather than on each row. A patch history is
one client's, the way a spell file is: the two games patch on their own days
and a spell id means a different spell in each, so mixing them in one asset
would be mixing two records that have nothing to say to each other.

Usage:
    tools/import-patches.py DIFF.json [DIFF.json ...] [-o assets/patches.json]
    tools/diff-client.py A B --json - | tools/import-patches.py -
"""

import argparse
import json
import pathlib
import sys


def say(msg):
    print(f"import-patches: {msg}", file=sys.stderr)


def describe_classes(a, b):
    """Per class, so a reader sees which one moved."""
    a, b = a or {}, b or {}
    out = []
    for cls in sorted(set(a) | set(b)):
        x, y = a.get(cls), b.get(cls)
        if x == y:
            continue
        if x is None:
            out.append(f"{cls} may now cast it at {y}")
        elif y is None:
            out.append(f"{cls} can no longer cast it")
        else:
            out.append(f"{cls} {x} → {y}")
    return out


def describe_effects(a, b):
    """Slot by slot, naming only the numbers that moved.

    The slots are positional and stay put across a patch in practice, so they
    are compared pairwise. A slot appearing or disappearing is said outright
    rather than reported as every field changing at once.
    """
    a, b = a or [], b or []
    out = []
    for i in range(max(len(a), len(b))):
        x = a[i] if i < len(a) else None
        y = b[i] if i < len(b) else None
        if x == y:
            continue
        slot = (y or x).get("slot", i + 1)
        if x is None:
            out.append(f"slot {slot} added")
            continue
        if y is None:
            out.append(f"slot {slot} removed")
            continue
        for k in sorted(set(x) | set(y)):
            if x.get(k) != y.get(k):
                out.append(f"slot {slot}: {k} {x.get(k)} → {y.get(k)}")
    return out


def describe_plain(a, b):
    return [f"{a} → {b}"]


RENDER = {"classes": describe_classes, "effects": describe_effects}


def describe(field, a, b):
    lines = RENDER.get(field, describe_plain)(a, b)
    # A renderer that finds nothing to say about two values it was told differ
    # would silently drop the change. Better to name the field.
    return lines or ["changed"]


def fold(patches, diff):
    """One diff as a patch row, replacing any row for the same pair."""
    old, new = diff.get("old", ""), diff.get("new", "")
    s = diff.get("spells") or {}
    row = {
        "label": new,
        # The label is dated by convention — `2026-08-18-post-patch` — and the
        # date is what a reader sorts and reads by, so it is lifted out rather
        # than parsed again by everything downstream.
        "date": "-".join(new.split("-")[:3]),
        "previous": old,
        "files_changed": len((diff.get("files") or {}).get("changed") or []),
        "files_added": len((diff.get("files") or {}).get("added") or []),
        "files_removed": len((diff.get("files") or {}).get("removed") or []),
        "spells_added": s.get("added") or [],
        "spells_removed": s.get("removed") or [],
        "spells_changed": [
            {
                "id": c["id"],
                "name": c.get("name") or "",
                "changes": [
                    {"field": f, "said": line}
                    for f, (a, b) in (c.get("fields") or {}).items()
                    for line in describe(f, a, b)
                ],
            }
            for c in (s.get("changed") or [])
        ],
    }
    patches = [p for p in patches if p.get("label") != row["label"]]
    patches.append(row)
    patches.sort(key=lambda p: (p.get("date") or "", p.get("label") or ""))
    return patches


def main():
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("inputs", nargs="+", help="diff JSON, or - for stdin")
    ap.add_argument("-o", "--out", default="assets/patches.json")
    ap.add_argument("--game", default="",
                    help="which client this history is of; defaults to what "
                         "the file already says, then to everquest")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    out = pathlib.Path(args.out)
    doc = json.loads(out.read_text(encoding="utf-8")) if out.exists() else {}
    patches = doc.get("patches") or []
    before = len(patches)

    for src in args.inputs:
        text = sys.stdin.read() if src == "-" else pathlib.Path(src).read_text("utf-8")
        try:
            diff = json.loads(text)
        except json.JSONDecodeError as e:
            say(f"{src}: not JSON ({e}) — skipped")
            continue
        if not diff.get("new"):
            say(f"{src}: no `new` snapshot named — skipped")
            continue
        patches = fold(patches, diff)
        s = patches[-1]
        say(f"{s['label']}: {len(s['spells_added'])} spell(s) added, "
            f"{len(s['spells_changed'])} changed, {len(s['spells_removed'])} removed, "
            f"{s['files_changed']} file(s) moved")

    # The game the asset already carries wins over the default, so re-running
    # without --game cannot quietly relabel an EverQuest history as something
    # else. An explicit flag still overrides, because a mislabelled file has
    # to be correctable.
    doc["game"] = args.game or doc.get("game") or "everquest"

    doc["note"] = (
        "What each patch changed, as established by comparing two client "
        "snapshots. Written down rather than recomputed: a diff is only "
        "possible while both snapshots exist, and the answer is a few hundred "
        "bytes where a snapshot is megabytes. Each row names the two it came "
        "from. Nothing here is ever removed — a patch that happened stays "
        "happened."
    )
    doc["patches"] = patches
    say(f"{before} patch(es) held, {len(patches)} now")
    if args.dry_run:
        say("dry run; nothing written")
        return 0
    out.write_text(json.dumps(doc, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    say(f"wrote {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
