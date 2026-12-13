#!/usr/bin/env python3
"""Render what a patch added to the client's art, for its patch page.

Writes `assets/patch-media/<label>/`: one PNG a subject and a `media.json`
listing them in groups, which the patch page shows below the announcement
when the directory is there. The pictures come from `tools/render-model.py`,
drawn from the installed client's own files.

# What goes in

Only what the diff says moved, and only what moved visibly. The table below
is per patch and written by hand from the member-by-member diff of the
changed archives, because "the archive changed" overstates it: the 22 Oct
2026 patch rewrote 2,349 house items in `house_items00`-`09`, and every one
of them is the same mesh shifted by a constant -- a new pivot, not a new
look. Four are new, and those four are here.

The client on disk has to be the patched one. A subject the archive does not
have stops the run rather than drawing nothing under a caption.

Zones are drawn opaque at 1280x720; everything else is
transparent and square, so it sits on the reader's palette like the spell
pictures do.

Usage:
    tools/render-patch-media.py                       every patch in the table
    tools/render-patch-media.py 2026-10-22-post-patch
    tools/render-patch-media.py --game-dir DIR
"""

import argparse
import concurrent.futures
import json
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent

# Per patch label: (group, [(slug, title, note, archive, render-model args)]).
# A group whose title starts "Zone" is drawn wide. `["--image", MEMBER]`
# draws a texture out of the archive flat, for art that is a surface rather
# than a model.
#
# Written by hand from the member-by-member archive diff (`diff-client.py`
# with archive listings on both sides), not from the file list: the 1 Dec
# patch "changed" four armor archives, and 41 of their 1,330 models moved by
# a vertex split or less. The twelve new ones are here; the rest are not.
PATCHES = {
    # Favors of Fortune. The six planes shipped on 12 and 23 Nov and were
    # switched on in ZoneNames.txt by this patch (zones 888-893).
    "2026-12-01-post-patch": [
        ("Zones", [
            ("polove", "Amaranth, Plane of Love", "new", "polove.eqg",
             ["--zone", "--pitch", "-40", "--yaw", "30"]),
            ("podesire", "Emberheart, Plane of Desire", "new", "podesire.eqg",
             ["--zone", "--pitch", "-40", "--yaw", "30"]),
            ("pogreed", "Avarice, Plane of Greed", "new", "pogreed.eqg",
             ["--zone", "--pitch", "-40", "--yaw", "30"]),
            # Two areas 9,000 units apart; the main one is 88% of the
            # geometry, and framed together it is a speck in a corner.
            ("pomad", "Bedlam, Plane of Madness", "new; main area only", "pomad.eqg",
             ["--zone", "--within", "-2000", "-2000", "2000", "2000",
              "--pitch", "-40", "--yaw", "30"]),
            ("poluck", "Serendyl, Plane of Luck", "new", "poluck.eqg",
             ["--zone", "--pitch", "-40", "--yaw", "30"]),
            ("poguile", "Averness, Plane of Guile", "new", "poguile.eqg",
             ["--zone", "--pitch", "-40", "--yaw", "30"]),
        ]),
        # The rifts between the planes, new in fofzonerift.eqg.
        ("Portals", [
            (f"portal-{slug}", title, "new", "fofzonerift.eqg",
             ["-m", f"{member}.mod", "--yaw", "20", "--pitch", "10"])
            for slug, title, member in (
                ("love", "Rift to Love", "obp_portallove"),
                ("luck", "Rift to Luck", "obp_portalluck"),
                ("desire", "Rift to Desire", "obp_portal_desire"),
                ("greed", "Rift to Greed", "obp_portal_greed"),
                ("madness", "Rift to Madness", "obp_portal_mad"),
                ("switch", "Portal switch", "obj_portal_switch"))
        ]),
        # The Favors of Fortune armor. Each set is worn meshes, not textures
        # on the stock bodies: eleven models a body (head, chest, two upper
        # arms, two forearms, two hands, legs, two feet), stored in place, so
        # drawn together they stand as the suit in the bind pose. Twenty
        # bodies a set at one scale -- the client sizes them per race -- and
        # nothing in the archive says which race each is, so they are
        # numbered. Cloth gained a twenty-first body in this patch, the
        # eleven new models IT369640-IT369650.
        ("Armor", [
            ("suit-cloth-new", "Cloth, new body", "new: IT369640-IT369650", "luck_cloth.eqg",
             ["--suits", "369640", "1"]),
        ]),
        ("Armor on every body", [
            (f"suits-{m}", f"{m.title()}", "20 bodies", f"luck_{m}.eqg", ["--suits", str(first), "20"])
            for m, first in (("cloth", 370000), ("leather", 370400),
                             ("chain", 369600), ("plate", 370800))
        ]),
        # kpl.eqg is from June; this patch added it to the on-demand list.
        # One of its two bodies: drawn together they overlap.
        ("Creatures", [
            ("kpl", "Man Eating Plant", "newly in use", "kpl.eqg",
             ["--mesh", "KPL00", "--yaw", "90"]),
        ]),
        # Race 431's new texture sets, s01-s04 beside the s00 it had. The
        # Dervish is an EQG skinned model this renderer does not pose, so the
        # surfaces are shown flat.
        ("Dervish texture sets", [
            (f"dervish-s0{n}", f"Texture set {n}", "new", "mdv.eqg",
             ["--image", f"c_dvs_hd_s0{n}_c.dds"])
            for n in (1, 2, 3, 4)
        ]),
    ],
}

