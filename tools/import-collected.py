#!/usr/bin/env python3
"""Fold what the norrlog collector read off the wire into eqdb's inputs.

The collector -- the Norrlog daemon, norrlogd, built with `--features
collect` (its "Collector" tab in Norrlog shows what it holds) -- watches
EverQuest's own traffic and keeps records in a SQLite store on this machine:
items, recipes, tasks, NPC positions and zones. Nothing is sent anywhere -- this reads that store directly,
read-only, and writes files the exporter already knows how to take. There is
no endpoint and no upload: the store is local, and so is everything here.

# What is read, and what is not

Only `kind` item, recipe, task, zone, taskloc, taskkill, npcspot, npclevel,
zonepoint, door, teleport, event and calendar, and only `game` 'eq'. A capture also holds
guild rosters, messages of the day and other players' names; the collector
does not keep those, and this would not read them if it did. The `raw` column
(the packet bytes behind each record) is never selected. Nothing in a record
describes the character: the collector strips journal slots, progress and
times before it stores a task.

# Where each kind goes

  items    -> collected-inventory.json, the shape tools/import-inventory.py
              writes. An item the game sent is an item eqdb has met, which is
              the gate the community catalogue sits behind
              (`Store::catalogue_item`): seeing it on the wire lets the
              catalogue's row for it be shown. The wire's own stats are not
              loaded yet -- `eqdb-ingest --items` replaces the catalogue
              wholesale, so they need an additive load first.

  recipes  -> recipes.json: the configured recipe book with the game's own
              recipes added where the book has none. The book wins where both
              have one; it knows containers and yields the window does not
              send. A recipe the window named but never opened carries no
              component list, which eqdb keeps apart from an empty one.

  tasks    -> quests.json: the hand-written quests file with every task added
              as a quest (`task: true`, `source: "wire"`). A written-up quest
              of the same name keeps its own text and only has its gaps
              filled, the rule the exporter's own merge uses.

The exporter reads these in place of the configured book and quests file;
tools/refresh.sh passes them with --recipes and --quests.

# Naming a recipe's product

The window sends the recipe's name, which is usually its product's and
sometimes not: "Fishbone Darts (Nightmare Cichlid)" makes Fishbone Darts, and
"Voidstone Infused Privet Extract (2)" is the second way to make the extract.
eqdb keys a recipe by its product, so a trailing parenthesis is dropped when
the shorter name is an item and the full one is not -- checked against the
site database's catalogue, so "Sallet (Exaltation)" keeps its name.

# Zones

A task's steps carry zone ids, never names. The client's
Resources/ZoneNames.txt maps them (`id^name^...^expansion`), so the game
directory is read for it. A quest's zone is the zone most of its steps are in;
a step elsewhere names its own.

Usage:
    tools/import-collected.py --game-dir "$GAME" --book build/recipes-vm.json \\
        --quests assets/quests.json --db eqdb.sqlite --out-dir build
"""
import argparse
import collections
import json
import os
import pathlib
import re
import sqlite3
import sys

DEFAULT_STORE = "~/.local/share/norrlog-collector/collected.sqlite"
SITE_GAME = "everquest"
# The layouts this was written against. A record in another one is still read
# -- the fields used here are few and stable -- but said, since a new layout
# means the collector's reading changed and the numbers deserve a look.
KNOWN_LAYOUTS = {
    "item": {"eq-2026-11-30"},
    "recipe": {"recipe-2026-12-01"},
    "task": {"task-2026-12-01", "task-2026-12-01b", "task-2026-12-01c"},
    "zone": {"zone-2026-12-01"},
    "npc": {"npc-2026-12-01"},
    "taskloc": {"taskloc-2026-12-07"},
    "taskkill": {"taskkill-2026-12-07"},
    "npcspot": {"npcspot-2026-12-07"},
    "npclevel": {"npclevel-2026-12-07"},
    "zonepoint": {"zonepoint-2026-12-07"},
    "door": {"door-2026-12-07"},
    "event": {"event-2026-12-07"},
    "calendar": {"calendar-2026-12-07"},
    "teleport": {"teleport-2026-12-08"},
}
# EQEmu's step kinds; the collector confirms 2 and 13 and names the rest the
# same way.
STEP_VERB = {
    "deliver": "Deliver", "kill": "Kill", "loot": "Loot", "speak with": "Speak with",
    "explore": "Explore", "tradeskill": "Make", "fish": "Fish", "forage": "Forage",
    "cast on": "Cast on", "use skill on": "Use a skill on", "touch": "Touch",
    "give coin": "Give coin to", "collect": "Collect",
}


def open_store(path):
    p = pathlib.Path(os.path.expanduser(path))
    if not p.is_file():
        return None
    # Read-only, so a collector writing at the same time is never disturbed
    # and this can never change what it has.
    return sqlite3.connect(f"file:{p}?mode=ro", uri=True)


# Every row read, as {(kind, game, key): hash}, for collected-taken.json: the
# list `norrlog-wire pushed` takes to mark them exported (norrlog-wire is
# built from the norrlog checkout: `cargo build --release -p norrlog-wire
# --bin norrlog-wire` in ~/Projects/eqlparser), so the collector's
# "only new" view clears. The hash is the one read, so a record the game
# changed since stays pending there and comes back next time.
TAKEN = {}


