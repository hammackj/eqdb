#!/usr/bin/env python3
"""Say what a patch changed, by comparing two client snapshots.

`tools/snapshot-client.py` keeps a dated copy of the client's data files.
This reads two of them and reports the difference at two resolutions.

# The manifest: what moved at all

Every file the client ships is fingerprinted in a snapshot, so this can say
which of the 7,281 changed even for the ones whose bytes nobody kept. That is
the map: a patch that touches `freeportwest.eqg` and nothing else is a zone
art change, and one that touches `spells_us.txt` wants reading properly.

# The spells: what changed inside

A diff of `spells_us.txt` as text is 70,963 rows of 166 caret-separated
numbers and is not something a person reads. So both snapshots are run
through `tools/import-spells.py` — the same parser the site uses — and
compared spell by spell, field by field:

    Spirit of Wolf (278)
        mana        40 -> 30
        recast_ms   0 -> 1500

That has a property worth stating: it reports what *eqdb understands* to have
changed, not what the file did. A patch that alters a field the parser does
not read shows as "no spell changed" while the manifest still shows the file
moved — and those two lines together are the useful signal, because they mean
the game changed something in a way the site is blind to.

Descriptions and messages come from the other two files and are compared
alongside, since a spell whose text changed and whose numbers did not is
usually a wording fix and worth telling apart from a balance change.

Usage:
    tools/diff-client.py OLD_LABEL NEW_LABEL
    tools/diff-client.py snapshots/everquest/a snapshots/.../b
    tools/diff-client.py A B --spells-only --limit 40
"""

import argparse
import fnmatch
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
NEEDED = ["spells_us.txt", "spells_us_str.txt", "dbstr_us.txt"]
# Fields compared per spell. Everything the parser emits except the ones that
# are not facts about the spell: `game` is which game it came from and
# `expansion_order` is derived from `expansion`.
SKIP_FIELDS = {"game", "expansion_order"}
# Written where the game lives but not shipped with it: the patcher's
# bookkeeping, the client's settings and logs, per-character UI layouts, and
# the player's /output dumps. Named precisely, because guessing too widely
# would hide a file the patch really did change. Snapshots that record
# `shipped` (whether the file has a `:crc` sidecar) add a second test below.
LOCAL = [
    ".DownloadInfo.txt", ".DownloadStats.txt",   # patcher
    "Uninstaller.dg0", "Uninstaller.soe",        # patcher
    "debug.log", "UIErrors.txt", "texture.txt",  # client logs
    "eqclient.ini", "eqlsClient.ini", "eqlsUIConfig.ini", "eqlsPlayerData.ini",
    "_characters.ini", "sc_characters.ini",      # the launcher's character list
    "*_*_[A-Z][A-Z][A-Z].ini",                   # per-character settings
    "BZR_*.ini",                                 # bazaar trader settings
    "UI_*.ini", "*_LO[0-9]*.ini",                # per-character UI layout
    "*-Inventory.txt", "*-Achievements.txt",     # /output dumps
    "*-Spellbook.txt", "*-RaidRoster.txt",       # /output dumps
    "*/UI_*.ini", "*/*_LO[0-9]*.ini",
    "*/debug.log", "*/UIErrors.txt",
]

# Shipped trees whose files often lack a `:crc` sidecar anyway.
NO_SIDECAR = ("LaunchPad.libs/",)


def is_local(path, row_a=None, row_b=None):
    """A file the player's machine wrote, not one the patch shipped."""
    if any(fnmatch.fnmatch(path, pat) for pat in LOCAL):
        return True
    # A `shipped: False` on every side that has the file. Snapshots taken
    # before the flag existed say nothing, and nothing is assumed from that.
    # The launcher ships its Chromium `.pak` files and a few DLLs without a
    # sidecar, so its tree is never judged by the flag.
    if path.startswith(NO_SIDECAR):
        return False
    sides = [r for r in (row_a, row_b) if r is not None]
    return bool(sides) and all(r.get("shipped") is False for r in sides)


def resolve(arg, base):
    p = pathlib.Path(arg)
    if (p / "manifest.json").is_file():
        return p
    for cand in sorted(pathlib.Path(base).glob(f"*/{arg}")):
        if (cand / "manifest.json").is_file():
            return cand
    sys.exit(f"no snapshot at {arg} (looked in {base}/*/{arg})")


def manifest(snap):
    return json.loads((snap / "manifest.json").read_text(encoding="utf-8"))