SQUARE = 360
WIDE = (1280, 720)
# Groups drawn full width, besides the zones.
WIDE_GROUPS = {"Armor on every body"}
# Models a worn-armor body is made of, in id order. See the 1 Dec table.
SUIT_PIECES = 11

sys.path.insert(0, str(HERE))
import eqmodels  # noqa: E402

# The playable bodies an armor set can be drawn on, by the race code its
# textures start with: `hum` in `humch1701.bmp`. Order is the page's.
RACES = [("hu", "Human"), ("ba", "Barbarian"), ("er", "Erudite"), ("el", "Wood Elf"),
         ("hi", "High Elf"), ("da", "Dark Elf"), ("ha", "Half Elf"), ("dw", "Dwarf"),
         ("tr", "Troll"), ("og", "Ogre"), ("ho", "Halfling"), ("gn", "Gnome"),
         ("ik", "Iksar")]
BODIES = ("global_chr.s3d", "global4_chr.s3d")


def lineup(game, td, slug, n):
    """Armor set `n` on every body whose textures it ships, as one sheet."""
    have = {k[:3] for k in eqmodels.archive(game / f"global{n}_amr.s3d")
            if k.lower().endswith(".bmp")}
    where = {}
    for arc in BODIES:
        files = eqmodels.archive(game / arc)
        for k, raw in files.items():
            if k.lower().endswith(".wld"):
                for sk in eqmodels.skeletons(raw):
                    where.setdefault(sk["tag"].lower(), arc)
    rows = []
    for sex in ("m", "f"):
        row = []
        for code, race in RACES:
            tag = code + sex
            if tag not in have:
                continue
            if tag not in where:
                raise RuntimeError(f"{slug}: set {n} has {tag} textures and no body for them")
            prefix = pathlib.Path(td) / f"{slug}-{tag}"
            r = subprocess.run(
                [sys.executable, str(HERE / "render-model.py"), str(game / where[tag]),
                 "--model", tag.upper(), "--texture", str(n),
                 "--textures-from", str(game / f"global{n}_amr.s3d"),
                 "--size", "500", "500", "--transparent", "-o", str(prefix)],
                capture_output=True, text=True)
            made = sorted(pathlib.Path(td).glob(f"{slug}-{tag}-*.png"))
            if r.returncode or len(made) != 1:
                raise RuntimeError(f"{slug}: {tag} made {len(made)} picture(s)\n{r.stderr}")
            row.append(made[0])
        rows.append(row)
    cols = max(len(r) for r in rows)
    out = pathlib.Path(td) / f"{slug}.final.png"
    cells = []
    for row in rows:
        for p in row + [None] * (cols - len(row)):
            cells.append(str(p) if p else "xc:none")
    subprocess.run(["magick", "montage", *cells, "-trim", "-tile", f"{cols}x",
                    "-geometry", "140x300+6+10", "-background", "none", "-depth", "8", "-strip",
                    str(out)], check=True)
    return out.read_bytes(), "png"


