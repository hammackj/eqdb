#!/usr/bin/env python3
"""Read the AA window's own categories out of screenshots of it.

The client's `/alt list` dump gives ids, per-rank costs and per-rank
descriptions, and says nothing at all about how the game groups an ability.
The Alternate Advancement window says exactly that and nothing else: six tabs
across the top — General, Archetype, Class, Special, Focus, Merc — and a
Category column beside every row.

So the two sources are complements, and this reads the half the log cannot
carry.

# Why OCR is safe here, when it usually is not

Tesseract does a poor job on this UI's numbers: `14/24` comes back as `14724`
and `1/1` as `1M`. None of that matters, because the numbers are not wanted —
the dump already has costs and rank counts, from the client's own words rather
than from a picture of them.

What is wanted is the ability's name and its category, and those are words.
Better still, the set of names is already known: the dump for the same class
lists them. So OCR does not have to be right, only close, and every line is
matched against that list rather than trusted. `Subtie Maiic` becomes `Subtle
Magic` because that is the only known name within reach of it, and a line that
matches nothing is reported rather than invented.

Pass `--names` with the dump for the same class. Without it every line is
taken at face value, which is not recommended for anything but a look.

# The tab is read from the window, not from the filename

The selected tab is drawn in yellow and the others in grey, so it is found by
looking for yellow pixels in the tab bar. Naming fifteen files correctly by
hand is exactly the sort of bookkeeping that is wrong once and silently.

Usage:
    tools/import-aa-window.py shots/*.jpg --names aa-dump.sk.json \\
        --class sk --game eq -o aa-window.sk.json
"""

import argparse
import difflib
import json
import os
import re
import subprocess
import sys

# Where the window sits at 2560x1440 with the default UI. Every one of these
# is an option because none of them is a law: another resolution or a moved
# window needs different numbers, and the alternative — finding the window by
# looking for it — is a great deal of machinery for a job done once a class.
TABS = ["General", "Archetype", "Class", "Special", "Focus", "Merc"]
DEFAULT_TABBAR = "640x26+890+342"
DEFAULT_TABLE = "500x300+890+368"

# A row is a name, a Cur/Max, some more numbers, and a category.
#
# Only the Max is taken from the numbers, and it is the reason to read them at
# all: it is the ability's true rank count, and it is the one thing no dump
# can supply. `/alt list` prints the next rank or two a character could buy,
# never the whole ladder — Leech Touch reads 12/61 in the window and gives two
# ranks in the dump — so without this the site would quietly report a
# sixty-one rank ability as having two.
#
# Cur is deliberately discarded. That is one character's progress, not a fact
# about the ability, and the same rule keeps it out of every other page here.
ROW = re.compile(
    r"^(?P<name>[A-Za-z][A-Za-z0-9 ,'`:\-\.\(\)]+?)\s+"
    r"(?P<cur>\d{1,3})\s*[/17]\s*(?P<max>\d{1,3})"
    r"(?P<rest>(?:\s+\d{1,4}){0,3})\s+"
    r"(?P<category>[A-Za-z][A-Za-z0-9 '\-]+?)\s*$"
)

# The same row with the numbers unreadable. Tried second, so a row whose
# Cur/Max OCR mangled still gives up its category rather than being thrown
# away for the sake of a number: a category and no rank count is more than
# neither, and requiring both cost thirteen rows.
ROW_LOOSE = re.compile(
    r"^(?P<name>[A-Za-z][A-Za-z0-9 ,'`:\-\.\(\)]+?)\s+"
    r"(?P<numbers>[\dOIl/]{1,7}(?:\s+\d{1,4}){0,3})\s+"
    r"(?P<category>[A-Za-z][A-Za-z0-9 '\-]+?)\s*$"
)


def run(cmd, **kw):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, **kw)


# Where each tab's label sits along the strip, measured rather than assumed:
# the yellow of a selected General is centred at x=45, Class at 212 and Merc
# at 463, which is six evenly spaced labels at a pitch of 83.6. Dividing the
# strip into six equal parts does not work — the strip is wider than the tabs
# and the last third of it is empty window.
TAB_FIRST = 45.0
TAB_PITCH = 83.6


