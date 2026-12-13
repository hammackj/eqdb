#!/usr/bin/env python3
"""Which expansion each recipe belongs to, from eqtraders' recipe lists.

Nothing eqdb has says when a recipe arrived: the recipe book is a list of
products and components, and an item page on eqtraders says what makes the
item but not when. eqtraders' recipe *lists* do say: each is one tradeskill in
one expansion, headed "Recipes - Alchemy - Shattering of Ro", and its URL
carries the same as a code (`rsa=Alchemy&sub=SOR`).

The lists are not fetched here. The collector VM's harvester
(/opt/collector/eqtraders/harvest-ids.py on the collector host) already walked them
politely and keeps every page in /var/lib/collector/eqtraders/index-cache,
named by the first 16 hex digits of the URL's SHA-1, beside
item-ids.provenance.json, which lists the URLs. Copy both across first:

    rsync -a COLLECTOR:/var/lib/collector/eqtraders/index-cache \\
        COLLECTOR:/var/lib/collector/eqtraders/item-ids.provenance.json \\
        build/eqtraders/

# Reading a list

The expansion is the heading's last part where it names one, and the URL's
`sub` code where the heading is missing (295 older lists have none) or names a
category instead ("Earrings", "Furniture"). Codes are written every which way
-- `SOR`, `SoR`, `SORArmor`, `TOB `, `UFraidseals` -- so the code is folded to
lower case and matched on its leading expansion code. Lists that are not an
expansion's -- "basic", "cultural", deities, gems, classes -- give none, and
their recipes stay unassigned rather than guessed.

The products are the first column of each list's table: a link to the item
page. The other links on the page are components and books, and are not read.

# One recipe, several lists

A list can repeat recipes from another "for your convenience" -- the Shattering
of Ro alchemy list repeats the new distillates that live in the Planes of
Power list with every other distillate tier. The later expansion is taken:
the repeat is there because the recipe is new.

Usage:
    tools/import-recipe-expansions.py build/eqtraders -o assets/recipe-expansions.json
"""
import argparse
import collections
import hashlib
import html
import json
import os
import re
import sys
import urllib.parse

# eqtraders' tradeskill names, as eqdb's recipe book writes them.
SKILLS = {
    "smithing": "Blacksmithing", "jewelcraft": "Jewelry Making",
    "spell research": "Research", "make poison": "Make Poison",
}

# The leading code in a list's `sub`, lower-cased, to the client's expansion
# name. Longest codes are tried first, so `sod` is not read as `so`.
CODES = {
    "pop": "Planes of Power", "loyek": "Legacy of Ykesha", "ldon": "Lost Dungeons of Norrath",
    "god": "Gates of Discord", "oow": "Omens of War", "dron": "Dragons of Norrath",
    "dodh": "Depths of Darkhollow", "por": "Prophecy of Ro", "tss": "The Serpent's Spine",
    "tbs": "The Buried Sea", "sof": "Secrets of Faydwer", "sod": "Seeds of Destruction",
    "uf": "Underfoot", "hot": "House of Thule", "voa": "Veil of Alaris", "rof": "Rain of Fear",
    "cof": "Call of the Forsaken", "tds": "The Darkened Sea", "tbm": "The Broken Mirror",
    "eok": "Empires of Kunark", "ros": "Ring of Scale", "tbl": "The Burning Lands",
    "tov": "Torment of Velious", "cov": "Claws of Veeshan", "tol": "Terror of Luclin",
    "nos": "Night of Shadows", "ls": "Laurion's Song", "tob": "The Outer Brood",
    "sor": "Shattering of Ro", "sov": "Scars of Velious",
}
# What may follow a code and still be that expansion's list.
CODE_TAIL = re.compile(
    r"^(armor|gear|weapons?|quest|seals|raidseals|conv|1hb|1hs|2hb|2hs|2hp|p|h2h|"
    r"ear|pend|ring|sp|sub)?$")
# Gear families named by an expansion letter: `pplate` Planes of Power,
# `lchain` Luclin, `gqplate` Gates of Discord, `vlthr` Velious.
FAMILY = re.compile(r"^(p|pq|l|g|gq|v)(chain|plate|lthr|slk)$")
FAMILY_EXP = {"p": "Planes of Power", "pq": "Planes of Power", "l": "Shadows of Luclin",
              "g": "Gates of Discord", "gq": "Gates of Discord", "v": "Scars of Velious"}