def suits(game, td, slug, archive, first, count):
    """`count` worn-armor bodies from IT`first` on, each drawn whole, as one image.

    One body is a single square tile; several are a lineup sheet, ten a row.
    """
    import importlib.util
    import numpy as np
    spec = importlib.util.spec_from_file_location("render_model", HERE / "render-model.py")
    rm = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(rm)
    files = eqmodels.archive(game / archive)
    lower = {k.lower(): v for k, v in files.items()}
    decoded, cells = {}, []
    for b in range(count):
        parts = []
        for k in range(SUIT_PIECES):
            name = f"it{first + SUIT_PIECES * b + k}.mod"
            if name not in files:
                raise RuntimeError(f"{slug}: {archive} has no {name}")
            part = rm.eqg_parts(eqmodels.eqg_mesh(files[name]), lower, decoded)
            if part:
                parts.append(part)
        # Yaw 270: the suits are stored facing -x, and 90 showed their backs.
        img = rm.draw(parts, 420, 600, np.radians(270), np.radians(10), False, 110, False,
                      bg=rm.KEY)
        cell = pathlib.Path(td) / f"{slug}-{b:02d}.png"
        rm.write_png(str(cell), img, True)
        cells.append(str(cell))
    out = pathlib.Path(td) / f"{slug}.final.png"
    if count == 1:
        subprocess.run(["magick", cells[0], "-trim", "+repage", "-resize",
                        f"{SQUARE - 20}x{SQUARE - 20}", "-background", "none", "-gravity",
                        "center", "-extent", f"{SQUARE}x{SQUARE}", "-strip", str(out)],
                       check=True)
    else:
        subprocess.run(["magick", "montage", *cells, "-trim", "-tile", "10x",
                        "-geometry", "110x160+4+6", "-background", "none", "-strip",
                        str(out)], check=True)
    return out.read_bytes(), "png"


def flat(game, td, slug, archive, member):
    """A texture out of an archive, as a square PNG. DDS is stored bottom-up."""
    files = eqmodels.archive(game / archive)
    if member not in files:
        raise RuntimeError(f"{slug}: {archive} has no {member}")
    src = pathlib.Path(td) / member
    src.write_bytes(files[member])
    out = pathlib.Path(td) / f"{slug}.final.png"
    flip = ["-flip"] if member.lower().endswith(".dds") else []
    subprocess.run(["magick", str(src), *flip, "-resize", f"{SQUARE}x{SQUARE}",
                    "-strip", str(out)], check=True)
    return out.read_bytes(), "png"