def active_tab(path, geometry, work):
    """Which tab is selected, from where the yellow label is.

    The selected tab is drawn in yellow and the rest in grey, so this looks
    for yellow pixels and asks which label they are nearest. Counting matters
    rather than averaging: a label is a thin scatter of bright pixels over a
    dark tab, and its average is the tab.
    """
    w, h = (int(v) for v in geometry.split("+")[0].split("x"))
    raw = subprocess.run(
        ["magick", path, "-crop", geometry, "+repage", "-depth", "8", "rgb:-"],
        check=True, capture_output=True).stdout

    xs = []
    for y in range(h):
        for x in range(w):
            i = (y * w + x) * 3
            if raw[i] > 150 and raw[i + 1] > 140 and raw[i + 2] < 110:
                xs.append(x)
    # A handful of stray bright pixels is not a highlighted tab.
    if len(xs) < 8:
        return None
    centre = sum(xs) / len(xs)
    index = round((centre - TAB_FIRST) / TAB_PITCH)
    return TABS[index] if 0 <= index < len(TABS) else None


def read_rows(path, geometry, work):
    """OCR the table and return (name, category) for every line that is one."""
    png = os.path.join(work, "table.png")
    run(["magick", path, "-crop", geometry, "+repage", "-colorspace", "Gray",
         "-negate", "-resize", "400%", "-unsharp", "0x2", png])
    text = run(["tesseract", png, "-", "--psm", "6"]).stdout
    rows = []
    for line in text.splitlines():
        line = " ".join(line.split())
        if not line or line.lower().startswith(("title", "titie")):
            continue
        m = ROW.match(line)
        top = 0
        if m:
            try:
                top = int(m.group("max"))
            except ValueError:
                top = 0
            # A rank count of nought or a wild one is a misread, not a fact.
            if not 1 <= top <= 999:
                top = 0
        else:
            m = ROW_LOOSE.match(line)
        if m:
            rows.append((m.group("name").strip(),
                         m.group("category").strip(), top))
    return rows


# The fallback for when the client's own list is not to hand. The client
# ships it — dbstr type 19 is the categories that are not an expansion and
# type 36 the mercenary ones — and reading it from there is better than this,
# because a list typed out by hand is a list that goes stale silently.
PLAIN_CATEGORIES = [
    "General", "Tank", "Healer", "Caster DPS", "Melee DPS",
    "Expendable", "Progression", "Item Effect", "EverQuest",
    "Tradeskill", "Racial Innate",
]


def load_names(path):
    """Every ability name OCR may resolve to.

    Two sources work. An `aa-dump.json` names what one class can buy, which
    is the tightest dictionary and therefore the most accurate. The client's
    own `dbstr_us.txt` names every AA in the game — 2,492 of them — which is
    looser but needs no dump first, and so lets a class's screenshots be read
    before anybody has logged that class in.

    dbstr is a caret-separated file where type 1 is an AA's name. It is the
    only place on disk that knows these: the client ships the names and the
    server sends everything else, which is why costs, ranks and categories
    still have to come from a listing and a screenshot.
    """
    if path.endswith(".json"):
        with open(path, encoding="utf-8") as f:
            return [a["name"] for a in json.load(f).get("abilities", [])]

    names = set()
    with open(path, errors="replace") as f:
        for line in f:
            parts = line.rstrip("\n").split("^")
            if len(parts) >= 3 and parts[1] == "1" and parts[2].strip():
                names.add(parts[2])
    return sorted(names)


def load_categories(path):
    """The names the Category column can hold: expansions, plus the few that
    are not expansions.

    OCR misreads these as readily as it misreads a name — Secrets of Faidwer,
    Velil of Alaris, Seeds of Desfruction all came back from one run — and the
    same cure applies: a known list to match against, so a misread lands on
    the real name or is reported.

    Two sources. `dbstr_us.txt` is the client's own and therefore the right
    one: type 20 is the expansions, type 19 the categories that are not
    expansions, type 36 the mercenary ones. An expansions.json works too, but
    it spells four expansions differently from the game — Classic against
    EverQuest, Kunark against Ruins of Kunark — and the window prints the
    game's spelling, so those four cannot match.
    """
    if path.endswith(".json"):
        names = list(PLAIN_CATEGORIES)
        try:
            with open(path, encoding="utf-8") as f:
                names += [x["name"] for x in json.load(f).get("expansions", [])]
        except (OSError, ValueError, KeyError):
            print(f"  no expansion catalogue at {path}; categories taken as read",
                  file=sys.stderr)
        return names

    names = set()
    try:
        with open(path, errors="replace") as f:
            for line in f:
                parts = line.rstrip("\n").split("^")
                if len(parts) >= 3 and parts[1] in ("19", "20", "36") \
                        and parts[2].strip():
                    names.add(parts[2])
    except OSError:
        print(f"  cannot read {path}; falling back to the built-in list",
              file=sys.stderr)
        return list(PLAIN_CATEGORIES)
    return sorted(names | set(PLAIN_CATEGORIES))


