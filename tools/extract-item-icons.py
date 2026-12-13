#!/usr/bin/env python3
"""Turn the client's item icon sheets into something a browser can show.

The companion to `tools/extract-spell-icons.py`, and the same bargain: the
client ships icons as texture atlases, so they stay as atlases here rather
than being cut into fourteen thousand files. An item list showing fifty icons
then loads a handful of images instead of fifty, and finding one within a
sheet is four lines of CSS.

    dragitem1.dds … dragitem379.dds, each 256×256, a 6×6 grid of 40×40 icons

# The numbering, which is not the obvious one

An item names its icon with a flat number starting at 500. Two things about
turning that into a position are easy to get wrong, and both were got wrong
here before the client was asked:

  * **The grid fills top-to-bottom, not left-to-right.** The client's own
    `EQUI_DragItems.xml` declares `<Grid>true</Grid>` with
    `<Vertical>true</Vertical>`, which is the whole answer. Read row-major,
    every icon lands in the wrong place and looks plausible doing it — a
    Cloth Cap came out a skull on a chain.
  * **The base is 500**, not zero, so `dragitem1` holds icons 500–535.

        icon 639 -> index 139 -> sheet 139 // 36 + 1 = 4, slot 139 % 36 = 31
                 -> column 31 // 6 = 5, row 31 % 6 = 1
                 -> background-position: -200px -40px

    Checked against the pixels: 639 is a cloth cap and 572 is a coiled cord,
    which is what the catalogue says they are.

# DDS, not TGA

The spell sheets are TGA and the item sheets are DDS — compressed, and not a
web image either. ImageMagick re-encodes them to PNG with transparency
intact. Nothing is cropped, scaled or recoloured: these are Daybreak's
images, and this re-containers them from a local installation rather than
redistributing them. The output is deliberately not committed, and a site
that serves them publicly is making a decision this script does not make for
it.

Usage:
    tools/extract-item-icons.py "/path/to/EverQuest" -o assets/items
"""

import argparse
import json
import pathlib
import re
import shutil
import subprocess
import sys

# The grid every sheet uses, and the offset an item's icon number starts at.
ICON = 40
SHEET = 256
PER_COL = SHEET // ICON          # 6
PER_SHEET = PER_COL * PER_COL    # 36
FIRST_ICON = 500

SHEETNAME = re.compile(r"^dragitem(\d+)\.dds$", re.I)


def sheets(uidir):
    """Every item sheet, keyed by the number in its name.

    Keyed on the number rather than sorted by name, so `dragitem10` does not
    sort before `dragitem9`.
    """
    found = {}
    for p in sorted(uidir.iterdir()):
        m = SHEETNAME.match(p.name)
        if m:
            found[int(m.group(1))] = p
    return found


def convert(src, dst, magick):
    """Re-encode one DDS as PNG, keeping the alpha channel."""
    subprocess.run(
        [magick, str(src), f"PNG32:{dst}"],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )


def main():
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("game_dir", help="the EverQuest installation")
    ap.add_argument("-o", "--out", default="assets/items")
    ap.add_argument("--ui", default="uifiles/default",
                    help="where the sheets live inside the installation")
    args = ap.parse_args()

    magick = shutil.which("magick") or shutil.which("convert")
    if not magick:
        raise SystemExit(
            "extract-item-icons: needs ImageMagick (`magick`) to read DDS. "
            "The spell sheets are TGA and can be decoded here; these cannot."
        )

    uidir = pathlib.Path(args.game_dir) / args.ui
    if not uidir.is_dir():
        raise SystemExit(f"extract-item-icons: no {uidir}")

    found = sheets(uidir)
    if not found:
        raise SystemExit(
            f"extract-item-icons: no dragitem*.dds under {uidir}. That is where "
            "the client keeps them; a different UI directory may need --ui."
        )

    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    written = 0
    for n, src in sorted(found.items()):
        dst = out / f"{n:03}.png"
        try:
            convert(src, dst, magick)
        except subprocess.CalledProcessError as e:
            err = (e.stderr or b"").decode(errors="replace").strip()
            print(f"extract-item-icons: {src.name}: {err}", file=sys.stderr)
            continue
        written += 1

    # What the site needs to do the arithmetic, written beside the sheets so
    # a reader of the directory can see the rule rather than infer it.
    highest = max(found)
    (out / "index.json").write_text(
        json.dumps(
            {
                "note": (
                    "Item icon sheets from the client, re-encoded as PNG. An "
                    "item's icon number is flat and starts at 500; the grid "
                    "fills top-to-bottom, which the client's own "
                    "EQUI_DragItems.xml states as Vertical=true."
                ),
                "first_icon": FIRST_ICON,
                "icon_px": ICON,
                "per_sheet": PER_SHEET,
                "per_column": PER_COL,
                "vertical": True,
                "sheets": highest,
                "highest_icon": FIRST_ICON + highest * PER_SHEET - 1,
            },
            indent=1,
        )
        + "\n"
    )

    print(
        f"extract-item-icons: {written} sheet(s) -> {out}", file=sys.stderr
    )
    print(
        f"  icons {FIRST_ICON}–{FIRST_ICON + highest * PER_SHEET - 1}; "
        f"an item numbered above that has no sheet here",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
