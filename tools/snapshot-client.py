#!/usr/bin/env python3
"""Keep a copy of the client's data files, so a patch can be diffed afterwards.

The client's own tables are the best source eqdb has — the spell file, the
string table, the faction and achievement tables. They are also overwritten
in place on patch day, and once that happens the previous version is gone.
Nothing else on disk remembers it: the database holds what was *parsed*, which
is a lossy reading of the file and cannot answer "what did this row say last
week".

So this takes a dated copy before the patch lands, and `tools/diff-client.py`
compares two of them afterwards.

# What is kept, and what is only fingerprinted

Keeping all 720 files under `Resources` costs 50 MB a snapshot, which is a lot
of repository for tables nothing here reads. Keeping only what eqdb parses
would mean a patch could change something we do not read yet and leave no
trace that it happened.

Both, then, at different resolutions:

  * **Bytes** for the files eqdb parses — `spells_us.txt`, `dbstr_us.txt`,
    `spells_us_str.txt` and the Achievements and Faction tables — and for
    the cheap text and binaries a patch is known to move: `eqstr_us.txt`,
    `racedata.txt`, `Resources/ZoneNames.txt`, the four main binaries, and
    the stock UI definitions under `uifiles/`. A real before-and-after.
  * **A sha256** for every other file the client ships, in the manifest. That
    is a few bytes each and it answers "did this change" for the whole
    install, which is what tells you where to look next time.

The kept list is wider than what eqdb reads, on purpose. eqldb, which runs
the same tooling against Legends, lost the before-side of `eqstr_us.txt`,
`racedata.txt`, `ZoneNames.txt` and four binaries in turn, each because it
was only fingerprinted until the patch that changed it. The cheap time to
keep a file is before anyone needs to ask what in it moved.

# Inside the archives

Models and textures ship in PFS archives (`.eqg`, `.s3d`, `.pfs`): 3,900 of
them, 12.7 GB, and far too big to keep. A sha256 says an archive moved and
nothing about what in it did -- the 1 Dec 2026 patch changed four armor
archives holding 1,330 models between them, and there was no saying which
were new. So each archive's directory is listed too, in `archives.json.zst`:
every member's name, uncompressed size, and a short hash of its stored
(compressed) bytes. Reading that needs no decompression, and it lets the diff
say "it370812.mod added, c_dvs_hd_s03_c.dds changed" instead of "mdv.eqg
changed". About 2 MB a snapshot after zstd.

A listing can be added to a snapshot taken before this existed, while the
install is still that snapshot: `--archives-only` lists every archive whose
sha256 still matches the manifest, and names the ones that do not.

# Shipped and local

The client ships a `:crc` sidecar beside nearly every file it installs, and
what the player or a third-party tool put in the directory has none. Each row
records whether its sidecar exists (`shipped`), so `tools/diff-client.py` can
tell a patch from a changed UI layout without a list of guesses. Some shipped
files have no sidecar (the launcher's `.pak` files), so this informs the diff
rather than deciding what is snapshotted.

The split is recorded per file in the manifest, so a later reader can tell the
difference between "unchanged" and "not kept".

# Compressed, and committed

zstd-19 takes those twelve from 54 MB to 3.3. The big three are caret-delimited
numbers, which is close to the best case for a compressor, and at that size a
snapshot per patch is an ordinary thing for a repository to carry. Being in git
is the point: a snapshot nobody else can fetch is a snapshot that only helps
the machine it was taken on.

# What it costs to take

The whole install is 14.6 GB and every top-level file is hashed, so a snapshot
is about seventy seconds of reading. That is the price of being able to say
which of the 7,281 moved; nothing here is written back to the game directory.

Usage:
    tools/snapshot-client.py --game-dir ... --label L --archives-only
    tools/snapshot-client.py --game-dir "/path/to/EverQuest"
    tools/snapshot-client.py --game-dir ... --label pre-patch-2026-08-18
    tools/snapshot-client.py --game-dir ... --all-binaries

`tools/prepatch.py` is the usual way in: it takes the snapshot with
`--all-binaries` and checks the install still matches it.
"""

import argparse
import datetime
import hashlib
import struct
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import zlib

