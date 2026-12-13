#!/usr/bin/env python3
"""Pull named spawn points and placeholders (PH) from EQ Resource's expansion pages.

For each zone of an expansion site (fof.eqresource.com, sor.eqresource.com, ...):

    name<zone>.php    the Named Spawn Overview: every named and its spawn markers
    <named>.php       one named: Placeholder (PH), Named Type, Achievement, ...

Two ways in:

  --site fof            fetch the pages. Polite on purpose: obeys robots.txt,
                        waits --delay seconds between requests, caches every page
                        it gets under --cache (a rerun fetches nothing it has),
                        and sends a plain User-Agent naming this script. If the
                        site refuses (403, 429, a Cloudflare challenge) it stops
                        and says so. It does not try to get past a block.

  --from-dir DIR        parse pages you saved from your browser ("Save Page As",
                        HTML only) into DIR. Any file names; each page is
                        recognised by its content. Use this when the site blocks
                        scripts.

Output (--out, JSON): one entry per zone, each named with its facts and points.
Points carry the map coordinates the page draws (EverQuest map space, the same as
the client's maps/<zone>.txt and eqmaps' out-live) and the /loc they come from:
/loc = (-map y, -map x, z).

The data is EQ Resource's work; credit them wherever it is shown.

Usage:
    tools/eqresource-named.py --site fof [--zone avariceplaneofgreed] [--delay 5]
    tools/eqresource-named.py --from-dir ~/Downloads/eqr
"""
import argparse
import glob
import html
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
import urllib.robotparser

UA = "eqdb-named-crawler/1.0 (personal, rate-limited; python-urllib)"


class Blocked(Exception):
    pass


# ---------------------------------------------------------------- fetching

class Fetcher:
    def __init__(self, base, cache, delay):
        self.base = base.rstrip("/") + "/"
        self.cache = cache
        self.delay = delay
        self.last = 0.0
        os.makedirs(cache, exist_ok=True)
        self.robots = urllib.robotparser.RobotFileParser(self.base + "robots.txt")
        try:
            self.robots.read()
        except Exception as e:  # unreadable robots.txt: treat as "nothing allowed"
            raise Blocked(f"could not read {self.base}robots.txt: {e}")

    def get(self, page):
        path = os.path.join(self.cache, re.sub(r"[^A-Za-z0-9._-]", "_", page) or "index.html")
        if os.path.isfile(path):
            return open(path, encoding="utf-8").read()
        url = self.base + page
        if not self.robots.can_fetch(UA, url):
            raise Blocked(f"robots.txt disallows {url}")
        wait = self.last + self.delay - time.time()
        if wait > 0:
            time.sleep(wait)
        self.last = time.time()
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                text = r.read().decode("utf-8", errors="replace")
        except urllib.error.HTTPError as e:
            if e.code in (403, 429, 503):
                raise Blocked(f"{url}: HTTP {e.code}; the site is refusing scripted requests")
            raise
        # Every real page carries Cloudflare's beacon (".../challenge-platform/scripts/
        # precursor/main.js"), so that path alone means nothing; an actual challenge
        # is the interstitial page, which carries _cf_chl_opt / "Just a moment...".
        if "_cf_chl_opt" in text or "<title>Just a moment" in text:
            raise Blocked(f"{url}: got a Cloudflare challenge page instead of content")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(text)
        print(f"  fetched {page}", file=sys.stderr)
        return text


# ---------------------------------------------------------------- parsing

def text_of(s):
    return " ".join(html.unescape(re.sub(r"<[^>]+>", " ", s)).split())


def marker_groups(doc):
    """Every markerGroups array in the page's map scripts, concatenated."""
    dec, out = json.JSONDecoder(), []
    for m in re.finditer(r'"markerGroups"\s*:\s*', doc):
        try:
            groups, _ = dec.raw_decode(doc, m.end())
        except ValueError:
            continue
        out.extend(groups)
    return out


def point(p):
    x, y, z = p.get("x"), p.get("y"), p.get("z")
    loc = None
    if x is not None and y is not None:
        loc = [round(-y), round(-x)] + ([round(z)] if z is not None else [])
    return {"map": [round(x, 2), round(y, 2), None if z is None else round(z, 2)], "loc": loc}


def crumb_zone(doc):
    """(zone name, zone overview href) from the breadcrumb line."""
    m = re.search(r'<div class="crumb-line">(.*?)</div>', doc, re.S)
    if not m:
        return None, None
    crumb = m.group(1)
    links = re.findall(r'<a href="([^"]+)">(.*?)</a>', crumb)
    bold = re.search(r"<b>(.*?)</b>", crumb)
    if "named-page" in doc and len(links) >= 2:  # Expansion > Zone > <b>Named</b>
        return text_of(links[-1][1]), links[-1][0]
    return (text_of(bold.group(1)) if bold else None), None


