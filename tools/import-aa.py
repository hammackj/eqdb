#!/usr/bin/env python3
"""Import the Alternate Advancement catalogue from eqlwiki.com.

The wiki keeps AAs in plain wikitables — name, rank count, per-rank cost,
description — grouped under headings for General, Archetype, per-class and
Special. That is the whole catalogue eqdb needs, and it is one page, so this
makes exactly one request rather than crawling anything.

Output is JSON for `eqdb-export --aa`, which carries it into a contribution
bundle the same way the recipe book travels. The daemon and the site never
touch the network themselves; this runs when the catalogue needs refreshing
and its output is committed.

What it deliberately preserves:

  * Unknown costs. The wiki writes "3/?/?" where nobody has established the
    later ranks, and those stay `null` rather than becoming zero. An unknown
    cost is not a free rank, and eqdb has parsed observations that can
    sometimes fill the gap — which only works if the gap is still visible.

  * Zero costs. "0" is a real answer: some abilities are granted rather than
    bought. That is different from unknown and is kept apart from it.

Usage:
    tools/import-aa.py [-o aa.json] [--page Alternate_Advancement]
"""

import argparse
import json
import re
import sys
import urllib.error
import urllib.request

WIKI = "https://eqlwiki.com/index.php"
# Identify the tool, as a courtesy to whoever runs the wiki.
UA = "eqdb-aa-import/1.0 (+https://github.com/hammackj/norrlog)"

# "== General AAs ==" / "=== Bard Class AAs ==="
HEADING = re.compile(r"^(={2,3})\s*(.+?)\s*\1\s*$")
# A table row: "| Name || Ranks || Cost || Description"
ROW = re.compile(r"^\|\s*(?!-)(.+)$")
# "1 for all ranks"
FLAT_COST = re.compile(r"^(\d+)\s+for all ranks$", re.I)
# Trailing "Requirements: level 1." on a description.
REQUIREMENTS = re.compile(r"\s*Requirements:\s*(.+?)\.?\s*$", re.I)


def fetch(page):
    url = f"{WIKI}?title={urllib.parse.quote(page)}&action=raw"
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=30) as r:
        return r.read().decode("utf-8", "replace")


def strip_markup(s):
    """Wikitext to plain text, for the handful of constructs that appear here."""
    s = re.sub(r"\[\[[^|\]]*\|([^\]]*)\]\]", r"\1", s)  # [[Target|Label]]
    s = re.sub(r"\[\[([^\]]*)\]\]", r"\1", s)           # [[Target]]
    s = re.sub(r"'''?", "", s)                          # bold / italic
    s = re.sub(r"<[^>]+>", "", s)                       # stray html
    return s.strip()


def parse_cost(field, ranks):
    """A cost field into one entry per rank.

    Returns a list of ints and Nones, one per rank where the wiki says how
    many ranks there are. None means "nobody has written this down", which is
    a different claim from zero and is kept as such.
    """
    field = field.strip()
    if not field:
        return [None] * max(ranks, 0)

    flat = FLAT_COST.match(field)
    if flat:
        return [int(flat.group(1))] * max(ranks, 1)

    out = []
    for tok in field.split("/"):
        tok = tok.strip()
        if tok.isdigit():
            out.append(int(tok))
        else:
            # "?" and anything else unrecognised are both "not established".
            out.append(None)

    # The cost list and the rank count disagree on a few rows. Trust the
    # longer one rather than silently dropping a rank that has a price.
    while ranks > 0 and len(out) < ranks:
        out.append(None)
    return out


def category_for(heading):
    """Which tab a heading's abilities belong under, and the class if any."""
    h = heading.strip()
    if h.lower().startswith("general"):
        return "General", ""
    if h.lower().startswith("archetype"):
        return "Archetype", ""
    if h.lower().startswith("special"):
        return "Special", ""
    m = re.match(r"^(.+?)\s+Class AAs$", h, re.I)
    if m:
        return "Class", m.group(1).strip()
    return "", ""