def render(game, td, slug, archive, extra, wide):
    """One subject, finished, as `(bytes, extension)`.

    A still is trimmed, framed and stripped PNG. An animation is the GIF
    render-model wrote, as it wrote it: its camera is already fixed across
    the frames, and trimming each frame on its own would undo that.
    """
    if extra[:1] == ["--suits"]:
        return suits(game, td, slug, archive, int(extra[1]), int(extra[2]))
    if extra[:1] == ["--image"]:
        return flat(game, td, slug, archive, extra[1])
    if extra[:1] == ["--lineup"]:
        return lineup(game, td, slug, int(extra[1]))
    extra = [x.replace("{game}", str(game)) for x in extra]
    prefix = pathlib.Path(td) / slug
    size = WIDE if wide else (SQUARE, SQUARE)
    if "--animate" in extra:
        r = subprocess.run(
            [sys.executable, str(HERE / "render-model.py"), str(game / archive),
             "--size", str(size[0]), str(size[1]), "-o", str(prefix), *extra],
            capture_output=True, text=True)
        made = sorted(pathlib.Path(td).glob(f"{slug}-*.gif"))
        if r.returncode or len(made) != 1:
            raise RuntimeError(f"{slug}: render-model made {len(made)} animation(s)\n{r.stderr}")
        return made[0].read_bytes(), "gif"
    if "--turntable" in extra:
        # One sheet of the views, each trimmed to the same square, four a
        # row: a strip of eight is too long to read on a page.
        r = subprocess.run(
            [sys.executable, str(HERE / "render-model.py"), str(game / archive),
             "--size", "600", "600", "-o", str(prefix), "--transparent", *extra],
            capture_output=True, text=True)
        made = sorted(pathlib.Path(td).glob(f"{slug}-*.png"))
        if r.returncode or not made:
            raise RuntimeError(f"{slug}: render-model made no views\n{r.stderr}")
        out = pathlib.Path(td) / f"{slug}.final.png"
        subprocess.run(["magick", "montage", *map(str, made), "-trim", "-tile", "4x",
                        "-geometry", "360x360+8+8", "-background", "none", "-strip",
                        str(out)], check=True)
        return out.read_bytes(), "png"
    r = subprocess.run(
        [sys.executable, str(HERE / "render-model.py"), str(game / archive),
         "--size", str(size[0]), str(size[1]), "-o", str(prefix), *extra,
         *([] if wide else ["--transparent"])],
        capture_output=True, text=True)
    made = sorted(pathlib.Path(td).glob(f"{slug}-*.png"))
    if r.returncode or len(made) != 1:
        raise RuntimeError(f"{slug}: render-model made {len(made)} picture(s)\n{r.stderr}")
    out = pathlib.Path(td) / f"{slug}.final.png"
    if wide:
        # The textures are dark and the camera frames a sphere round the
        # whole zone, so a frame is mostly empty and mostly black. Trimmed to
        # what was drawn, lifted, and set back in 16:9.
        # Lifted last, so the padding is lifted with the background it
        # matches; lifted first, the zone sat on a lighter rectangle.
        cmd = ["magick", str(made[0]), "-fuzz", "2%", "-trim", "+repage",
               "-resize", f"{size[0] - 80}x{size[1] - 80}",
               "-background", "#14161a", "-gravity", "center",
               "-extent", f"{size[0]}x{size[1]}", "-level", "0%,78%"]
    else:
        cmd = ["magick", str(made[0]), "-trim", "+repage",
               "-resize", f"{SQUARE - 40}x{SQUARE - 40}", "-background", "none",
               "-gravity", "center", "-extent", f"{SQUARE}x{SQUARE}"]
    subprocess.run(cmd + ["-strip", str(out)], check=True)
    return out.read_bytes(), "png"


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("labels", nargs="*", help="patch labels (default: every one in the table)")
    ap.add_argument("--game-dir", default="")
    ap.add_argument("-o", "--out", default=str(ROOT / "assets/patch-media"))
    ap.add_argument("--only", action="append", default=[], metavar="PREFIX",
                    help="redraw only subjects whose slug starts with this; the "
                         "rest keep their existing pictures")
    args = ap.parse_args()

    game = pathlib.Path(args.game_dir or json.load(open(ROOT / "eqdb.json"))["game_dir"])
    labels = args.labels or list(PATCHES)
    unknown = [lb for lb in labels if lb not in PATCHES]
    if unknown:
        sys.exit(f"render-patch-media: no table for {', '.join(unknown)}")
    missing = sorted({a for lb in labels for _g, items in PATCHES[lb] for *_x, a, _e in items
                      if not (game / a).exists()})
    if missing:
        sys.exit(f"render-patch-media: not in {game}: {', '.join(missing)}")

    for label in labels:
        out = pathlib.Path(args.out) / label
        out.mkdir(parents=True, exist_ok=True)
        groups = []
        with tempfile.TemporaryDirectory() as td, \
                concurrent.futures.ThreadPoolExecutor(max_workers=6) as pool:
            jobs = {}
            for group, items in PATCHES[label]:
                wide = group.startswith("Zone") or group in WIDE_GROUPS
                for slug, _t, _n, archive, extra in items:
                    if args.only and not slug.startswith(tuple(args.only)):
                        continue
                    jobs[slug] = pool.submit(render, game, td, slug, archive, extra, wide)
            failed = []
            for group, items in PATCHES[label]:
                entries = []
                for slug, title, note, _a, _e in items:
                    if slug not in jobs:
                        kept = [p for p in (out / f"{slug}.png", out / f"{slug}.gif") if p.is_file()]
                        if not kept:
                            failed.append(f"{slug}: not redrawn (--only) and no picture to keep")
                            continue
                        entries.append({"file": kept[0].name, "title": title, "note": note})
                        continue
                    try:
                        data, ext = jobs[slug].result()
                    except Exception as e:  # noqa: BLE001 -- reported, then the run stops
                        failed.append(str(e))
                        continue
                    (out / f"{slug}.{ext}").write_bytes(data)
                    entries.append({"file": f"{slug}.{ext}", "title": title, "note": note})
                groups.append({"title": group,
                               "wide": group.startswith("Zone") or group in WIDE_GROUPS,
                               "items": entries})
            if failed:
                sys.exit("render-patch-media: refusing to write media.json:\n  "
                         + "\n  ".join(failed))
        # `image-diff.py` writes its texture groups into the same file and
        # replaces only its own; this does the same from the other side, so a
        # rerun of either keeps the other's. Renders go first on the page.
        path = out / "media.json"
        old = json.load(open(path))["groups"] if path.is_file() else []
        kept = [g for g in old if g.get("source") == "image-diff"]
        path.write_text(json.dumps({"groups": groups + kept}, indent=1) + "\n")
        n = sum(len(g["items"]) for g in groups)
        print(f"render-patch-media: {label}: {n} picture(s) in {out}", file=sys.stderr)


if __name__ == "__main__":
    main()