def parse_overview(doc):
    """A name<zone>.php page: zone, its map's geometry key, every named + points."""
    zone, _ = crumb_zone(doc)
    geo = re.search(r'"geoKey"\s*:\s*"([^"]+)"', doc)
    named = {}
    for m in re.finditer(r'<a class="name-entry"\s+href="([^"]+)"\s+data-eqmap-n="(\d+)">(.*?)</a>', doc, re.S):
        label = re.search(r'<span class="name-label">(.*?)</span>', m.group(3), re.S)
        name = text_of(label.group(1)) if label else ""
        named[m.group(2)] = {"name": name, "page": m.group(1), "points": []}
    for g in marker_groups(doc):
        for p in g.get("points", []):
            n = str(p.get("n", ""))
            entry = named.setdefault(n, {"name": p.get("name", ""), "page": None, "points": []})
            entry["points"].append(point(p))
    ov = re.search(r'href="(name[a-z0-9]+\.php)"[^>]*aria-current="page"|aria-current="page"\s+href="(name[a-z0-9]+\.php)"', doc)
    return {"zone": zone, "page": (ov.group(1) or ov.group(2)) if ov else None,
            "map": geo.group(1) if geo else None,
            "named": [named[k] for k in sorted(named, key=lambda k: int(k) if k.isdigit() else 999)]}


def parse_named(doc):
    """A <named>.php page: its facts (PH, type, achievement, ...) and points."""
    zone, zone_href = crumb_zone(doc)
    title = re.search(r'<h1 class="zone-title">(.*?)</h1>', doc, re.S)
    facts = {}
    for m in re.finditer(r'<div class="k">(.*?)</div>\s*<div class="v[^"]*">(.*?)</div>', doc, re.S):
        facts[text_of(m.group(1))] = text_of(m.group(2))
    points = [point(p) for g in marker_groups(doc) for p in g.get("points", [])]
    return {"zone": zone, "zone_page": zone_href, "name": text_of(title.group(1)) if title else None,
            "ph": facts.get("Placeholder (PH)"), "type": facts.get("Named Type"),
            "achievement": facts.get("Achievement"), "facts": facts, "points": points}


def kind(doc):
    if "name-page" in doc and "name-entry" in doc:
        return "overview"
    if "named-page" in doc:
        return "named"
    return None


def merge(zone, details):
    """Fold named-page facts into the overview's entries (matched by name)."""
    by_name = {d["name"].lower(): d for d in details if d.get("name")}
    for n in zone["named"]:
        d = by_name.pop(n["name"].lower(), None)
        if d:
            n.update({k: d[k] for k in ("ph", "type", "achievement", "facts")})
            if not n["points"]:
                n["points"] = d["points"]
    for d in by_name.values():  # a named page with no overview entry
        zone["named"].append({"name": d["name"], "page": None, "points": d["points"],
                              **{k: d[k] for k in ("ph", "type", "achievement", "facts")}})
    return zone


# ---------------------------------------------------------------- modes

def crawl(args):
    site = args.site if "." in args.site else f"https://{args.site}.eqresource.com/"
    if not site.startswith("http"):
        site = "https://" + site
    f = Fetcher(site, os.path.join(args.cache, re.sub(r"\W", "_", site.split("//")[1])), args.delay)
    home = f.get("")
    zones = sorted(set(re.findall(r'href="name([a-z0-9]+)\.php"', home)))
    if args.zone:
        zones = [z for z in zones if z in args.zone]
    print(f"  {len(zones)} zone(s) with a named overview", file=sys.stderr)
    out = []
    for z in zones:
        zone = parse_overview(f.get(f"name{z}.php"))
        zone["page"] = f"name{z}.php"
        zone["site"] = site
        details = [parse_named(f.get(n["page"])) for n in zone["named"] if n.get("page")]
        out.append(merge(zone, details))
    return out


def from_dir(args):
    overviews, details = [], []
    for path in sorted(glob.glob(os.path.join(args.from_dir, "**", "*"), recursive=True)):
        if not os.path.isfile(path):
            continue
        doc = open(path, encoding="utf-8", errors="replace").read()
        k = kind(doc)
        if k == "overview":
            overviews.append(parse_overview(doc))
        elif k == "named":
            details.append(parse_named(doc))
    out = []
    for zone in overviews:
        mine = [d for d in details if d["zone"] == zone["zone"]]
        out.append(merge(zone, mine))
    known = {z["zone"] for z in overviews}
    for d in details:  # named pages saved without their zone's overview
        if d["zone"] not in known:
            known.add(d["zone"])
            out.append(merge({"zone": d["zone"], "page": d["zone_page"], "map": None, "named": []},
                             [x for x in details if x["zone"] == d["zone"]]))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    src = ap.add_mutually_exclusive_group(required=True)
    src.add_argument("--site", help="expansion subdomain (fof, sor, tob, ...) or a full URL")
    src.add_argument("--from-dir", help="directory of pages saved from a browser")
    ap.add_argument("--zone", nargs="*", help="only these zones (the slug in name<zone>.php)")
    ap.add_argument("--delay", type=float, default=5.0, help="seconds between requests [5]")
    ap.add_argument("--cache", default="build/eqresource/pages")
    ap.add_argument("--out", default="build/eqresource/named.json")
    args = ap.parse_args()
    try:
        zones = crawl(args) if args.site else from_dir(args)
    except Blocked as e:
        sys.exit(f"eqresource-named: stopped: {e}\n"
                 f"  Save the pages from your browser into a folder and use --from-dir instead.")
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump({"source": "EQ Resource (eqresource.com)", "zones": zones}, fh, ensure_ascii=False, indent=1)
    for z in zones:
        noph = sum(1 for n in z["named"] if not n.get("ph"))
        print(f"  {z['zone']}: {len(z['named'])} named, "
              f"{sum(len(n['points']) for n in z['named'])} points"
              + (f", {noph} without PH" if noph else ""))
    print(f"  wrote {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