def records(conn, kind):
    rows = conn.execute(
        "SELECT key, name, data, layout, complete, last_seen, hash, seen, first_seen FROM records "
        "WHERE kind = ? AND game = 'eq' ORDER BY CAST(key AS INTEGER)", (kind,))
    out, odd = [], collections.Counter()
    for key, name, data, layout, complete, last_seen, hsh, seen, first_seen in rows:
        TAKEN[(kind, "eq", key)] = hsh
        if layout not in KNOWN_LAYOUTS[kind]:
            odd[layout] += 1
        try:
            d = json.loads(data)
        except ValueError:
            print(f"import-collected: {kind} {key}: data is not JSON; skipped", file=sys.stderr)
            continue
        out.append({"key": key, "name": name, "data": d, "complete": bool(complete),
                    "last_seen": last_seen, "seen": seen, "first_seen": first_seen})
    for layout, n in odd.items():
        print(f"import-collected: {n} {kind} record(s) in layout {layout!r}, which this "
              f"was not written against; read anyway, worth checking", file=sys.stderr)
    return out


def zone_names(game_dir):
    """{zone id: (name, expansion order)} from the client's ZoneNames.txt."""
    if not game_dir:
        return {}
    p = pathlib.Path(game_dir) / "Resources" / "ZoneNames.txt"
    if not p.is_file():
        return {}
    out = {}
    for line in p.read_text(errors="replace").splitlines():
        f = line.split("^")
        if len(f) >= 2 and f[0].strip().isdigit():
            exp = int(f[4]) if len(f) > 4 and f[4].strip().isdigit() else None
            out[int(f[0])] = (f[1].strip(), exp)
    return out


def add_instances(zones, rows):
    """Zones the client's list lacks -- a mission's instance (2271,
    polove_mission) -- from the collector's zone-in records. An instance is
    filed under the zone it copies, so a mission sits with its zone and its
    expansion; its own name ("Plane of Love: Queen of Thorns") is returned
    apart for the notes. {id: (instance name, base zone id)} for the ones
    added."""
    by_short = {r["data"].get("short"): r["data"] for r in rows}
    named = {}
    for r in rows:
        d = r["data"]
        zid = d.get("id")
        if zid is None or zid in zones:
            continue
        base = by_short.get(d.get("base"))
        if base and base.get("id") in zones:
            zones[zid] = zones[base["id"]]
        else:
            zones[zid] = (d.get("name") or d.get("short") or f"zone {zid}", None)
        if d.get("name") and d.get("short") != d.get("base"):
            named[zid] = (d["name"], base.get("id") if base else None)
    return named


def expansion_names(game_dir):
    """{expansion number as ZoneNames.txt counts it: name}. dbstr_us.txt type 20
    counts from 0 ("EverQuest"); ZoneNames.txt from 1, keeping 0 for none."""
    p = pathlib.Path(game_dir or "") / "dbstr_us.txt"
    if not game_dir or not p.is_file():
        return {}
    out = {}
    for line in p.read_text(errors="replace").splitlines():
        f = line.split("^")
        if len(f) >= 3 and f[1] == "20" and f[0].isdigit():
            out[int(f[0]) + 1] = f[2].strip()
    return out


def catalogue_names(db):
    if not db or not os.path.isfile(db):
        return set()
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        return {n.lower() for (n,) in c.execute("SELECT DISTINCT name FROM item_catalogue")}
    except sqlite3.Error:
        return set()
    finally:
        c.close()


# --- items ------------------------------------------------------------------

def items_file(rows, known):
    items, missing = [], []
    for r in rows:
        try:
            iid = int(r["key"])
        except ValueError:
            continue
        name = r["name"].strip()
        if not iid or not name:
            continue
        items.append({"item": name, "item_id": iid, "game": SITE_GAME})
        if known and name.lower() not in known:
            missing.append(name)
    return {
        "source": "norrlog collector",
        "note": ("Item ids the game itself sent, read off the wire by the norrlog "
                 "collector. Ids and names only: an item seen is an item eqdb has met."),
        "game": SITE_GAME,
        "items": items,
    }, missing


# --- recipes ----------------------------------------------------------------

TRAILING = re.compile(r"^(.*\S)\s+\(([^()]*)\)$")


def product_of(name, known):
    m = TRAILING.match(name)
    if m and known and name.lower() not in known and m.group(1).lower() in known:
        return m.group(1), m.group(2)
    return name, None


# Container types the collector names no skill for, read by EQEmu's numbering
# (14 mixing bowl, 15 oven, 19 brew barrel, ...) and only where what came out
# of them confirms it: 15 held 100 shark-fin stews, jerkies and kabobs, 19
# held 103 spirits, ales and teas, 16 (a loom, confirmed in game) one Gilded
# Prayer Cloth.
# The collector now names these itself; this covers records written by a
# build from before it did. Anything else stays unfiled.
# The game's container (combine) type, for recipes whose wire record carries no
# skill. 10, 14, 20, 21, 22 were matched 2026-12-02 against the recipe book: every
# product of theirs the book already had was filed under that one skill (the
# kiln's few Blacksmithing hits are cookie cutters, made in both). 54 (the
# Dihydrous Oxide Glaciator, ice) is a special container and stays unmapped.
CONTAINER_SKILL = {10: "Tinkering", 14: "Baking", 15: "Baking", 16: "Tailoring", 19: "Brewing",
                   20: "Jewelry Making", 21: "Pottery", 22: "Pottery"}