def parse(text):
    category, klass = "", ""
    in_table = False
    abilities = []
    seen = set()

    for line in text.splitlines():
        h = HEADING.match(line)
        if h:
            cat, k = category_for(h.group(2))
            # A "Class AAs" parent heading sets the category; the per-class
            # subheading beneath it supplies the class.
            if cat:
                category, klass = cat, k
            elif h.group(2).strip().lower().startswith("class"):
                category, klass = "Class", ""
            in_table = False
            continue

        if line.startswith("{|"):
            in_table = True
            continue
        if line.startswith("|}"):
            in_table = False
            continue
        if not in_table or not category:
            continue
        # Header rows and row separators carry no ability.
        if line.startswith("!") or line.startswith("|-"):
            continue

        m = ROW.match(line)
        if not m:
            continue
        cells = [strip_markup(c) for c in m.group(1).split("||")]
        if len(cells) < 3:
            continue

        name = cells[0]
        if not name:
            continue
        try:
            ranks = int(re.sub(r"\D", "", cells[1]) or 0)
        except ValueError:
            ranks = 0
        costs = parse_cost(cells[2], ranks)
        if ranks <= 0:
            ranks = len(costs)

        description = cells[3] if len(cells) > 3 else ""
        requirements = ""
        rq = REQUIREMENTS.search(description)
        if rq:
            requirements = rq.group(1).strip()
            description = description[: rq.start()].strip()

        key = (name.lower(), category, klass)
        if key in seen:
            continue
        seen.add(key)

        abilities.append(
            {
                "name": name,
                "category": category,
                "class": klass,
                "ranks": ranks,
                "costs": costs,
                "description": description,
                "requirements": requirements,
            }
        )
    return abilities


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("-o", "--out", default="aa.json")
    ap.add_argument("--page", default="Alternate_Advancement")
    ap.add_argument("--from-file", help="parse a saved copy instead of fetching")
    args = ap.parse_args()

    if args.from_file:
        text = open(args.from_file, encoding="utf-8").read()
    else:
        try:
            text = fetch(args.page)
        except urllib.error.URLError as e:
            print(f"import-aa: fetching {args.page}: {e}", file=sys.stderr)
            return 1

    abilities = parse(text)
    if not abilities:
        print("import-aa: parsed nothing — has the page layout changed?", file=sys.stderr)
        return 1

    book = {
        # eqlwiki.com is the *Legends* wiki, so everything this tool writes
        # describes that game and nothing else. Stamped into the document
        # rather than left for whoever passes it to an export to remember:
        # this catalogue spent weeks in the EverQuest site because being
        # handed to an EverQuest export was the only thing saying where it
        # came from, and sixteen Legends class abilities were published here
        # that no EverQuest client has ever listed.
        "game": "everquest-legends",
        "note": (
            "Alternate Advancement catalogue transcribed from eqlwiki.com's "
            "Alternate Advancement page. A null cost is a rank nobody has "
            "established, which is not the same as a rank that is free; zero "
            "is a real cost and means the ability is granted rather than "
            "bought."
        ),
        "source": f"https://eqlwiki.com/index.php?title={args.page}",
        "abilities": abilities,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(book, f, indent=2, ensure_ascii=False)

    by_cat = {}
    unknown = 0
    for a in abilities:
        label = f"{a['category']}/{a['class']}" if a["class"] else a["category"]
        by_cat[label] = by_cat.get(label, 0) + 1
        unknown += sum(1 for c in a["costs"] if c is None)
    print(f"{len(abilities)} abilities -> {args.out}")
    print(f"  {unknown} rank costs are unestablished on the wiki")
    for label in sorted(by_cat):
        print(f"  {by_cat[label]:>3}  {label}")
    return 0


if __name__ == "__main__":
    import urllib.parse

    sys.exit(main())
