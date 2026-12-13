#!/usr/bin/env python3
"""Get the "before" side of the next patch onto disk, while it still exists.

A patch overwrites the install in place. Once it has run, the old spell file,
string tables and binaries are gone, and a diff has nothing to compare the new
ones against. So before a patch:

  1. **Snapshot** under `<label>` if there is none yet
     (`tools/snapshot-client.py --all-binaries`), and list every archive's
     members if that snapshot has no `archives.json` yet.
  2. **Check the install still is that snapshot.** Every file the manifest
     lists is hashed again. A mismatch means the patcher has already run since
     -- a hotfix, or the patch itself -- and a "before" taken from that would
     diff as no change, or mix two patches into one. The run stops.
  3. **Say what the patcher last did,** from `.DownloadInfo.txt`. It logs every
     run and every file each run touched, so a mismatch in step 2 comes with
     the reason.

The usual baseline is the last patch's post-patch snapshot. Between patches
the install does not move, so preparing is just the check:

    tools/prepatch.py 2026-08-20-post-patch

A new label gets a snapshot first:

    tools/prepatch.py 2026-12-08-pre-patch

Ported from eqldb's prepatch.py without its image and zone-archive copy
(~5 GB a patch): art is outside eqdb's spells, items and AA scope, and the
manifest still records which archives moved.
"""
import argparse
import datetime
import hashlib
import json
import pathlib
import re
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
# Lines a patcher run writes when it touched a file, as opposed to the
# "Checking game installation... All files are up to date" of a run that did not.
TOUCHED = re.compile(r"^[0-9a-f]+-[\d:]+:(Patching|Creating|Replacing|Deleting|Removing) (.+)$")
STARTED = re.compile(r"^\*\*\*\* Starting at (.+?) with plug-in")


def load_diff():
    """tools/diff-client.py as a module; its name has a hyphen."""
    import importlib.util
    spec = importlib.util.spec_from_file_location("diff_client", HERE / "diff-client.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def file_hash(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def patcher_runs(game):
    """Each patcher run that touched files: (started, [(verb, file), ...])."""
    log = game / ".DownloadInfo.txt"
    if not log.is_file():
        return []
    runs, cur = [], None
    for line in log.read_text(errors="replace").splitlines():
        m = STARTED.match(line)
        if m:
            cur = (m.group(1), [])
            runs.append(cur)
            continue
        m = TOUCHED.match(line)
        if m and cur:
            cur[1].append((m.group(1), m.group(2)))
    return [r for r in runs if r[1]]


def run_date(text):
    try:
        return datetime.datetime.strptime(" ".join(text.split()), "%a %b %d %H:%M:%S %Y")
    except ValueError:
        return None


def main():
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("label", help="the snapshot to prepare from, e.g. 2026-08-20-post-patch")
    ap.add_argument("--game-dir", default="")
    ap.add_argument("--game", default="")
    args = ap.parse_args()

    cfg = json.load(open(ROOT / "eqdb.json")) if (ROOT / "eqdb.json").is_file() else {}
    game = pathlib.Path(args.game_dir or cfg.get("game_dir") or "")
    slug = args.game or cfg.get("game") or "everquest"
    if not game.is_dir():
        sys.exit(f"prepatch: no game directory at '{game}' (--game-dir, or game_dir in eqdb.json)")
    snap = ROOT / "snapshots" / slug / args.label

    if not (snap / "manifest.json").is_file():
        cmd = [sys.executable, str(HERE / "snapshot-client.py"), "--game-dir", str(game),
               "--out", str(ROOT / "snapshots"), "--game", slug, "--label", args.label,
               "--all-binaries"]
        print("+", " ".join(cmd), file=sys.stderr)
        subprocess.run(cmd, check=True)

    # Every snapshot carries its archive listing, so the diff can say which
    # models and textures inside an archive moved. One taken before listings
    # existed gets one now, while the install still matches it.
    if not any((snap / n).is_file() for n in ("archives.json.zst", "archives.json")):
        cmd = [sys.executable, str(HERE / "snapshot-client.py"), "--game-dir", str(game),
               "--out", str(ROOT / "snapshots"), "--game", slug, "--label", args.label,
               "--archives-only"]
        print("+", " ".join(cmd), file=sys.stderr)
        subprocess.run(cmd, check=True)

    manifest = json.load(open(snap / "manifest.json"))
    # Local files move every session and say nothing about the patcher. The
    # diff's own rule decides which those are, so the two never disagree.
    is_local = load_diff().is_local
    rows = [f for f in manifest["files"] if not is_local(f["path"], f)]
    moved, missing = [], []
    for i, f in enumerate(rows, 1):
        p = game / f["path"]
        if not p.is_file():
            missing.append(f["path"])
        elif p.stat().st_size != f["size"] or file_hash(p) != f["sha256"]:
            moved.append(f["path"])
        if i % 2000 == 0:
            print(f"  checked {i:,} of {len(rows):,}", file=sys.stderr)

    runs = patcher_runs(game)
    if runs:
        started, touched = runs[-1]
        when = run_date(started)
        since = when and when.date().isoformat() >= manifest.get("taken_at", "")
        print(f"prepatch: the patcher last changed files at {started}: "
              f"{len(touched)} file(s){' -- on or after this snapshot' if since else ''}",
              file=sys.stderr)

    if moved or missing:
        sys.exit(f"prepatch: the install is not {args.label}: {len(moved)} file(s) differ "
                 f"({moved[:5]}), {len(missing)} gone ({missing[:5]}). The patcher has run "
                 "since; snapshot under a new label instead.")

    print(f"prepatch: {args.label} ready -- {len(rows):,} shipped file(s) match the "
          f"manifest", file=sys.stderr)
    print(f"""
After the patch, with <post> the new label (e.g. 2026-12-08-post-patch):

  tools/snapshot-client.py --game-dir "$GAME" --label <post> --all-binaries
  tools/diff-client.py {args.label} <post>
  tools/diff-client.py {args.label} <post> --json build/diff.json
  tools/import-patches.py build/diff.json
  ./target/release/eqdb-ingest --patches assets/patches.json --db eqdb.sqlite
  tools/refresh.sh            # rebuilds the spell, string and client tables
  # the diff's Archives section names the new models and zones; add a table
  # for <post> to tools/render-patch-media.py from it, then:
  tools/render-patch-media.py <post>
  deploy/deploy.sh --data
then commit the snapshot and assets/patches.json.""", file=sys.stderr)


if __name__ == "__main__":
    main()