# Files whose bytes are kept. Everything else in the client is fingerprinted
# and not stored -- see the header.
KEPT = [
    # What eqdb parses.
    "spells_us.txt",
    "spells_us_str.txt",
    "dbstr_us.txt",
    # Not parsed, kept because a patch moves them and they are cheap: the
    # client's message strings (450 KB), the race table (160 KB) and the zone
    # list (23 KB). Each of these cost eqldb a patch's before-side by being
    # fingerprint-only when it changed.
    "eqstr_us.txt",
    "racedata.txt",
    "Resources/ZoneNames.txt",
    # The binaries a client patch usually rebuilds. ~23 MB raw; their strings
    # are what a diff reads, but keeping them whole means a question nobody
    # thought to ask at snapshot time can still be asked later.
    "eqgame.exe",
    "eqmain.dll",
    "EQGraphics.dll",
    "OptionsEditor.exe",
]
KEPT_TREES = [
    "Resources/Achievements",
    "Resources/Faction",
]
# Kept whole when shipped: the UI definitions, text and small, and the thing a
# UI patch changes. Only files with a `:crc` sidecar, so a custom skin the
# player installed (`uifiles/norrlog/` here) is fingerprinted, not stored.
# The textures beside them stay fingerprint-only.
KEPT_GLOBS = ["uifiles/*/*.xml", "uifiles/*/*.ini"]
# Fingerprinted but never stored: the checksums the client ships beside every
# file. They change whenever their file does and say nothing on their own.
SKIP = (":crc",)
# Trees that are not the client at all: the player's screenshots and logs,
# per-character settings, the browser caches, and EQSage's export folder (a
# third-party tool, 2,700 files, none shipped). Hashing them would add rows
# that change every session and say nothing about a patch.
#
# The launcher is skipped by path prefix, not as a tree: its shipped DLLs are
# patched and stay; its Chromium profile beside them is noise. On Legends that
# profile was 30 of the 68 files one patch "changed".
SKIP_PREFIXES = (
    "Screenshots/", "Logs/", "userdata/", "GPUCache/", ".git/",
    "old_GPUCache_", "eqsage/", "backup/",
    "LaunchPad.libs/LaunchPad.Cache/", "LaunchPad.libs/Logs/",
)
# The file whose column count the spell importer depends on. Legends' went
# from 174 to 190 columns in one patch; recording it per snapshot lets the
# diff say so before trusting a field-by-field comparison.
SPELL_FILE = "spells_us.txt"


def spell_columns(path):
    """Caret-separated fields on the first row, or None if unreadable."""
    try:
        with open(path, encoding="latin-1") as f:
            return len(f.readline().rstrip("\r\n").split("^"))
    except OSError:
        return None


# PFS archives, listed member by member. `.pak` is the launcher's Chromium
# format, not PFS.
ARCHIVES = (".eqg", ".s3d", ".pfs")
ARCHIVES_FILE = "archives.json"
# The directory entry that holds the member names, keyed by its filename CRC.
PFS_NAMES = 0x61580AC9


def pfs_members(path):
    """[(name, size, hash12)] for a PFS archive, or raise ValueError.

    The hash is of the member's stored blocks, compressed as they sit in the
    file, so listing reads the archive once and inflates only the name table.
    """
    b = pathlib.Path(path).read_bytes()
    if len(b) < 12 or b[4:8] != b"PFS ":
        raise ValueError("not a PFS archive")
    off, = struct.unpack_from("<I", b, 0)
    n, = struct.unpack_from("<I", b, off)
    ents = [struct.unpack_from("<III", b, off + 4 + i * 12) for i in range(n)]

    def blocks(pos, size):
        """The member's stored bytes and its inflated content length check."""
        raw, got = bytearray(), 0
        while got < size:
            deflen, inflen = struct.unpack_from("<II", b, pos)
            raw += b[pos:pos + 8 + deflen]
            got += inflen
            pos += 8 + deflen
        return bytes(raw)

    names = [e for e in ents if e[0] == PFS_NAMES]
    if not names:
        raise ValueError("no name table")
    table = blocks(names[0][1], names[0][2])
    text, pos = bytearray(), 0
    while pos < len(table):
        deflen, _ = struct.unpack_from("<II", table, pos)
        text += zlib.decompress(table[pos + 8:pos + 8 + deflen])
        pos += 8 + deflen
    count, = struct.unpack_from("<I", text, 0)
    listed, pos = [], 4
    for _ in range(count):
        ln, = struct.unpack_from("<I", text, pos)
        listed.append(text[pos + 4:pos + 4 + ln - 1].decode("latin-1"))
        pos += 4 + ln
    # Names are in the order of the members' offsets.
    data = sorted((e for e in ents if e[0] != PFS_NAMES), key=lambda e: e[1])
    if len(data) != len(listed):
        raise ValueError(f"{len(listed)} names for {len(data)} members")
    return [(name, size, hashlib.sha256(blocks(at, size)).hexdigest()[:12])
            for name, (_, at, size) in zip(listed, data)]