def unpack(snap, into):
    """Restore a snapshot's kept files into a directory shaped like a game dir."""
    got = []
    for src in snap.rglob("*.zst"):
        rel = src.relative_to(snap).with_suffix("")
        dst = into / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        try:
            subprocess.run(["zstd", "-d", "-q", "-f", "-o", str(dst), str(src)],
                           check=True)
        except (FileNotFoundError, subprocess.CalledProcessError) as e:
            sys.exit(f"could not decompress {src}: {e}")
        got.append(str(rel))
    # A snapshot taken without zstd stores plain files.
    for src in snap.rglob("*"):
        if src.is_file() and src.suffix not in (".zst", ".json"):
            rel = src.relative_to(snap)
            dst = into / rel
            if not dst.exists():
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, dst)
                got.append(str(rel))
    return got


def spells_of(snap, work, game):
    """Parse a snapshot's spell files with the site's own importer."""
    into = work / snap.name
    into.mkdir(parents=True, exist_ok=True)
    have = unpack(snap, into)
    missing = [n for n in NEEDED if n not in have]
    if missing:
        return None, f"snapshot {snap.name} does not keep {', '.join(missing)}"
    out = work / f"{snap.name}.spells.json"
    r = subprocess.run(
        [sys.executable, str(HERE / "import-spells.py"), str(into),
         "--game", game, "-o", str(out)],
        capture_output=True, text=True)
    if r.returncode:
        return None, f"import-spells failed for {snap.name}: {r.stderr.strip()[:400]}"
    doc = json.loads(out.read_text(encoding="utf-8"))
    return {s["id"]: s for s in doc.get("spells", [])}, None


def archives_of(snap):
    """A snapshot's archive listing, or None if it was taken without one."""
    for name in ("archives.json.zst", "archives.json"):
        p = snap / name
        if not p.is_file():
            continue
        if name.endswith(".zst"):
            r = subprocess.run(["zstd", "-dc", str(p)], capture_output=True, check=True)
            return json.loads(r.stdout)
        return json.loads(p.read_text(encoding="utf-8"))
    return None


def archives_report(a_dir, b_dir, changed, added, gone):
    """Member-level changes for every archive the file diff says moved.

    None when either snapshot has no listing; then only the file-level
    "this archive changed" is known.
    """
    la, lb = archives_of(a_dir), archives_of(b_dir)
    if la is None or lb is None:
        return None
    out = {}
    for path in changed + added + gone:
        x, y = la.get(path), lb.get(path)
        if x is None and y is None:
            continue
        if isinstance(x, dict) or isinstance(y, dict):
            out[path] = {"unreadable": (x or y).get("unreadable") if isinstance(x or y, dict)
                         else "one side unreadable"}
            continue
        xa = {m[0]: m for m in x or []}
        yb = {m[0]: m for m in y or []}
        out[path] = {
            "added": sorted(set(yb) - set(xa)),
            "removed": sorted(set(xa) - set(yb)),
            "changed": sorted(n for n in set(xa) & set(yb) if xa[n][1:] != yb[n][1:]),
            "members": len(yb),
        }
    return out


def files_report(old, new):
    a = {f["path"]: f for f in old["files"]}
    b = {f["path"]: f for f in new["files"]}
    added = sorted(set(b) - set(a))
    gone = sorted(set(a) - set(b))
    changed = sorted(p for p in set(a) & set(b) if a[p]["sha256"] != b[p]["sha256"])
    return added, gone, changed, a, b


