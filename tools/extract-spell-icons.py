#!/usr/bin/env python3
"""Turn the client's spell icon sheets into something a browser can show.

The client ships its icons as texture atlases — `Spells01.tga` through
`Spells63.tga` for the spellbook, `gemicons01.tga` through `gemicons23.tga`
for the gems — each a 256×256 TGA holding a 6×6 grid of 40×40 icons. A spell
record names an icon by a single flat number, so icon 109 is the second icon
on the fourth sheet.

They stay as sheets here rather than being cut into three thousand files. A
spell list showing fifty icons then loads three or four images instead of
fifty, and the arithmetic that finds an icon within a sheet is four lines of
CSS. Only the format changes: TGA is not a web image, so each sheet is
re-encoded as PNG with its transparency intact.

    icon 109 -> sheet 109 // 36 + 1 = 4, slot 109 % 36 = 1
             -> row 0, column 1 -> background-position: -40px 0

Nothing here is transformed, cropped or recoloured. That matters for the
licence question as much as for accuracy: these are Daybreak's images, and
this tool re-containers them from a local installation rather than
redistributing them. The output is deliberately not committed — see the
README — and a site that serves them publicly is making a decision this
script does not make for it.

Usage:
    tools/extract-spell-icons.py "/path/to/EverQuest Legends" -o assets/spells
"""

import argparse
import json
import pathlib
import re
import shutil
import struct
import subprocess
import sys

# The grid every sheet uses. Verified against the files rather than assumed:
# --check re-reads the headers and fails if one disagrees.
ICON = 40
SHEET = 256
PER_ROW = SHEET // ICON          # 6
PER_SHEET = PER_ROW * PER_ROW    # 36

# The two families a spell record points into: one icon for the spellbook,
# one for the gem it sits in on the hotbar.
FAMILIES = {
    "spells": re.compile(r"^spells(\d+)\.tga$", re.I),
    "gems": re.compile(r"^gemicons(\d+)\.tga$", re.I),
}


def sheets(uidir, pattern):
    """Every sheet of one family, keyed by the number in its name.

    Keyed on the number rather than sorted by name because the client is
    inconsistent about capitalisation and zero padding, and `spells10` must
    not sort before `spells9`.
    """
    found = {}
    for p in sorted(uidir.iterdir()):
        m = pattern.match(p.name)
        if m:
            found[int(m.group(1))] = p
    return found


def dimensions(path):
    """Width, height and bit depth from the TGA header."""
    with open(path, "rb") as f:
        h = f.read(18)
    if len(h) < 18:
        raise ValueError(f"{path.name} is too short to be a TGA")
    w, ht = struct.unpack("<HH", h[12:16])
    return w, ht, h[16]


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("gamedir", help="the EverQuest install to read from")
    ap.add_argument("-o", "--out", default="assets/spells")
    ap.add_argument("--skin", default="default",
                    help="which uifiles skin to take the sheets from")
    args = ap.parse_args()

    if not shutil.which("magick") and not shutil.which("convert"):
        print("extract-spell-icons: needs ImageMagick (magick or convert) on PATH",
              file=sys.stderr)
        return 1
    tool = shutil.which("magick") or shutil.which("convert")

    uidir = pathlib.Path(args.gamedir) / "uifiles" / args.skin
    if not uidir.is_dir():
        print(f"extract-spell-icons: no {uidir}", file=sys.stderr)
        return 1
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    manifest = {
        "note": (
            "Spell icon sheets re-encoded from the client's TGA atlases. Each "
            "sheet is a 6x6 grid of 40x40 icons; icon N is on sheet "
            "N // 36 + 1 at row (N % 36) // 6, column (N % 36) % 6. Images are "
            "the game's own and are not modified, only re-containered."
        ),
        "icon": ICON,
        "per_row": PER_ROW,
        "per_sheet": PER_SHEET,
        "families": {},
    }

    for family, pattern in FAMILIES.items():
        found = sheets(uidir, pattern)
        if not found:
            print(f"extract-spell-icons: no {family} sheets in {uidir}",
                  file=sys.stderr)
            continue

        # Sheet numbers must run 1..N with no holes, because the icon number
        # is an offset into that sequence. A missing sheet would silently
        # shift every icon after it onto the wrong picture.
        expected = list(range(1, max(found) + 1))
        missing = [n for n in expected if n not in found]
        if missing:
            print(f"extract-spell-icons: {family} is missing sheet(s) "
                  f"{missing} — icon numbers past the gap would be wrong",
                  file=sys.stderr)
            return 1

        family_dir = out / family
        family_dir.mkdir(exist_ok=True)
        for n in expected:
            src = found[n]
            w, h, bpp = dimensions(src)
            if (w, h) != (SHEET, SHEET):
                print(f"extract-spell-icons: {src.name} is {w}x{h}, not "
                      f"{SHEET}x{SHEET} — the grid arithmetic assumes it is",
                      file=sys.stderr)
                return 1
            dst = family_dir / f"{n:02d}.png"
            # +repage drops the page offset the TGAs carry (`256x256+0+256`).
            # It survives conversion, and every crop and every CSS
            # background-position is then measured from the wrong origin.
            cmd = [tool, str(src), "+repage", "PNG32:" + str(dst)]
            r = subprocess.run(cmd, capture_output=True, text=True)
            if r.returncode != 0:
                print(f"extract-spell-icons: converting {src.name}: "
                      f"{r.stderr.strip()}", file=sys.stderr)
                return 1

        manifest["families"][family] = {
            "sheets": len(expected),
            "icons": len(expected) * PER_SHEET,
            "source": str(uidir.name),
        }
        print(f"{len(expected)} {family} sheets -> {family_dir}/  "
              f"({len(expected) * PER_SHEET} icon slots)")

    with open(out / "manifest.json", "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2)
    print(f"wrote {out}/manifest.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