def list_archives(game_dir, rows):
    """{path: [[name, size, hash12], ...]} for every archive among `rows`.

    An archive that will not parse is recorded with its reason rather than
    dropped, so a later diff can tell "unreadable" from "absent".
    """
    out, bad = {}, 0
    for row in rows:
        rel = row["path"]
        if not rel.lower().endswith(ARCHIVES):
            continue
        try:
            out[rel] = [list(m) for m in pfs_members(game_dir / rel)]
        except (OSError, ValueError, struct.error, zlib.error) as e:
            out[rel] = {"unreadable": str(e)}
            bad += 1
    return out, bad


def write_archives(root, listing):
    """archives.json, zstd'd beside the manifest."""
    plain = root / ARCHIVES_FILE
    plain.write_text(json.dumps(listing, separators=(",", ":"), sort_keys=True) + "\n",
                     encoding="utf-8")
    dst = root / (ARCHIVES_FILE + ".zst")
    if zstd(plain, dst):
        plain.unlink()
        return dst
    return plain


def archives_only(args, game_dir, root):
    """Add a listing to an existing snapshot, from archives that still match it."""
    mf = root / "manifest.json"
    if not mf.is_file():
        sys.exit(f"no snapshot at {root}")
    manifest = json.loads(mf.read_text(encoding="utf-8"))
    rows = [r for r in manifest["files"] if r["path"].lower().endswith(ARCHIVES)]
    same, moved = [], []
    for r in rows:
        p = game_dir / r["path"]
        if p.is_file() and p.stat().st_size == r["size"] and sha256(p) == r["sha256"]:
            same.append(r)
        else:
            moved.append(r["path"])
    listing, bad = list_archives(game_dir, same)
    for rel in moved:
        listing[rel] = {"unreadable": "install no longer matches this snapshot"}
    dst = write_archives(root, listing)
    print(f"listed {len(same)} archive(s) into {dst}"
          f"{f', {bad} unreadable' if bad else ''}"
          f"{f', {len(moved)} no longer match the install' if moved else ''}")
    return 0


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def zstd(src, dst):
    """Compress src to dst. Falls back to a plain copy if zstd is missing."""
    try:
        subprocess.run(["zstd", "-19", "-T0", "-q", "-f", "-o", str(dst), str(src)],
                       check=True)
        return True
    except (FileNotFoundError, subprocess.CalledProcessError):
        shutil.copy2(src, dst.with_suffix(dst.suffix.replace(".zst", "")))
        return False