def recipes_file(rows, book_path, known):
    book = json.load(open(book_path, encoding="utf-8")) if book_path and os.path.isfile(book_path) \
        else {"note": "", "tools": [], "recipes": []}
    recipes = book.setdefault("recipes", [])
    have = {(r.get("product", "").lower(), r.get("skill", "").lower()) for r in recipes}
    have_named = {r.get("product", "").lower() for r in recipes}
    added, covered, no_skill = {}, 0, 0
    for r in rows:
        d = r["data"]
        skill = d.get("skill") or CONTAINER_SKILL.get(d.get("container_type"))
        if not skill:
            # A container type nobody has matched to a skill yet: nothing to
            # file the recipe under.
            no_skill += 1
            continue
        name = d.get("name") or r["name"]
        if name.lower() in have_named and (name.lower(), skill.lower()) in have:
            covered += 1
            continue
        product, variant = product_of(name, known)
        if (product.lower(), skill.lower()) in have:
            covered += 1
            continue
        parts = d.get("parts") or []
        k = (product.lower(), skill.lower(), d.get("trivial"),
             tuple(sorted((p["name"].lower(), p.get("count", 1)) for p in parts)))
        rec = added.get(k)
        if rec is None:
            rec = added[k] = {
                "product": product,
                "skill": skill,
                "game": SITE_GAME,
                "trivial": d.get("trivial"),
                "containers": [],
                # Absent, not empty, until the recipe is opened in the window.
                "components": ([{"item": p["name"], "qty": p.get("count", 1)} for p in parts]
                               if parts else None),
                "notes": [],
                "source": "norrlog collector",
            }
        rec["notes"].append(f"game recipe {d.get('id')}: {name}" if variant else
                            f"game recipe {d.get('id')}")
    recipes.extend(added.values())
    book["note"] = (book.get("note") or "") + (
        f" Plus {len(added)} recipe(s) the game's own tradeskill window sent, read by the "
        f"norrlog collector." if added else "")
    return book, len(added), covered, no_skill


# --- tasks ------------------------------------------------------------------

def coin(cp):
    if not cp:
        return ""
    pp, rest = divmod(int(cp), 1000)
    gp, rest = divmod(rest, 100)
    sp, cp = divmod(rest, 10)
    parts = [f"{v}{u}" for v, u in ((pp, "pp"), (gp, "gp"), (sp, "sp"), (cp, "cp")) if v]
    return " ".join(parts)


def currency(c):
    """An alternate-currency reward ("task-2026-12-01c"): reward_type is the
    currency's id, and the amount follows the reward text."""
    if not c or not c.get("amount"):
        return ""
    return f"{c['amount']} {c.get('name') or 'of currency #' + str(c.get('id'))}"