def main():
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("old")
    ap.add_argument("new")
    ap.add_argument("--base", default="snapshots")
    ap.add_argument("--game", default="everquest")
    ap.add_argument("--limit", type=int, default=60,
                    help="most changed spells to print in full (0 = all)")
    ap.add_argument("--spells-only", action="store_true")
    ap.add_argument("--files-only", action="store_true")
    ap.add_argument("--json", default="", help="also write the whole diff here")
    args = ap.parse_args()

    a_dir = resolve(args.old, args.base)
    b_dir = resolve(args.new, args.base)
    old, new = manifest(a_dir), manifest(b_dir)
    print(f"{old['label']} ({old['taken_at']})  ->  {new['label']} ({new['taken_at']})")

    added, gone, changed, amap, bmap = files_report(old, new)
    local = sorted(p for p in added + gone + changed
                   if is_local(p, amap.get(p), bmap.get(p)))
    lset = set(local)
    added, gone, changed = ([p for p in rows if p not in lset]
                            for rows in (added, gone, changed))
    report = {"old": old["label"], "new": new["label"],
              "files": {"added": added, "removed": gone, "changed": changed,
                        "local": local}}

    # The spell importer reads columns by position. A count that moved means
    # every field after the insertion may be read from the wrong place, and
    # the field diff below would report that as thousands of real changes.
    cols = (old.get("spell_columns"), new.get("spell_columns"))
    if None not in cols and cols[0] != cols[1]:
        report["spell_columns"] = list(cols)
        print(f"\nWARNING: spells_us.txt went from {cols[0]} to {cols[1]} "
              f"columns. Check tools/import-spells.py's column map before "
              f"trusting the spell diff.")

    if not args.spells_only:
        print(f"\nFiles: {len(changed)} changed, {len(added)} added, "
              f"{len(gone)} removed, of {len(bmap)} fingerprinted"
              f" ({len(local)} local file(s) set aside)")
        for label, rows in (("changed", changed), ("added", added), ("removed", gone)):
            for p in rows[:40]:
                kept = (bmap.get(p) or amap.get(p) or {}).get("kept")
                mark = "" if kept else "   (bytes not kept)"
                print(f"  {label:8} {p}{mark}")
            if len(rows) > 40:
                print(f"  {label:8} ... and {len(rows) - 40} more")
        for p in local[:10]:
            print(f"  local    {p}")
        if len(local) > 10:
            print(f"  local    ... and {len(local) - 10} more")

        arch = archives_report(a_dir, b_dir, changed, added, gone)
        if arch is None:
            print("\nArchives: not compared -- a snapshot has no archives.json")
        else:
            report["archives"] = arch
            print(f"\nArchives: {len(arch)} moved")
            for path, r in sorted(arch.items()):
                if "unreadable" in r:
                    print(f"  {path}: unreadable ({r['unreadable']})")
                    continue
                print(f"  {path}: {len(r['added'])} added, {len(r['changed'])} changed, "
                      f"{len(r['removed'])} removed, of {r['members']}")
                for k, mark in (("added", "+"), ("changed", "~"), ("removed", "-")):
                    names = r[k]
                    for n in names[:args.limit or None][:8]:
                        print(f"      {mark} {n}")
                    if len(names) > 8:
                        print(f"      {mark} ... and {len(names) - 8} more")

    if not args.files_only:
        spell_files_moved = [p for p in changed if p in NEEDED]
        with tempfile.TemporaryDirectory() as tmp:
            work = pathlib.Path(tmp)
            sa, err_a = spells_of(a_dir, work, args.game)
            sb, err_b = spells_of(b_dir, work, args.game)
            if err_a or err_b:
                print(f"\nSpells: not compared — {err_a or err_b}")
            else:
                new_ids = sorted(set(sb) - set(sa))
                gone_ids = sorted(set(sa) - set(sb))
                diffs = []
                for i in sorted(set(sa) & set(sb)):
                    x, y = sa[i], sb[i]
                    fields = {}
                    for k in set(x) | set(y):
                        if k in SKIP_FIELDS:
                            continue
                        if x.get(k) != y.get(k):
                            fields[k] = [x.get(k), y.get(k)]
                    if fields:
                        diffs.append({"id": i, "name": y.get("name") or x.get("name"),
                                      "fields": fields})
                report["spells"] = {
                    "added": [{"id": i, "name": sb[i].get("name")} for i in new_ids],
                    "removed": [{"id": i, "name": sa[i].get("name")} for i in gone_ids],
                    "changed": diffs,
                }
                print(f"\nSpells: {len(diffs)} changed, {len(new_ids)} added, "
                      f"{len(gone_ids)} removed, of {len(sb)} in the file")
                if spell_files_moved and not diffs and not new_ids and not gone_ids:
                    print("  The spell files changed and nothing the parser reads "
                          "did. Something moved in a field eqdb does not know "
                          "about — worth a look at the raw rows.")
                for i in new_ids[:args.limit or None]:
                    print(f"  + {sb[i].get('name')} ({i})")
                for i in gone_ids[:args.limit or None]:
                    print(f"  - {sa[i].get('name')} ({i})")
                shown = diffs if not args.limit else diffs[:args.limit]
                for d in shown:
                    print(f"  ~ {d['name']} ({d['id']})")
                    for k, (was, now) in sorted(d["fields"].items()):
                        print(f"      {k:18} {short(was)} -> {short(now)}")
                if args.limit and len(diffs) > args.limit:
                    print(f"  ... and {len(diffs) - args.limit} more changed spells")

    if args.json:
        pathlib.Path(args.json).write_text(json.dumps(report, indent=1) + "\n",
                                           encoding="utf-8")
        print(f"\nwrote {args.json}")
    return 0


def short(v, n=68):
    s = "" if v is None else str(v)
    s = " ".join(s.split())
    return s if len(s) <= n else s[: n - 1] + "…"


if __name__ == "__main__":
    sys.exit(main())