def fold(s):
    s = html.unescape(s).replace("’", "'").replace("–", "-").lower()
    s = re.sub(r"\s+", " ", s).strip()
    return s[4:] if s.startswith("the ") else s


def expansion_names(path):
    doc = json.load(open(path, encoding="utf-8"))
    return {fold(e["name"]): e["name"] for e in doc.get("expansions", [])}


def from_code(sub):
    s = (sub or "").strip().lower()
    m = FAMILY.match(s)
    if m:
        return FAMILY_EXP[m.group(1)]
    for code in sorted(CODES, key=len, reverse=True):
        if s.startswith(code) and CODE_TAIL.match(s[len(code):]):
            return CODES[code]
    return None


def from_heading(text, names):
    m = re.search(r"<h4>\s*Recipes\s*-\s*(.*?)</h4>", text, re.I | re.S)
    if not m:
        return None
    head = html.unescape(re.sub(r"<[^>]+>", "", m.group(1)))
    # "Alchemy - Shattering of Ro", "Pottery – Shattering of Ro": the last part.
    last = re.split(r"\s[-–]\s", head)[-1]
    f = fold(last)
    if f in names:
        return names[f]
    # "Buried Sea", "Serpent's Spine" without their article are folded above;
    # "TBS" and the like are codes in a heading.
    return from_code(last)


# A product row opens with the item: `<tr><td valign="top" class="intable1"><b><a
# href=".../show_item.php?item=N">`. Components sit in a later cell after
# "Components:", and containers after "In:", so neither starts a row.
ROW = re.compile(r"<tr>\s*<td[^>]*class=\"intable\d*\"[^>]*>\s*(?:<b>\s*)?<a href=\"[^\"]*"
                 r"show_item\.php\?item=(\d+)[^\"]*\"[^>]*>(.*?)</a>", re.I | re.S)


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cache", help="the copied eqtraders directory (index-cache/ and "
                                  "item-ids.provenance.json)")
    ap.add_argument("--expansions", default="build/expansions.json",
                    help="the expansion list, for the client's spelling "
                         "[build/expansions.json, else assets/expansions.json]")
    ap.add_argument("-o", "--out", default="assets/recipe-expansions.json")
    args = ap.parse_args()

    exp_path = args.expansions if os.path.isfile(args.expansions) else "assets/expansions.json"
    names = expansion_names(exp_path)
    order = {n: i for i, n in enumerate(json.load(open(exp_path))["expansions"] and
             [e["name"] for e in sorted(json.load(open(exp_path))["expansions"],
                                        key=lambda e: e["sort_order"])])}
    prov = json.load(open(os.path.join(args.cache, "item-ids.provenance.json")))

    found = collections.defaultdict(set)  # (product, skill) -> {expansion}
    lists = unassigned = 0
    for url in prov:
        if "recipe_page" not in url:
            continue
        path = os.path.join(args.cache, "index-cache",
                            hashlib.sha1(url.encode()).hexdigest()[:16] + ".html")
        if not os.path.isfile(path):
            continue
        text = open(path, errors="replace").read()
        q = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
        exp = from_heading(text, names) or from_code(q.get("sub"))
        if not exp:
            unassigned += 1
            continue
        lists += 1
        skills = [SKILLS.get(s.strip().lower(), s.strip().title() if s.strip().islower()
                             else s.strip()) for s in q.get("rsa", "").split(",") if s.strip()]
        for _, product in ROW.findall(text):
            product = " ".join(html.unescape(re.sub(r"<[^>]+>", "", product)).split())
            if not product:
                continue
            for sk in skills or [""]:
                found[(product, sk)].add(exp)

    rows = []
    for (product, skill), exps in sorted(found.items()):
        latest = max(exps, key=lambda e: order.get(e, -1))
        rows.append({"product": product, "skill": skill, "expansion": latest})
    doc = {
        "note": ("Which expansion each recipe arrived in, read from eqtraders' recipe lists "
                 "(one list per tradeskill per expansion). A recipe repeated in a later list "
                 "takes the later expansion. Lists that are not an expansion's -- basic, "
                 "cultural, deity, class -- assign nothing."),
        "source": "eqtraders.com recipe lists, from the collector VM's cache",
        "game": "everquest",
        "recipes": rows,
    }
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, ensure_ascii=False, indent=0)
    by = collections.Counter(r["expansion"] for r in rows)
    print(f"  {lists} expansion lists read, {unassigned} lists with no expansion; "
          f"{len(rows)} recipe(s) placed in {len(by)} expansions")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