def closest(name, known, cutoff):
    """The known ability this OCR'd name is, or None."""
    if not known:
        return name
    hit = difflib.get_close_matches(name, known, n=1, cutoff=cutoff)
    return hit[0] if hit else None


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("shots", nargs="+")
    ap.add_argument("-o", "--out", default="aa-window.json")
    ap.add_argument("--names", help="the dictionary OCR names are matched "
                                    "against: either an aa-dump.json for the "
                                    "same class, or the client's own "
                                    "dbstr_us.txt, which names every AA in "
                                    "the game and so needs no dump first")
    ap.add_argument("--class", dest="klass", default=None)
    ap.add_argument("--game", default="unknown")
    ap.add_argument("--tabbar", default=DEFAULT_TABBAR)
    ap.add_argument("--table", default=DEFAULT_TABLE)
    ap.add_argument("--expansions", default="assets/expansions.json",
                    help="the catalogue the Category column is matched "
                         "against, since most categories are expansion names")
    ap.add_argument("--cutoff", type=float, default=0.72,
                    help="how close an OCR'd name must be to a known one")
    ap.add_argument("--work", default="/tmp")
    args = ap.parse_args()

    known = load_names(args.names) if args.names else []

    categories = load_categories(args.expansions)
    found, unmatched, no_tab, odd_categories = {}, [], [], set()
    for shot in sorted(args.shots):
        tab = active_tab(shot, args.tabbar, args.work)
        if tab is None:
            no_tab.append(os.path.basename(shot))
            continue
        for raw, category, top in read_rows(shot, args.table, args.work):
            name = closest(raw, known, args.cutoff)
            if name is None:
                unmatched.append((os.path.basename(shot), raw, category))
                continue
            # A category that matches nothing known is a misread line, not a
            # new category — 'on 25 31 Expendable' is the top row of a
            # half-scrolled list. Dropped rather than stored, because a row
            # whose category cannot be read has no category to give.
            fixed = closest(category, categories, args.cutoff)
            if fixed is None:
                odd_categories.add(category)
                continue
            category = fixed
            # A later reading of the same ability must agree with the earlier
            # one. Where two disagree the row is dropped: a category read two
            # ways is a category nobody knows.
            prior = found.get(name)
            if prior and (prior["tab"], prior["category"]) != (tab, category):
                prior["conflict"] = True
                continue
            if prior:
                # Two readings of the same row. The larger rank count wins:
                # OCR drops a leading digit far more readily than it invents
                # one, so 61 read once as 61 and once as 1 is 61.
                prior["ranks"] = max(prior.get("ranks", 0), top)
                continue
            found[name] = {"name": name, "tab": tab,
                           "category": category, "ranks": top}

    rows = [a for a in found.values() if not a.pop("conflict", False)]
    ranked = sum(1 for a in rows if a.get("ranks"))
    for a in rows:
        if args.klass:
            a["classes"] = [args.klass]
        a["game"] = args.game

    with open(args.out, "w", encoding="utf-8") as f:
        json.dump({
            "note": ("Tab and Category as the Alternate Advancement window "
                     "shows them. Names are OCR matched against the client's "
                     "own dump for the same class, so a name here is one the "
                     "dump also knows. Numbers in the window are ignored: the "
                     "dump has the costs, from the client's words rather than "
                     "from a picture of them."),
            "shots": len(args.shots),
            "abilities": sorted(rows, key=lambda a: a["name"]),
        }, f, indent=2, ensure_ascii=False)

    by_tab = {}
    for a in rows:
        by_tab[a["tab"]] = by_tab.get(a["tab"], 0) + 1
    print(f"{len(rows)} abilities categorised -> {args.out}")
    print(f"  {ranked} carry a rank count the window knows and no dump can")
    print("  " + ", ".join(f"{t} {n}" for t, n in sorted(by_tab.items())))
    if no_tab:
        print(f"  no tab highlighted in: {', '.join(no_tab)}", file=sys.stderr)
    if odd_categories:
        print(f"  {len(odd_categories)} category name(s) matched nothing known: "
              f"{', '.join(sorted(odd_categories)[:6])}", file=sys.stderr)
    if unmatched:
        print(f"  {len(unmatched)} line(s) matched no known ability:",
              file=sys.stderr)
        for shot, raw, cat in unmatched[:12]:
            print(f"    {shot}: {raw!r} ({cat})", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