def main():
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--game-dir", required=True)
    ap.add_argument("--out", default="snapshots")
    ap.add_argument("--game", default="everquest")
    ap.add_argument("--label", default="",
                    help="what this snapshot is, e.g. pre-patch-2026-08-18. "
                         "Defaults to today's date.")
    ap.add_argument("--taken-at", default="",
                    help="ISO date to stamp; defaults to today")
    ap.add_argument("--all-binaries", action="store_true",
                    help="keep every top-level .exe and .dll whole, not just "
                         "the four in KEPT. ~73 MB raw; prepatch.py passes it")
    ap.add_argument("--archives-only", action="store_true",
                    help="only add archives.json to the existing snapshot "
                         "--label names; see the header")
    ap.add_argument("--allow-non-live", action="store_true",
                    help="snapshot even when eqhost.txt does not name the "
                         "live login server")
    args = ap.parse_args()

    game_dir = pathlib.Path(args.game_dir)
    if not game_dir.is_dir():
        sys.exit(f"no game directory at {game_dir}")
    # The patcher fetches whatever the login server's build is, so a client
    # pointed at Test holds Test's files under the same names, and a snapshot
    # of it would diff as though it were a live patch. Live names
    # `lvseq-live-l01.everquest.com`.
    host = game_dir / "eqhost.txt"
    login = re.search(r"^Host=(\S+)", host.read_text(errors="replace"), re.M) \
        if host.is_file() else None
    login_host = login.group(1) if login else ""
    if "-live-" not in login_host and not args.allow_non_live:
        sys.exit(f"refusing: {host} names {login_host or 'no login server'}, "
                 f"not live (--allow-non-live to take it anyway)")

    taken = args.taken_at or datetime.date.today().isoformat()
    label = args.label or taken
    root = pathlib.Path(args.out) / args.game / label
    if args.archives_only:
        return archives_only(args, game_dir, root)
    root.mkdir(parents=True, exist_ok=True)

    kept_names = set(KEPT)
    if args.all_binaries:
        kept_names |= {
            p.name for p in game_dir.iterdir()
            if p.is_file() and p.suffix.lower() in (".exe", ".dll")
        }
    for pat in KEPT_GLOBS:
        for p in sorted(game_dir.glob(pat)):
            if p.is_file() and pathlib.Path(str(p) + ":crc").is_file():
                kept_names.add(str(p.relative_to(game_dir)))
    for tree in KEPT_TREES:
        d = game_dir / tree
        if d.is_dir():
            for p in sorted(d.rglob("*")):
                if p.is_file() and not p.name.endswith(SKIP):
                    kept_names.add(str(p.relative_to(game_dir)))

    files, stored, bytes_raw, bytes_out = [], 0, 0, 0
    for p in sorted(game_dir.rglob("*")):
        if not p.is_file() or p.name.endswith(SKIP):
            continue
        rel = str(p.relative_to(game_dir))
        # Everything the client ships, minus the trees the machine wrote.
        # This was "only the top level and Resources", which left `uifiles/`,
        # `sounds/`, `maps/`, `SpellEffects/` and the launcher -- about 17,000
        # files -- free to change while a diff said nothing had. Legends found
        # that out by missing a UI patch.
        if rel.startswith(SKIP_PREFIXES):
            continue
        try:
            digest, size = sha256(p), p.stat().st_size
        except OSError as e:
            print(f"  unreadable, skipped: {rel} ({e})", file=sys.stderr)
            continue
        row = {"path": rel, "size": size, "sha256": digest, "kept": False,
               "shipped": pathlib.Path(str(p) + ":crc").is_file()}
        bytes_raw += size
        if rel in kept_names:
            dst = root / (rel + ".zst")
            dst.parent.mkdir(parents=True, exist_ok=True)
            zstd(p, dst)
            row["kept"] = True
            stored += 1
            bytes_out += dst.stat().st_size if dst.exists() else 0
        files.append(row)

    manifest = {
        "note": (
            "A copy of the client's data files, taken before a patch "
            "overwrote them. `kept` says whether this snapshot holds the "
            "file's bytes or only its hash: the files eqdb parses are kept "
            "in full, and everything else is fingerprinted so a later "
            "comparison can still say whether it changed."
        ),
        "game": args.game,
        "label": label,
        "taken_at": taken,
        "game_dir_name": game_dir.name,
        "login_host": login_host,
        "all_binaries": bool(args.all_binaries),
        "spell_columns": spell_columns(game_dir / SPELL_FILE),
        "files": files,
    }
    (root / "manifest.json").write_text(
        json.dumps(manifest, indent=1) + "\n", encoding="utf-8")

    listing, bad = list_archives(game_dir, files)
    write_archives(root, listing)

    print(f"snapshot {label} -> {root}")
    print(f"  {len(listing)} archive(s) listed member by member"
          f"{f', {bad} unreadable' if bad else ''}")
    print(f"  {len(files)} file(s) fingerprinted, {stored} kept in full")
    print(f"  {bytes_raw/1e6:.1f} MB seen, {bytes_out/1e6:.1f} MB written")
    return 0


if __name__ == "__main__":
    sys.exit(main())