def duration(s):
    if not s:
        return ""
    h, m = divmod(int(s) // 60, 60)
    return " ".join(x for x in (f"{h}h" if h else "", f"{m}m" if m else "") if x) or f"{s}s"


def step_text(st):
    """The step as the page shows it: the journal's own words, plus the count
    and the thing when the words leave them out ("Kill Jellyfish" is five of
    them). With no words, what to do and how many."""
    text = " ".join(plain(st.get("text") or "").split())
    verb = STEP_VERB.get(st.get("type_name") or "", "")
    # A target can arrive as the spawn's own name ("a_tanglethorn_chest"),
    # which reads as the logs write it once the underscores and spawn digits
    # go.
    target = re.sub(r"\d+$", "", (st.get("target") or "").replace("_", " ")).strip()
    what = st.get("item") or target
    n = st.get("count")
    many = str(n) if n and n > 1 else ""
    if text:
        # The journal's own words, with the count and the name added only
        # when it does not already say them: "Seek a clue among the gnolls"
        # does not say the clue is an Abandoned Axe, nor that it is five.
        extra = ", ".join(x for x in (
            many if many and many not in text.split() else "",
            what if what and what.lower() not in text.lower() else "") if x)
        return f"{text} ({extra})" if extra else text
    if what:
        return " ".join(x for x in (verb, many, what) if x)
    return verb


def plain(text):
    return re.sub(r"\s*<br\s*/?>\s*", "\n", text or "", flags=re.I).strip()


def fold_zone(z):
    z = " ".join((z or "").lower().split())
    return z[4:] if z.startswith("the ") else z


def task_achievements(game_dir, titles):
    """What the client's achievement lists say about each task title:
    {title lower: [(kind or None, zone, giver)]}.

    The task wire does not say whether a task is a Mercenary (combat) or a
    Partisan (story) one; the achievements do. Resources/Achievements/
    AchievementsClient.txt (`id^name^description^...`) has one "Mercenary of
    <zone>" and one "Partisan of <zone>" per zone, and
    AchievementComponentsClient.txt (`achievement^index^type^component^text^`)
    lists each one's quests, one per row, as "<title> - from <giver> in
    <zone>" or, in older ones, "<giver> - <title>" / "<giver> in <zone> -
    <title>". Their component id is not the task id, so the match is on the
    title, and the zone where a title repeats.

    Other achievements name quests the same way; those give the giver only.
    An older-form row is read only when it ends in a title the store has, so
    a title with " - " in it is not split. Only these two static files are
    read: the per-character <name>-Achievements.txt exports beside the game
    are not.
    """
    d = pathlib.Path(game_dir or "") / "Resources" / "Achievements"
    head, comp = d / "AchievementsClient.txt", d / "AchievementComponentsClient.txt"
    if not game_dir or not head.is_file() or not comp.is_file():
        return {}
    kinds = {}  # achievement id -> (kind, zone)
    for line in open(head, encoding="latin-1"):
        f = line.rstrip("\r\n").split("^")
        if len(f) < 2:
            continue
        m = re.match(r"(Mercenary|Partisan|Artisan) of (.+)$", f[1].strip())
        if m:
            kinds[f[0]] = (m.group(1), m.group(2).strip())
    titles = {t.lower() for t in titles if t}
    found = collections.defaultdict(list)
    for line in open(comp, encoding="latin-1"):
        f = line.rstrip("\r\n").split("^")
        if len(f) < 5:
            continue
        text = " ".join(f[4].split())
        kind, kzone = kinds.get(f[0], (None, ""))
        m = re.match(r"(.+) - from (.+?) in (.+)$", text)
        if m and m.group(1).lower() in titles:
            # An Artisan achievement is named for its expansion, not the
            # giver's zone: "Artisan of Shattering of Ro".
            found[m.group(1).lower()].append(
                (kind, kzone if kind == "Artisan" else m.group(3), m.group(2)))
            continue
        for t in titles:
            if text.lower().endswith(" - " + t):
                who = text[:-len(t) - 3]
                zone = kzone
                if " in " in who:
                    who, zone = who.split(" in ", 1)
                found[t].append((kind, zone or kzone, who.strip()))
                break
    return found


def achievement_for(title, zone, achievements):
    """([(kind, zone)], giver) for a task, from task_achievements: the rows in
    the task's zone, else the rows of the one giver, else nothing rather than
    a guess. An Artisan achievement is the expansion's, not a zone's ("Artisan
    of Shattering of Ro"), so its rows count wherever the task is."""
    rows = list(dict.fromkeys((achievements or {}).get(title.strip().lower(), [])))
    here = [r for r in rows if r[0] == "Artisan" or (zone and fold_zone(r[1]) == fold_zone(zone))]
    if len({r[2] for r in here}) != 1:
        here = rows if len({r[2] for r in rows}) == 1 else []
    if not here:
        return [], ""
    return list(dict.fromkeys((r[0], r[1]) for r in here if r[0])), here[0][2]


def task_quest(t, zones, last_seen, instances=None, expansions=None, achievements=None):
    steps = sorted(t.get("steps") or [], key=lambda s: s.get("index", 0))
    counts = collections.Counter(z for s in steps for z in (s.get("zones") or []))
    main = counts.most_common(1)[0][0] if counts else None
    zname = lambda z: zones.get(z, (f"zone {z}", None))[0]
    lines = []
    for s in steps:
        text = " ".join(plain(step_text(s)).split())
        if not text:
            text = "(not yet revealed)"
        elsewhere = [zname(z) for z in (s.get("zones") or []) if z != main]
        if elsewhere:
            text += f" ({', '.join(elsewhere)})"
        # Text the journal shares between steps ("[n,m,text]") arrives once
        # per step and is kept once per step: each is a step of its own, and
        # dropping one would misnumber every step after it.
        lines.append(text)
    notes = [plain(t.get("description"))]
    if t.get("type") == 1:
        # Type 1 is a mission: a shared task run in its own instance.
        # Its steps name the zone the instance copies (888), not the
        # instance (2271), but the instance is named for the mission:
        # "Plane of Love: Queen of Thorns". Not always: Affirmation of Zek
        # runs in "Averness, Plane of Guile: Eriak Zek". So failing the
        # title, the one instance of the zone its steps name will do; two
        # or more and the note stays without one rather than guess.
        title = t.get("title", "").strip().lower()
        inst = next((n for n, _ in (instances or {}).values()
                     if title and n.lower().endswith(": " + title)), None)
        if not inst:
            of_main = [n for n, b in (instances or {}).values() if b is not None and b == main]
            inst = of_main[0] if len(of_main) == 1 else None
        notes.append(f"Mission (shared task): {inst}" if inst else "Mission (shared task)")
    kinds, giver = achievement_for(t.get("title", ""), zname(main) if main is not None else "",
                                   achievements)
    for kind, where in kinds:
        # "Mercenary of Amaranth, Plane of Love": which achievement counts it.
        notes.append(f"Achievement: {kind} of {where}")
    if any(k == "Artisan" for k, _ in kinds):
        # The Artisan quests are the tradeskill chase for the evolving
        # items (cloak, mask, ring, earring...).
        notes.append("Tags: Evolving")
    lo, hi = t.get("min_level"), t.get("max_level")
    if lo or hi:
        notes.append(f"Levels {lo}-{hi}" if lo and hi else f"Level {lo or hi}")
    if t.get("time_limit"):
        notes.append(f"Time limit {duration(t['time_limit'])}")
    return {
        "name": t.get("title", "").strip(),
        "game": SITE_GAME,
        "zone": zname(main) if main is not None else "",
        "giver": giver,
        "steps": lines,
        "items": sorted({s["item"] for s in steps if s.get("item")}),
        # Coin, then any items -- "task-2026-12-01b" reads the item links in
        # the task message; an older record simply has none.
        "reward": ", ".join(x for x in [coin(t.get("coin")), currency(t.get("currency"))] + [
            r.get("name", "").strip() for r in (t.get("reward_items") or [])] if x),
        "notes": "\n\n".join(n for n in notes if n),
        "source": "wire",
        "task": True,
        "updated": last_seen,
        # By the zone's id, which -- unlike its name -- tells the Great Divide
        # of Scars of Velious from the Torment of Velious one.
        "expansion": (expansions or {}).get(zones.get(main, (None, None))[1], ""),
    }, main


def quests_file(rows, quests_path, zones, instances=None, expansions=None,
                achievements=None):
    doc = json.load(open(quests_path, encoding="utf-8")) if quests_path and os.path.isfile(quests_path) \
        else {"note": "", "game": SITE_GAME, "quests": []}
    quests = doc["quests"] if isinstance(doc, dict) else doc
    by_name = {q.get("name", "").strip().lower(): q for q in quests}
    added = filled = 0
    unnamed = set()
    names = {}
    # The game reuses a title for different tasks ("A Simple Task - Level 70"
    # is drachnids in one zone and fallen spirits in another). eqdb keys a
    # quest by name, so those would merge and one would lose its steps; each
    # is named for its zone instead, or for what its first step asks for
    # ("brann krigers") when the zone is shared too, and only failing that
    # for its task id, which means nothing to a reader.
    titles = collections.Counter(r["data"].get("title", "").strip().lower() for r in rows)
    built = [(r, *task_quest(r["data"], zones, r["last_seen"], instances, expansions,
                                    achievements)) for r in rows]
    zoned = collections.Counter((q["name"].lower(), q["zone"]) for _, q, _ in built)

    def first_target(r):
        for st in r["data"].get("steps") or []:
            t = re.sub(r"\d+$", "", (st.get("target") or "").replace("_", " ")).strip()
            if t:
                return t
        return ""
    targeted = collections.Counter((q["name"].lower(), q["zone"], first_target(r).lower())
                                   for r, q, _ in built)
    for r, q, main in built:
        if not q["name"]:
            continue
        if titles[q["name"].lower()] > 1:
            if q["zone"] and zoned[(q["name"].lower(), q["zone"])] == 1:
                q["name"] = f"{q['name']} ({q['zone']})"
            elif first_target(r) and targeted[(q["name"].lower(), q["zone"],
                                              first_target(r).lower())] == 1:
                q["name"] = f"{q['name']} ({first_target(r)})"
            else:
                q["name"] = f"{q['name']} (task {r['data'].get('id', r['key'])})"
        if main is not None and main not in zones:
            unnamed.add(main)
        try:
            names[int(r["data"].get("id") or r["key"])] = q["name"]
        except (TypeError, ValueError):
            pass
        have = by_name.get(q["name"].lower())
        if have is None:
            quests.append(q)
            by_name[q["name"].lower()] = q
            added += 1
            continue
        # Somebody's write-up wins; the wire fills what it left empty.
        have["task"] = True
        for k in ("zone", "giver", "steps", "items", "reward", "notes", "expansion"):
            if not have.get(k):
                have[k] = q[k]
        filled += 1
    if isinstance(doc, dict):
        doc["game"] = doc.get("game") or SITE_GAME
    return doc, added, filled, unnamed, names


# --- Task step locations ------------------------------------------------------

def tasklocs_file(rows, quest_names, zones):
    """Where each task step was done, for the quest pages and the zone task
    maps. One point per record: an area step (an ambush, a named that moves
    while fought) keeps every place it was done rather than an average.

    The wire's x, y are /loc's order; stored as map coordinates (-y, -x, z),
    as markers are, so the map draws them as they come and a page turns them
    back into the /loc a player types. Nothing here says who did the step."""
    points, lost = [], collections.Counter()
    for r in rows:
        d = r["data"]
        try:
            task, step = int(d["task"]), int(d["step"])
            x, y, z = float(d["x"]), float(d["y"]), float(d.get("z") or 0)
            zid = int(d["zone_id"])
        except (KeyError, TypeError, ValueError):
            lost["unreadable"] += 1
            continue
        quest = quest_names.get(task)
        if not quest:
            lost[f"task {task} not among the tasks"] += 1
            continue
        zone = zones.get(zid, (None, None))[0]
        if not zone:
            lost[f"zone {zid} not in ZoneNames.txt"] += 1
            continue
        points.append({
            "quest": quest, "task": task, "step": step,
            "text": " ".join(plain(d.get("text")).split()),
            "zone": zone, "x": -y, "y": -x, "z": z,
            "from": d.get("from") or "", "seen": r.get("seen") or 1,
        })
    points.sort(key=lambda p: (p["quest"].lower(), p["step"], p["x"], p["y"]))
    return {
        "note": ("Where each task step was done, from the norrlog collector, in "
                 "EverQuest map coordinates (-y, -x, z of the wire; /loc is the wire's x, y, z)."),
        "game": SITE_GAME,
        "source": "norrlog collector",
        "points": points,
    }, lost



# --- Quest kill steps ----------------------------------------------------------

NPC_STEP_KINDS = {"deliver", "speak with", "give coin", "cast on", "use skill on", "touch"}


def step_npcs(tasks, quest_names):
    """The NPC each step names, for linking: a deliver or speak-with step's
    target, a step of no named kind whose target the text names, and a kill
    step's target when it is one creature ("Taurlton", "a gaudy chest") rather
    than a kind of thing ("deer")."""
    out = []
    for r in tasks:
        d = r["data"]
        try:
            quest = quest_names.get(int(d.get("id") or r["key"]))
        except (TypeError, ValueError):
            continue
        if not quest:
            continue
        for st in d.get("steps") or []:
            kind = st.get("type_name") or ""
            # "#Rokiln the Hunter": the leading # is the client's mark for a
            # named NPC, not part of the name.
            target = re.sub(r"\d+$", "", (st.get("target") or "").replace("_", " ")).strip().lstrip("#")
            text = st.get("text") or ""
            if not target:
                continue
            one = target[:1].isupper() or re.match(r"(a|an) ", target)
            if (kind in NPC_STEP_KINDS
                    or (not kind and target.lower() in text.lower() and target[:1].isupper())
                    or (kind == "kill" and one)):
                out.append({"quest": quest, "step": int(st.get("index", 0)) + 1, "npc": target})
    return out


def kill_levels(levels, kills, counted):
    """The levels each creature spawns at, per zone: the collector's
    `npclevel` records for every creature (the user's call, 2026-12-08, so
    creature pages say where a mob is found), and for creatures some kill
    step counted, a kill's own `level` where a (creature, zone) has no
    `npclevel`. Levels and zones only; positions stay out."""
    out = collections.Counter()
    names = {}
    short_of = {}
    for r in levels:
        d = r["data"]
        k = (d.get("npc_key") or d.get("npc") or "").lower()
        z = d.get("zone") or ""
        if d.get("zone_id") is not None and z:
            short_of[int(d["zone_id"])] = z
        try:
            lv = int(d["level"])
        except (KeyError, TypeError, ValueError):
            continue
        if k and z and lv > 0:
            out[(k, z, lv)] += r.get("seen") or 1
            names.setdefault(k, d.get("npc") or k)
    have = {(k, z) for k, z, _ in out}
    for r in kills:
        d = r["data"]
        k = (d.get("npc_key") or d.get("npc") or "").lower()
        try:
            lv, z = int(d["level"]), short_of.get(int(d["zone_id"]), "")
        except (KeyError, TypeError, ValueError):
            continue
        if k in counted and z and lv > 0 and (k, z) not in have:
            out[(k, z, lv)] += 1
            names.setdefault(k, d.get("npc") or k)
    return [{"npc": names[k], "zone_short": z, "level": lv, "seen": n}
            for (k, z, lv), n in sorted(out.items())]


def taskkills_file(kills, spots, quest_names, zones, targets=(), levels=()):
    """Which creatures count for each quest kill step, where they died, and
    where those creatures stand. Spots are only for creatures that count for
    some kill step (the user's call, 2026-12-07); other NPC records stay out.

    Coordinates as markers and task locations: map (-y, -x, z). A kill's
    weight is its record's `seen` (a repeat kill at the same spot bumps it)."""
    out_k, lost = [], collections.Counter()
    counted = set()
    for r in kills:
        d = r["data"]
        try:
            task, step = int(d["task"]), int(d["step"])
            x, y, z = float(d["x"]), float(d["y"]), float(d.get("z") or 0)
            zid = int(d["zone_id"])
        except (KeyError, TypeError, ValueError):
            lost["unreadable kill"] += 1
            continue
        quest = quest_names.get(task)
        npc = (d.get("npc") or "").strip()
        zone = zones.get(zid, (None, None))[0]
        if not quest or not npc or not zone:
            lost["kill with no quest, creature or zone"] += 1
            continue
        target = re.sub(r"\d+$", "", (d.get("target") or "").replace("_", " ")).strip()
        out_k.append({"quest": quest, "step": step, "target": target, "npc": npc,
                      "zone": zone, "x": -y, "y": -x, "z": z, "seen": r.get("seen") or 1})
        counted.add((d.get("npc_key") or npc).lower())
    out_s = []
    for r in spots:
        d = r["data"]
        key = (d.get("npc_key") or d.get("npc") or "").lower()
        if key not in counted or not d.get("zone"):
            continue
        try:
            x, y, z = float(d["x"]), float(d["y"]), float(d.get("z") or 0)
        except (KeyError, TypeError, ValueError):
            continue
        out_s.append({"npc": d.get("npc") or key, "zone_short": d["zone"], "x": -y, "y": -x,
                      "z": z, "how": d.get("how") or "seen", "seen": r.get("seen") or 1})
    return {
        "note": ("Quest kill steps from the norrlog collector: the creatures each kill "
                 "counted, where they died, and where those creatures were seen standing "
                 "or seen to spawn. EverQuest map coordinates (-y, -x, z of the wire)."),
        "game": SITE_GAME,
        "source": "norrlog collector",
        "kills": out_k,
        "spots": out_s,
        "targets": list(targets),
        "levels": kill_levels(levels, kills, counted),
    }, lost


# --- How zones connect --------------------------------------------------------

def zonelinks_file(points, doors, zones, zone_rows, teleports=()):
    """Where each zone point leads (`zonepoint`) and the doors, stones and
    switches that send you through one (`door` with a `to_zone_id`). Doors
    that lead nowhere fixed -- an ordinary door, a portal the server picks
    for on the click -- stay out. Guild halls and houses the collector
    already leaves out.

    A door is a map marker, so (-y, -x, z) as the others; a point's arrival
    stays in /loc order, as a player would type it.

    Teleports are NPCs that send you on when asked (the Guild Lobby's magi):
    who, where to, and the phrase they offer. Not where the NPC stands --
    NPC positions stay out of eqdb."""
    short_of = {}
    for r in zone_rows:
        d = r["data"]
        if d.get("id") is not None and d.get("short"):
            short_of.setdefault(int(d["id"]), d["short"])
    for r in list(points) + list(doors) + list(teleports):
        d = r["data"]
        if d.get("zone_id") is not None and d.get("zone"):
            short_of.setdefault(int(d["zone_id"]), d["zone"])
    lost = collections.Counter()

    def dest(d):
        try:
            zid = int(d["to_zone_id"])
        except (KeyError, TypeError, ValueError):
            return None, None
        name = zones.get(zid, (None, None))[0]
        if not name:
            lost[f"zone {zid} not in ZoneNames.txt"] += 1
            return None, None
        return name, short_of.get(zid, "")

    out_p = []
    for r in points:
        d = r["data"]
        name, short = dest(d)
        if not name or not d.get("zone"):
            continue
        try:
            out_p.append({"zone_short": d["zone"], "index": int(d["index"]), "to_zone": name,
                          "to_zone_short": short, "x": float(d["x"]), "y": float(d["y"]),
                          "z": float(d.get("z") or 0)})
        except (KeyError, TypeError, ValueError):
            lost["unreadable point"] += 1
    out_d = []
    for r in doors:
        d = r["data"]
        if d.get("to_zone_id") is None:
            continue
        name, short = dest(d)
        if not name or not d.get("zone"):
            continue
        try:
            x, y, z = float(d["x"]), float(d["y"]), float(d.get("z") or 0)
            out_d.append({"zone_short": d["zone"], "model": d.get("name") or "",
                          "point": int(d.get("point") or 0), "to_zone": name,
                          "to_zone_short": short, "x": -y, "y": -x, "z": z})
        except (KeyError, TypeError, ValueError):
            lost["unreadable door"] += 1
    out_t = []
    for r in teleports:
        d = r["data"]
        name, short = dest(d)
        npc = (d.get("npc") or "").strip()
        if not name or not d.get("zone") or not npc:
            continue
        out_t.append({"zone_short": d["zone"], "npc": npc, "to_zone": name,
                      "to_zone_short": short, "phrase": (d.get("phrase") or "").strip()})
    return {
        "note": ("How zones connect, from the norrlog collector: where each zone point "
                 "leads (arrival in /loc order) and the doors that send you through one "
                 "(EverQuest map coordinates, -y, -x, z of the wire)."),
        "game": SITE_GAME,
        "source": "norrlog collector",
        "points": out_p,
        "doors": out_d,
        "teleports": out_t,
    }, lost


# --- NPCs ---------------------------------------------------------------------

# Held until the collector's fixed spawn reader says which records were
# players' pets (2026-12-02): it kept spawns with an owner set, so the Guild
# Lobby's NPCs are mostly players' named pets, and a ward is named after the
# player who cast it. Neither may reach the site.
HELD_NPC_ZONES = {"guildlobby"}
WARD = re.compile(r"[`'’]s ward$", re.I)


def calendar_file(events, entries):
    """The game's event calendar: every schedule entry with its event's
    category, as the collector read them. Dates stay as the game gives them
    (month, day, hour in `tz`, a year only for one-off entries, a weekday
    window for floating ones); the site resolves them against today."""
    by_id = {}
    for r in events:
        d = r["data"]
        if d.get("id") is not None:
            by_id[int(d["id"])] = d
    out, lost = [], collections.Counter()
    for r in entries:
        d = r["data"]
        s, e = d.get("start") or {}, d.get("end") or {}
        if not all(isinstance(w.get(k), int) for w in (s, e) for k in ("month", "day", "hour")):
            lost["no start or end"] += 1
            continue
        ev = by_id.get(int(d.get("event") or 0), {})
        name = (d.get("name") or ev.get("name") or "").strip()
        if not name:
            lost["no name"] += 1
            continue

        def when(w):
            return {k: int(w[k]) for k in ("year", "month", "day", "hour", "weekday", "day_to")
                    if isinstance(w.get(k), int)}
        out.append({
            "id": int(d["id"]),
            "event": int(d.get("event") or 0),
            "name": name,
            "category": int(ev.get("category") or 0),
            "kind": int(d.get("kind") or 0),
            "tz": d.get("tz") or "PST8PDT",
            "start": when(s),
            "end": when(e),
        })
    return {"entries": out}, lost


def firstseen_file(items, recipes, tasks, quest_names):
    """When the collector first met each item, recipe and task, so the site's
    front page can say what was added lately rather than what has the highest
    id. Names, as the site keys them; the earliest time wins."""
    out = {"items": {}, "recipes": {}, "quests": {}}

    def keep(bucket, k, rec, extra=None):
        t = int(rec.get("first_seen") or 0)
        if not k or not t:
            return
        cur = bucket.get(k)
        if cur is None or t < cur["first_seen"]:
            bucket[k] = dict(extra or {}, first_seen=t)

    for r in items:
        name = (r["data"].get("name") or r["name"] or "").strip()
        keep(out["items"], name, r, {"name": name})
    for r in recipes:
        d = r["data"]
        name = (d.get("name") or r["name"] or "").strip()
        skill = (d.get("skill") or "").strip()
        keep(out["recipes"], (name, skill), r, {"name": name, "skill": skill})
    for r in tasks:
        try:
            quest = quest_names.get(int(r["data"].get("id") or r["key"]))
        except (TypeError, ValueError):
            continue
        keep(out["quests"], quest, r, {"name": quest})
    return {k: sorted(v.values(), key=lambda x: -x["first_seen"]) for k, v in out.items()}


def held_npc(short, name):
    return short in HELD_NPC_ZONES or bool(WARD.search(name))


def labels_file(npcs, zone_rows):
    """Where each NPC stands, as the map-marker file the exporter reads with
    --labels, and every zone's short name beside its display name.

    The wire's x and y are in the order /loc prints them. EverQuest's map
    files -- which markers are in -- swap and negate both, so a marker is
    (-y, -x, z), and a page turns it back into the /loc a player would type.
    Checked against the client's own maps: that transform puts every NPC in
    the Guild Lobby, Plane of Knowledge and Tranquility on a drawn line, and
    no other sign or order comes close. A walking NPC is recorded wherever it was seen
    spawning, one marker each, which the marker table's key allows.
    Guild halls are left out: their NPCs are placed by a guild, not the game."""
    zones = {}
    for r in zone_rows:
        d = r["data"]
        if d.get("short") and d.get("name"):
            zones[d["short"]] = d["name"]
    markers, seen = [], set()
    for r in npcs:
        d = r["data"]
        short, name = d.get("zone") or "", (d.get("name") or "").strip()
        if not short or not name or short.startswith("guildhall") or held_npc(short, name):
            continue
        try:
            x, y, z = float(d["x"]), float(d["y"]), float(d.get("z") or 0)
        except (KeyError, TypeError, ValueError):
            continue
        k = (short, name.lower(), round(-y), round(-x))
        if k in seen:
            continue
        seen.add(k)
        markers.append({"name": name, "zone_short": short, "x": -y, "y": -x, "z": z,
                        "kind": "npc", "game": SITE_GAME})
    return {
        "note": ("NPC positions from the norrlog collector's zone-in spawn lists, in "
                 "EverQuest map coordinates (-y, -x, z of the wire; /loc is the wire's x, y, z)."),
        "game": SITE_GAME,
        "zones": [{"zone": n, "zone_short": s, "game": SITE_GAME}
                  for s, n in sorted(zones.items()) if not s.startswith("guildhall")],
        "markers": markers,
    }


def write(path, doc):
    tmp = f"{path}.tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, ensure_ascii=False, indent=1)
    os.replace(tmp, path)


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--store", default=DEFAULT_STORE, help=f"the collector's store [{DEFAULT_STORE}]")
    ap.add_argument("--game", default=SITE_GAME,
                    help="the site's game; only EverQuest's records are read")
    ap.add_argument("--game-dir", default="", help="the client, for Resources/ZoneNames.txt")
    ap.add_argument("--book", default="", help="the recipe book to add the game's recipes to")
    ap.add_argument("--quests", default="", help="the hand-written quests to add tasks to")
    ap.add_argument("--db", default="", help="the site database, for item names")
    ap.add_argument("--out-dir", default="build")
    args = ap.parse_args()

    if args.game not in ("everquest", "eq"):
        # The collector reads Legends too, and eqldb is where that goes.
        print(f"import-collected: this site's game is {args.game!r}; the collector's "
              f"EverQuest records are not for it. Nothing written.", file=sys.stderr)
        return 0
    conn = open_store(args.store)
    if conn is None:
        print(f"import-collected: no collector store at {args.store}; nothing to fold in",
              file=sys.stderr)
        return 0
    os.makedirs(args.out_dir, exist_ok=True)
    for src, name in ((args.book, "recipes.json"), (args.quests, "quests.json")):
        # Writing over its own input would add the wire's records to a file
        # that already holds them, every run.
        if src and os.path.abspath(src) == os.path.abspath(os.path.join(args.out_dir, name)):
            sys.exit(f"import-collected: {src} is both the input and the output; "
                     f"point the config at a different file")
    known = catalogue_names(args.db)
    zones = zone_names(args.game_dir)
    if not zones:
        print("import-collected: no Resources/ZoneNames.txt (--game-dir); task zones "
              "will read 'zone N'", file=sys.stderr)

    items = records(conn, "item")
    doc, missing = items_file(items, known)
    write(os.path.join(args.out_dir, "collected-inventory.json"), doc)
    print(f"  items: {len(doc['items'])} met"
          + (f", {len(missing)} not in the catalogue ({', '.join(missing[:5])})" if missing else ""))

    book, added, covered, no_skill = recipes_file(records(conn, "recipe"), args.book, known)
    write(os.path.join(args.out_dir, "recipes.json"), book)
    print(f"  recipes: {covered} already in the book, {added} added"
          + (f", {no_skill} under a container with no known skill" if no_skill else ""))

    instances = add_instances(zones, records(conn, "zone"))
    tasks = records(conn, "task")
    ach = task_achievements(args.game_dir, [r["data"].get("title", "").strip() for r in tasks])
    qdoc, qadded, qfilled, unnamed, qnames = quests_file(tasks, args.quests, zones,
                                                 instances, expansion_names(args.game_dir), ach)
    write(os.path.join(args.out_dir, "quests.json"), qdoc)
    print(f"  tasks: {qadded} added as quests, {qfilled} filled into a written-up one"
          + (f"; zone id(s) {sorted(unnamed)} not in ZoneNames.txt" if unnamed else ""))
    tdoc, lost = tasklocs_file(records(conn, "taskloc"), qnames, zones)
    write(os.path.join(args.out_dir, "collected-tasklocs.json"), tdoc)
    print(f"  task steps: {len(tdoc['points'])} place(s) over "
          f"{len({p['quest'] for p in tdoc['points']})} quest(s)"
          + "".join(f"; {n} dropped: {why}" for why, n in lost.items()))
    kdoc, klost = taskkills_file(records(conn, "taskkill"), records(conn, "npcspot"),
                                 qnames, zones, step_npcs(tasks, qnames),
                                 records(conn, "npclevel"))
    write(os.path.join(args.out_dir, "collected-taskkills.json"), kdoc)
    print(f"  kill steps: {len(kdoc['kills'])} kill(s) of "
          f"{len({k['npc'] for k in kdoc['kills']})} creature(s), "
          f"{len(kdoc['spots'])} spot(s) of those creatures, "
          f"{len(kdoc['targets'])} step NPC(s), "
          f"{len({(l['npc'], l['zone_short']) for l in kdoc['levels']})} creature level range(s)"
          + "".join(f"; {n} dropped: {why}" for why, n in klost.items()))
    zdoc, zlost = zonelinks_file(records(conn, "zonepoint"), records(conn, "door"), zones,
                                 records(conn, "zone"), records(conn, "teleport"))
    write(os.path.join(args.out_dir, "collected-zonelinks.json"), zdoc)
    print(f"  zone links: {len(zdoc['points'])} zone point(s), {len(zdoc['doors'])} door(s) "
          f"that lead through one, {len(zdoc['teleports'])} NPC teleport(s)"
          + "".join(f"; {n} dropped: {why}" for why, n in zlost.items()))
    fdoc = firstseen_file(items, records(conn, "recipe"), tasks, qnames)
    write(os.path.join(args.out_dir, "collected-firstseen.json"), fdoc)
    print(f"  first seen: {len(fdoc['items'])} item(s), {len(fdoc['recipes'])} recipe(s), "
          f"{len(fdoc['quests'])} quest(s)")
    cdoc, clost = calendar_file(records(conn, "event"), records(conn, "calendar"))
    write(os.path.join(args.out_dir, "collected-calendar.json"), cdoc)
    print(f"  calendar: {len(cdoc['entries'])} schedule entr(ies)"
          + "".join(f"; {n} dropped: {why}" for why, n in clost.items()))
    # NPC positions are not stored in eqdb for now (the user's call,
    # 2026-12-02): named NPCs go to eqmaps' labels instead. The npc records
    # are not read, so they stay pending in the collector. Zones still come
    # in, for their short names.
    labels = labels_file([], records(conn, "zone"))
    write(os.path.join(args.out_dir, "collected-labels.json"), labels)
    print(f"  npcs: not imported; {len(labels['zones'])} zone short name(s)")
    conn.close()
    taken = [{"kind": k, "game": g, "key": key, "hash": h} for (k, g, key), h in sorted(TAKEN.items())]
    write(os.path.join(args.out_dir, "collected-taken.json"), taken)
    print(f"  taken: {len(taken)} record(s) listed in collected-taken.json; once they are "
          f"ingested, `norrlog-wire pushed` on it marks them exported in the collector")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
