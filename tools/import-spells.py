#!/usr/bin/env python3
"""Read the client's own spell database.

Unlike everything else here, this is not parsed from a log. `spells_us.txt`
is a file the game ships: 70,963 rows of 166 caret-separated fields, no
header, no documentation. (Legends ships 173 columns; both layouts are read,
see LINE_BY_FIELDS below.) Three files together make a spell:

    spells_us.txt       the numbers — mana, levels, effects, icons
    spells_us_str.txt   the messages — what you see when it lands and fades
    dbstr_us.txt        the description, keyed on the spell id, type 6

# How the fields were identified

There is no header row, so every field below was worked out by testing a
guess against spells whose behaviour is already known, and only the ones that
survived are read. The evidence is recorded here because a field map derived
by guesswork is exactly the kind of thing that rots silently:

  * **classes (36-51)** — sixteen levels in the canonical class order, 255
    for a class that cannot cast it. Spirit of Wolf reads Ranger, Druid,
    Shaman and Beastlord; Burst of Flame reads Druid, Shaman and Magician at
    level 1; Gate reads every caster at 4 or 5. Four independent spells, the
    right classes in each.
  * **resist (29)** — Burst of Flame 2, Frost Bolt 3, Envenomed Bolt 4,
    Disease Cloud 5, Shock of Lightning 1. Seven elements checked, seven
    agreed.
  * **skill (32)** — 5 on Spirit of Wolf and Gate (Alteration), 14 on Summon
    Corpse (Conjuration), 18 on Invisibility (Divination), 24 on Burst of
    Flame (Evocation).
  * **icon (75)** — 0..2241 against 63 sheets of 36, and the pictures match:
    icon 4 is a boot and belongs to Spirit of Wolf, Journeyman Boots and
    Selo's Accelerando; icon 18 is an eye and belongs to Invisibility and
    Camouflage; icon 28 is a skull and belongs to the fear line.
  * **effects (172)** — `slot|spa|base|base2|calc|max`, `$` between slots.
    Spirit of Wolf is SPA 3 (movement) base 30 max 55; Invisibility is SPA 12.
  * **reagents (15-18, counts 19-22, focus 23-26)** — item ids, -1 for none.
    Almost every spell is -1 across all four, which is what a reagent field
    should look like.

Fields nobody could pin down are not exported. There are a hundred of them
and some are certainly interesting, but a column labelled with a guess is
worse than a column that is absent.

# What is not taken

Nothing about a character. The file is the same on every installation, which
is also why spells are **not** part of a contribution bundle: a bundle states
what somebody's parses observed, and this observes nothing. It is the game's
own data, read locally and ingested locally.

Usage:
    tools/import-spells.py "/path/to/EverQuest Legends" -o spells.json
"""

import argparse
import json
import os
import pathlib
import sys

# ------------------------------------------------------------------ the map

ID, NAME = 0, 1
RANGE, AOE_RANGE = 4, 5
CAST_MS, RECOVERY_MS, RECAST_MS = 8, 9, 10
DURATION_FORMULA, DURATION_TICKS = 11, 12
MANA = 14
REAGENT, REAGENT_COUNT, FOCUS = (15, 19), (19, 23), (23, 27)
RESIST, TARGET, SKILL = 29, 30, 32
CLASSES = (36, 52)
ICON, GEM_ICON = 75, 76
# The effects list is the LAST field, wherever that falls. EverQuest writes
# 166 fields per row and Legends 173, and the seven Legends added sit in
# front of the effects rather than after it — so a fixed index reads the
# wrong column on one of the two games. Taking the last field is true of both
# and stays true if either client grows another.
#
# The shared prefix was checked, not assumed: every field this reads was
# re-validated against the EverQuest file using the same spells the Legends
# map was proved on. Spirit of Wolf reads Ranger, Druid, Shaman and Beastlord;
# Burst of Flame reads Druid, Shaman and Magician at 1; Gate reads every
# caster at 4 or 5; the five resist spells all land on the right element; and
# mana reads 70 for Gate and 400 for Complete Heal. `--check` re-runs those.
MIN_FIELDS = 160

# The spell line: which progression a spell belongs to. Quickness, Alacrity,
# Celerity, Swift Like the Wind, Aanya's Quickening and Wondrous Rapidity are
# one line, and so are the fifteen ways a necromancer summons a corpse.
#
# The column is in a different place in each client and cannot be found from
# the end either — EverQuest keeps it two from the end and Legends eight —
# so it is keyed on the field count, which is the only thing that reliably
# tells the two files apart. A count neither map knows leaves the line empty
# rather than reading whichever column happens to sit there.
#
# The ids are shared: 100140730 is the haste line in both games. That is not
# assumed, it is what LINE_PROOF checks.
LINE_BY_FIELDS = {166: 164, 173: 165}

# Which expansion owns a spell, one-based into the client's own expansion
# list — dbstr_us.txt type 20. Zero means none was set, which is most of the
# file: 55,698 of EverQuest's spells are creature and event spells nobody
# assigned to a release.
#
# Keyed on the field count for the same reason the line is, and it moves by
# the same one field between the two clients.
#
# It is the expansion that *owns* the spell rather than the one it first
# appeared in: a classic spell revised later keeps its original tag, which is
# why EverQuest's own bucket reaches level 75 rather than stopping at 50.
EXPANSION_BY_FIELDS = {166: 135, 173: 136}

# Values that mean "no line" rather than naming one.
NO_LINE = {"", "0", "-99", "-1"}

# The spell this one is an upgrade of — the first rank of its group, by id.
# Zero-based, like the other field indices here.
# Legends inserts a column before it, as it does for the line and expansion
# fields, so this is keyed on the field count like they are.
BASE_BY_FIELDS = {166: 132, 173: 133}

# Which dbstr row holds this spell's description. Zero-based.
#
# The same index in both clients, which is worth saying because every other
# field here is not: the line, expansion and group columns all sit one place
# later in Legends, so Legends inserts its extra column somewhere after 85 and
# before 132. Checked rather than assumed — see DESCRIPTION_PROOF.
DESCRIPTION_BY_FIELDS = {166: 85, 173: 85}

# Legends inserts exactly one column, at index 132.
#
# Every field map in this file fits that one rule: description_id is 85 in
# both, the spell group is 132 and 133, the expansion 135 and 136, the line
# 164 and 165. Rather than keep adding pairs by hand, a field at or past 132
# shifts by one in the 173-column layout and a field before it does not.
#
# Kept as a function beside the maps above rather than folded into them,
# because the maps were each proved separately and are the evidence this rule
# was inferred from. Anything new goes through here and is proved anyway.
def legends_shift(idx, width):
    """Where a documented 166-column index sits in this client's row."""
    if width == 166:
        return idx
    return idx + 1 if idx >= 132 else idx


# Fields the description sentences read, from Amerzel's eql-info
# SPELL_FORMAT.md and each checked against spells that use the token.
#
#   81  recourse_link     *%R — "Triggers *%R%N"
#   99  hate_added        %H  — "reduces the target's hatred by %H points"
#  102  hit_number        %L  — "a damage shield for up to %L hits"
#  142  aoe_max_targets   %T  — "dissipate after damaging %T creatures"
# How the client groups a spell for its own browser, and the two fields that
# say so. 86 is the category and 87 the subcategory, both indexing
# dbstr_us.txt type 5:
#
#   Lightning Bolt   Direct Damage / Magic
#   Ignite Blood     Damage Over Time / Fire
#   Holy Armor       Statistic Buffs / Armor Class
#   Gate             Transport / Misc
#
# Found by looking for the column whose value names the category a spell is
# known to be in, rather than by trusting a documented index: the index this
# was said to be at (164) is the spell line, which is already read.
CATEGORY_BY_FIELDS = {166: 86, 173: 87}
SUBCATEGORY_BY_FIELDS = {166: 87, 173: 88}

# Which spells share a reuse timer. 8,393 spells carry one and there are 24,
# so it groups rather than identifies: timer 7 is the rains -- Pogonip,
# Avalanche, Cascade of Hail, Rain of Blades -- which do share a cooldown in
# the game.
TIMER_BY_FIELDS = {166: 97, 173: 98}

# Where a port goes, as the client's own shortname for the zone.
#
# The column is not only a zone. It is a string parameter to whatever the
# spell does, so a pet spell keeps its pet's name here -- Elementalkin: Earth
# holds `PCPetMagS01L005ElemErf`. 3,991 spells set it and only 494 are ports.
#
# What tells them apart is the category above, not the shape of the string
# and not the effect ids: a spell in Transport that sets this is going
# somewhere, and one in Pet is naming something. Read only for the former, so
# a page never offers to send a reader to `PCPetShmS07L032WolfGho`.
TELEPORT_BY_FIELDS = {166: 3, 173: 3}

SENTENCE_FIELDS = {
    "recourse": 81,
    "hate": 99,
    "hit_number": 102,
    "max_targets": 142,
    # Not quoted by a token, but the page is wrong without them: all 3,475 of
    # these read mana zero, so the page said "no mana" and never mentioned the
    # endurance they actually cost.
    #
    # `discipline` is a kind and not a flag, which the proof caught: 1 is the
    # 3,158 named "X Discipline", and 2 is 317 others — Second Wind, Empathic
    # Fury, Third Wind. Both cost endurance. What separates them has not been
    # established, so the number is carried rather than turned into a word.
    "endurance": 96,
    "discipline": 98,
    # %M is a second hate number, separate from %H at 99: Kluzen's Roar reads
    # 0 there and 9,928 here, and its sentence is "Incites %M hatred".
    "bonus_hate": 92,
    # %i, the window a rain has to find its targets in. Milliseconds, though
    # the sentence says seconds.
    "aoe_duration": 13,
}

# What each should read on a spell that uses its token. The columns sit among
# a dozen others holding small integers, so "it parsed" proves nothing:
# aoe_max_targets read -1 at the documented index in the Legends layout and
# looked plausible until it was checked against a spell.
# What the client's own browser puts a known spell under. Names, not numbers:
# the columns here all hold small integers and any of them "parses".
CATEGORY_PROOF = [
    # (spell, category, subcategory)
    ("Lightning Bolt", "Direct Damage", "Magic"),
    ("Ignite Blood", "Damage Over Time", "Fire"),
    ("Holy Armor", "Statistic Buffs", "Armor Class"),
    ("Resist Fire", "Statistic Buffs", "Resist Buff"),
    ("Complete Heal", "Heals", "Heals"),
    # The two the other fields depend on: Transport is what says a zone is a
    # zone, and Disciplines is what a discipline is filed under.
    ("Gate", "Transport", "Misc"),
    ("Aggressive Discipline", "Disciplines", "Timer 4"),
]

# Spells that share a reuse timer in the game, which must share one here.
TIMER_PROOF = [
    (["Pogonip", "Avalanche", "Cascade of Hail", "Rain of Blades"], 7),
]

# Where a port goes -- and that a pet spell, which sets the same column, is
# not offering to send anybody anywhere.
TELEPORT_PROOF = [
    ("Circle of Toxxulia", "toxxulia"),
    ("Translocate: Nexus", "nexus"),
    ("Succor", "same"),
    ("Elementalkin: Earth", ""),
    ("Companion Spirit", ""),
]

SENTENCE_PROOF = [
    # (spell, field, expected)
    ("Zevfeer's Theft of Vitae", "recourse", 2481),
    ("Roar of Thunder I", "hate", -2500),
    ("Wrath of the Wild I", "hit_number", 5),
    ("Pogonip", "max_targets", 4),
    # A discipline that predates the endurance system still costs nothing, so
    # the proof uses one that does not.
    ("Aggressive Discipline", "discipline", 1),
    ("Righteous Indignation VIII", "discipline", 2),
    # 2,465 disciplines cost the same in both clients; most do not, so the
    # proof uses one that does. Mantle of Eminence reads 32220 in Legends and
    # 28998 in EverQuest, which is a real difference between the games rather
    # than a misread column.
    ("Holy Guardian Discipline IV", "endurance", 17205),
    ("Kluzen's Roar", "bonus_hate", 9928),
    ("Pogonip", "aoe_duration", 7500),
]

# A rank that shares its description with an earlier one, and a spell that is
# its own. The column sits beside three other id-shaped fields — 86, 87 and 88
# are category indices — and every one of them parses, so "it read a number"
# proves nothing.
DESCRIPTION_PROOF = [
    ("Knee Strike II", "Knee Strike I"),
    ("Knee Strike X", "Knee Strike IX"),
]

# Values that are not a group. 11111111 is a placeholder rather than an id:
# it collects 527 spells in each client — Freezing Strike, Fiery Strike and
# other unrelated families — where a real group is one family's ranks. Both
# clients use the same number, which is what a shared placeholder looks like
# and not what two independently assigned ids look like.
NO_GROUP = NO_LINE | {"11111111"}

# Three groups both clients number the same. This field sits one place from
# the rank number and two from a coordinate, and any of them would produce
# plausible-looking integers, so it is checked against groups whose shape is
# known rather than trusted.
BASE_PROOF = [
    ("Knee Strike II", "Knee Strike I"),
    ("Shrink II", "Shrink"),
    ("Purify Soul II", "Purify Soul I"),
]

# The order the sixteen class levels appear in. Fixed by the game, and the
# reason a spell can say "Druid 10" rather than "class 6, level 10".
CLASS_NAMES = [
    "Warrior", "Cleric", "Paladin", "Ranger", "Shadowknight", "Druid",
    "Monk", "Bard", "Rogue", "Shaman", "Necromancer", "Wizard",
    "Magician", "Enchanter", "Beastlord", "Berserker",
]
# What the file writes for "this class cannot cast it".
CANNOT_CAST = 255

# dbstr_us.txt row type holding spell descriptions, keyed on the spell id.
DBSTR_SPELL_DESCRIPTION = "6"


def resolve_descriptions(spells, descriptions):
    """Give each spell the description the client points it at.

    dbstr_us.txt holds 35,268 descriptions for 70,963 spells, and the missing
    half is not missing: the client does not key a description on the spell id
    at all. Field 85 is a description index, and a whole run of ranks shares
    one. Knee Strike I through VIII point at 16096; IX onward point at 41222,
    because the spell gained an effect and the wording changed.

    Reading it directly replaces a reconstruction. This importer used to infer
    the same thing by carrying a description down the ranks of a spell group,
    which was right about Knee Strike and covered 44,199 spells. The field
    covers 62,333, needs no group — a spell in no group still has one — and is
    the client stating it rather than this guessing.

    Sharing the text is safe because a description is a template, not a
    sentence. "base damage of #4" reads #4 off the spell it is rendered for,
    so one template gives 75 for Knee Strike I and 400 for XII.

    Spells whose index resolves to nothing are left empty. That is the honest
    answer: the client has no wording for them either.

    Credit where due — the field is documented in Amerzel's eql-info
    SPELL_FORMAT.md, which names column 85 description_id.
    """
    filled = shared = 0
    for sp in spells:
        if sp["description"]:
            continue
        text = descriptions.get(str(sp["description_id"]))
        if not text:
            continue
        sp["description"] = text
        filled += 1
        if sp["description_id"] != sp["id"]:
            shared += 1
    return filled, shared


def load_descriptions(path):
    out = {}
    with open(path, errors="replace") as f:
        for line in f:
            p = line.rstrip("\n").split("^")
            if len(p) > 2 and p[1] == DBSTR_SPELL_DESCRIPTION:
                text = p[2].strip()
                if text:
                    out[p[0]] = text
    return out


def load_messages(path):
    """The five lines the client prints around a spell.

    Kept because they are how a spell is recognised in a log — "You feel the
    spirit of wolf enter you." is the only thing a parser ever sees of Spirit
    of Wolf — and tying that sentence to a spell id is the bridge between
    this file and everything else here.
    """
    out = {}
    keys = ("cast_self", "cast_other", "landed_self", "landed_other", "gone")
    with open(path, errors="replace") as f:
        for line in f:
            p = line.rstrip("\n").split("^")
            if len(p) < 6 or not p[0].isdigit():
                continue
            msgs = {k: p[i + 1].strip() for i, k in enumerate(keys)}
            msgs = {k: v for k, v in msgs.items() if v}
            if msgs:
                out[p[0]] = msgs
    return out


def ints(row, span):
    lo, hi = span
    out = []
    for i in range(lo, hi):
        try:
            out.append(int(row[i]))
        except (ValueError, IndexError):
            out.append(0)
    return out


def num(row, i, default=0):
    try:
        return int(row[i])
    except (ValueError, IndexError):
        return default


# What the database column holds. A value past this is not a number anybody
# can store, and pretending otherwise means either an overflow at ingest or a
# clamped figure that reads as real.
I64_MAX = 2 ** 63 - 1
I64_MIN = -(2 ** 63)


def no_icon(value, seen):
    """Fold a negative icon id onto 0, the file's own way of saying none."""
    if value < 0:
        seen.append(value)
        return 0
    return value


def parse_effects(raw, oversize=None):
    """`slot|spa|base|base2|calc|max`, one per slot, `$` between them.

    A malformed slot is skipped rather than zero-filled: a zero SPA is
    "hitpoints", so filling a gap with zeros would invent a damage effect.

    A slot carrying a number too large to store is malformed in the same
    sense and goes the same way. EverQuest has exactly one — Stone Armor's
    slot 22 has calc 9999999990000000000, which is past i64 and is not a
    formula id by any reading. Skipping loses one slot of one spell and says
    so; clamping it to i64::MAX would put a plausible-looking number on the
    page that the client never said.
    """
    out = []
    for chunk in raw.split("$"):
        chunk = chunk.strip()
        if not chunk:
            continue
        parts = chunk.split("|")
        if len(parts) < 6:
            continue
        try:
            slot, spa, base, base2, calc, mx = (int(x) for x in parts[:6])
        except ValueError:
            continue
        if any(v > I64_MAX or v < I64_MIN for v in (slot, spa, base, base2, calc, mx)):
            if oversize is not None:
                oversize.append(chunk)
            continue
        # SPA 10 with a zero base is the file's own padding for an unused
        # slot. It outnumbers every real effect three to one and means
        # nothing; carrying it would put a blank row on most spell pages.
        if spa == 10 and base == 0 and base2 == 0:
            continue
        out.append({
            "slot": slot, "spa": spa, "base": base,
            "base2": base2, "calc": calc, "max": mx,
        })
    return out


def reagents(row):
    """Item ids a cast consumes, and ones it merely requires.

    Counts travel with the ids rather than being folded in, because a spell
    that eats four of something and one that eats one are different spells to
    anybody deciding whether to cast it.
    """
    out = []
    ids = ints(row, REAGENT)
    counts = ints(row, REAGENT_COUNT)
    for item_id, count in zip(ids, counts):
        if item_id > 0:
            out.append({"item_id": item_id, "count": max(count, 1),
                        "consumed": True})
    for item_id in ints(row, FOCUS):
        if item_id > 0:
            # Required in inventory but handed back — the same distinction a
            # tradeskill tool has, and worth keeping for the same reason.
            out.append({"item_id": item_id, "count": 1, "consumed": False})
    return out


# Spells whose behaviour is known, and what the field map must say about
# them. This is the evidence the map rests on, kept executable rather than
# only written down: pointed at a client whose layout has moved, it fails
# here instead of quietly loading 70,000 rows of wrong numbers.
def expansions_from(gamedir):
    """The client's expansion list, one-based to match the spell field."""
    path = pathlib.Path(gamedir) / "dbstr_us.txt"
    out = {}
    try:
        with open(path, errors="replace") as f:
            for line in f:
                parts = line.rstrip("\n").split("^")
                if len(parts) >= 3 and parts[1] == "20" and parts[2].strip():
                    out[int(parts[0]) + 1] = parts[2]
    except OSError:
        print(f"  no dbstr_us.txt beside the spell file; expansions will be "
              f"numbers rather than names", file=sys.stderr)
    return out


def categories_from(gamedir):
    """The client's spell category names, from dbstr_us.txt type 5.

    The spell file gives a category as a number and the names live here, the
    same way expansions do. 66 of them are used: Direct Damage, Damage Over
    Time, Heals, Statistic Buffs, Transport, Disciplines, Pet, and so on down
    to the resist and element subcategories.
    """
    path = pathlib.Path(gamedir) / "dbstr_us.txt"
    out = {}
    try:
        with open(path, errors="replace") as f:
            for line in f:
                parts = line.rstrip("\n").split("^")
                if len(parts) >= 3 and parts[1] == "5" and parts[2].strip():
                    out[parts[0]] = parts[2]
    except OSError:
        print(f"  no dbstr_us.txt beside the spell file; categories will be "
              f"numbers rather than names", file=sys.stderr)
    return out


def category_of(row, names):
    """The client's category and subcategory for a spell, as names."""
    def at(m):
        i = m.get(len(row))
        if i is None or i >= len(row):
            return ""
        return names.get(row[i], "")
    return at(CATEGORY_BY_FIELDS), at(SUBCATEGORY_BY_FIELDS)


def timer_of(row):
    """Which shared reuse timer this spell is on, or 0 for none."""
    i = TIMER_BY_FIELDS.get(len(row))
    if i is None or i >= len(row):
        return 0
    try:
        return int(row[i])
    except ValueError:
        return 0


def teleport_zone_of(row, names):
    """Where a port goes, or empty.

    Only for a spell the client files under Transport. The column holds a
    string parameter to whatever the spell does, so reading it unconditionally
    would have a pet spell claim to send you to `PCPetShmS07L032WolfGho`.
    """
    if category_of(row, names)[0] != "Transport":
        return ""
    i = TELEPORT_BY_FIELDS.get(len(row))
    if i is None or i >= len(row):
        return ""
    z = row[i].strip()
    return "" if z == "0" else z


def expansion_of(row, names):
    """The expansion that owns this spell, as (name, release order).

    The field's own value is the release order — one for EverQuest, thirty
    three for Shattering of Ro — so it is kept beside the name. Sorting
    expansions any other way puts Call of the Forsaken before Classic, and
    joining to a catalogue by name to recover the order would depend on the
    two spelling it the same, which they have not always.
    """
    idx = EXPANSION_BY_FIELDS.get(len(row))
    if idx is None or idx >= len(row):
        return "", 0
    try:
        n = int(row[idx])
    except ValueError:
        return "", 0
    if n <= 0:
        return "", 0
    return names.get(n, str(n)), n


def sentence_fields(row):
    """The handful of columns the description sentences quote."""
    out = {}
    for name, idx in SENTENCE_FIELDS.items():
        i = legends_shift(idx, len(row))
        try:
            out[name] = int(row[i].strip()) if i < len(row) else 0
        except ValueError:
            out[name] = 0
    return out


def description_id_of(row):
    """The dbstr row holding this spell's description, or 0."""
    idx = DESCRIPTION_BY_FIELDS.get(len(row))
    if idx is None or idx >= len(row):
        return 0
    try:
        return int(row[idx].strip())
    except ValueError:
        return 0


def base_of(row):
    """The id of the rank this spell was upgraded from, or 0 for none."""
    idx = BASE_BY_FIELDS.get(len(row))
    if idx is None or idx >= len(row):
        return 0
    v = row[idx].strip()
    if v in NO_GROUP:
        return 0
    try:
        return int(v)
    except ValueError:
        return 0


def line_of(row):
    """The spell line id, or empty where this client's layout is unknown."""
    idx = LINE_BY_FIELDS.get(len(row))
    if idx is None or idx >= len(row):
        return ""
    v = row[idx].strip()
    return "" if v in NO_LINE else v


# The haste line, which both clients number the same and which is six spells
# long in each. A column read one place over gives a value that groups
# nothing, so this fails loudly rather than quietly filing every spell alone.
LINE_PROOF = ("Aanya's Quickening", "100140730")

# The expansion column, proved by spells everybody can place in the first
# expansion. Read one field over and Minor Healing stops being classic.
#
# Complete Heal is deliberately not on this list although it is as classic as
# the rest: EverQuest tags it 1 and Legends leaves it at 0, unassigned. That
# is a difference in the two games' data rather than in their columns — the
# same spell the mana proof already has to treat as a set for the same reason
# — and a proof that failed on it would be failing on a fact.
EXPANSION_PROOF = [("Minor Healing", 1), ("Gate", 1), ("Burst of Flame", 1)]

PROOFS = [
    ("Spirit of Wolf", "classes",
     {"Ranger": 28, "Druid": 10, "Shaman": 9, "Beastlord": 24}),
    ("Burst of Flame", "classes", {"Druid": 1, "Shaman": 1, "Magician": 1}),
    ("Burst of Flame", "resist", 2),
    ("Frost Bolt", "resist", 3),
    ("Envenomed Bolt", "resist", 4),
    ("Disease Cloud", "resist", 5),
    ("Shock of Lightning", "resist", 1),
    # Mana is given as the set of values the spell is known to hold, because
    # the two clients do not always agree on it — EverQuest's Complete Heal
    # costs 400 and Legends rebalanced it to 350. That is a difference in the
    # game, not in the columns, and a proof that cannot tell the two apart
    # would have to be either wrong here or useless. A misread column does not
    # land inside the set: shifting mana by one field reads -1.
    ("Gate", "mana", {70}),
    ("Complete Heal", "mana", {400, 350}),
]


def check_layout(rows, category_names=None):
    """Re-prove the field map against this client. [(what, ok, detail), ...]

    A spell the client does not have is reported as untested rather than as a
    failure — the two games do not ship the same spell list, and a missing
    fixture says nothing about whether the columns are right.
    """
    category_names = category_names or {}
    by_name = {}
    for row in rows:
        if len(row) > 1:
            by_name.setdefault(row[NAME].strip(), row)
    out = []

    # The line column, proved by the spell it should group rather than by
    # where it sits: a column read one over groups nothing at all.
    name, want = LINE_PROOF
    row = by_name.get(name)
    if row is None:
        out.append(("spell line", None, "not in this client"))
    else:
        got = line_of(row)
        kin = sum(1 for r in rows if got and line_of(r) == got)
        out.append((
            "spell line",
            got == want and kin > 1,
            f"{name} reads line {got or 'none'}, {kin} spell(s) in it"
            f"{'' if got == want else f'; expected {want}'}",
        ))

    # The upgrade pointer, proved by naming the spell it should point at.
    # It sits one place from the rank number, and every candidate column here
    # holds plausible-looking integers, so "it parsed" proves nothing.
    by_id = {r[0].strip(): r for r in rows if r}
    for name, want in BASE_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"upgrade of {name}", None, "not in this client"))
            continue
        base = base_of(row)
        got = by_id.get(str(base), ["", ""])[1].strip() if base else ""
        out.append((
            f"upgrade of {name}",
            got == want,
            f"points at {got or 'nothing'}"
            f"{'' if got == want else f'; expected {want}'}",
        ))

    # The columns the sentences quote, each against a spell that uses it.
    for name, field, want in SENTENCE_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"{field} of {name}", None, "not in this client"))
            continue
        got = sentence_fields(row).get(field)
        out.append((
            f"{field} of {name}",
            got == want,
            f"reads {got}{'' if got == want else f'; expected {want}'}",
        ))

    # How the client files a spell, proved by naming the group it is in
    # rather than by checking a number parsed. Every column around here holds
    # a small integer -- the comment on the description proof below says so --
    # so only a name is evidence.
    for name, want_cat, want_sub in CATEGORY_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"category of {name}", None, "not in this client"))
            continue
        cat, sub = category_of(row, category_names)
        out.append((
            f"category of {name}",
            (cat, sub) == (want_cat, want_sub),
            f"reads {cat!r} / {sub!r}"
            f"{'' if (cat, sub) == (want_cat, want_sub) else f'; expected {want_cat!r} / {want_sub!r}'}",
        ))

    # A shared timer groups rather than identifies, so the proof is that the
    # right spells share one: the rains are all on timer 7.
    for names_, want in TIMER_PROOF:
        got = {n: timer_of(by_name[n]) for n in names_ if n in by_name}
        missing = [n for n in names_ if n not in by_name]
        ok = bool(got) and not missing and set(got.values()) == {want}
        out.append((
            f"timer {want}",
            ok,
            f"{', '.join(f'{n} on {t}' for n, t in got.items())}"
            f"{'; missing ' + ', '.join(missing) if missing else ''}",
        ))

    # And where a port goes, including that a pet spell is not one.
    for name, want in TELEPORT_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"teleport zone of {name}", None, "not in this client"))
            continue
        got = teleport_zone_of(row, category_names)
        out.append((
            f"teleport zone of {name}",
            got == want,
            f"reads {got!r}{'' if got == want else f'; expected {want!r}'}",
        ))

    # The description index, proved by naming the spell it should point at.
    # 86, 87 and 88 are category indices sitting right beside it and all parse
    # as numbers, so reading one of those instead would look like success.
    for name, want in DESCRIPTION_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"description of {name}", None, "not in this client"))
            continue
        did = description_id_of(row)
        got = by_id.get(str(did), ["", ""])[1].strip() if did else ""
        out.append((
            f"description of {name}",
            got == want,
            f"points at {got or 'nothing'}"
            f"{'' if got == want else f'; expected {want}'}",
        ))

    # The expansion column. Checked as the raw one-based number rather than
    # as a name, so a missing dbstr cannot make this pass by accident.
    for name, want in EXPANSION_PROOF:
        row = by_name.get(name)
        if row is None:
            out.append((f"{name} expansion", None, "not in this client"))
            continue
        idx = EXPANSION_BY_FIELDS.get(len(row))
        got = None
        if idx is not None and idx < len(row):
            try:
                got = int(row[idx])
            except ValueError:
                got = None
        out.append((
            f"{name} expansion",
            got == want,
            f"reads {got}, expected {want} (the first expansion, one-based)",
        ))

    for name, what, want in PROOFS:
        row = by_name.get(name)
        if row is None:
            out.append((f"{name} {what}", None, "not in this client"))
            continue
        if what == "classes":
            lo = CLASSES[0]
            got = {}
            for i, cls in enumerate(CLASS_NAMES):
                raw = row[lo + i]
                if raw.isdigit() and 0 < int(raw) < CANNOT_CAST:
                    got[cls] = int(raw)
        elif what == "resist":
            got = int(row[RESIST])
        else:
            got = int(row[MANA])
        ok = (got in want) if isinstance(want, set) else (got == want)
        out.append((f"{name} {what}", ok, f"{got!r} want {want!r}"))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("gamedir", help="the EverQuest install to read from")
    ap.add_argument("-o", "--out", default="spells.json")
    ap.add_argument("--game", default="unknown",
                    help="which game these spells belong to; never inferred")
    args = ap.parse_args()

    root = pathlib.Path(args.gamedir)
    spells_path = root / "spells_us.txt"
    if not spells_path.is_file():
        print(f"import-spells: no {spells_path}", file=sys.stderr)
        return 1
    descriptions = load_descriptions(root / "dbstr_us.txt") \
        if (root / "dbstr_us.txt").is_file() else {}
    messages = load_messages(root / "spells_us_str.txt") \
        if (root / "spells_us_str.txt").is_file() else {}

    # Prove the field map against this client before reading 70,000 rows
    # with it. Wrong columns do not fail loudly on their own — they produce a
    # complete, plausible spell database that is simply not true.
    # The client's own expansion list, so the column can be stored as a name
    # rather than as an index into a file the database does not carry.
    expansion_names = expansions_from(args.gamedir)
    category_names = categories_from(args.gamedir)

    proof_rows = []
    with open(spells_path, errors="replace") as f:
        for line in f:
            r = line.rstrip("\n").split("^")
            if len(r) >= MIN_FIELDS:
                proof_rows.append(r)
    results = check_layout(proof_rows, category_names)
    bad = [(w, d) for w, ok, d in results if ok is False]
    untested = [w for w, ok, _ in results if ok is None]
    print(f"field map: {sum(1 for _, ok, _ in results if ok)} of "
          f"{len(results)} checks pass"
          + (f", {len(untested)} not in this client" if untested else ""))
    for w, d in bad:
        print(f"  FAILED {w}: {d}", file=sys.stderr)
    if bad:
        print("import-spells: the field map does not describe this client; "
              "refusing to write a spell database from it", file=sys.stderr)
        return 1

    spells, skipped, oversize, missing_icon = [], 0, [], []
    with open(spells_path, errors="replace") as f:
        for line in f:
            row = line.rstrip("\n").split("^")
            # A short row means the format has changed under us. Skipping is
            # right for a stray line and wrong for a new client version, so
            # the count is reported and a large one should be investigated.
            if len(row) < MIN_FIELDS:
                skipped += 1
                continue
            sid = row[ID].strip()
            name = row[NAME].strip()
            if not sid.isdigit() or not name:
                skipped += 1
                continue

            levels = ints(row, CLASSES)
            classes = {
                CLASS_NAMES[i]: lv
                for i, lv in enumerate(levels)
                if 0 < lv < CANNOT_CAST
            }
            spells.append({
                "id": int(sid),
                "name": name,
                "game": args.game,
                "classes": classes,
                "mana": num(row, MANA),
                "range": num(row, RANGE),
                "aoe_range": num(row, AOE_RANGE),
                "cast_ms": num(row, CAST_MS),
                "recovery_ms": num(row, RECOVERY_MS),
                "recast_ms": num(row, RECAST_MS),
                "duration_formula": num(row, DURATION_FORMULA),
                "duration_ticks": num(row, DURATION_TICKS),
                "resist": num(row, RESIST),
                "target": num(row, TARGET),
                "skill": num(row, SKILL),
                # An icon id is unsigned downstream, and EverQuest writes -1
                # on three spells to mean it has none. 437 others say the same
                # thing with 0, so -1 folds onto 0 rather than becoming a new
                # third spelling of "nothing" that every reader would have to
                # learn. Counted below, because a handful is the client being
                # untidy and a column of them would be a field in the wrong
                # place.
                "icon": no_icon(num(row, ICON), missing_icon),
                "gem_icon": no_icon(num(row, GEM_ICON), missing_icon),
                "line": line_of(row),
                "upgrade_of": base_of(row),
                "description_id": description_id_of(row),
                **sentence_fields(row),
                "expansion": expansion_of(row, expansion_names)[0],
                "expansion_order": expansion_of(row, expansion_names)[1],
                "category": category_of(row, category_names)[0],
                "subcategory": category_of(row, category_names)[1],
                "timer_id": timer_of(row),
                "teleport_zone": teleport_zone_of(row, category_names),
                "effects": parse_effects(row[-1], oversize),
                "reagents": reagents(row),
                "description": descriptions.get(sid, ""),
                "messages": messages.get(sid, {}),
            })

    inherited, shared = resolve_descriptions(spells, descriptions)

    out = {
        "note": (
            "Read from the game's own spells_us.txt, spells_us_str.txt and "
            "dbstr_us.txt. The file has no header; the fields carried here "
            "are the ones whose meaning was confirmed against spells with "
            "known behaviour, and the hundred or so that could not be pinned "
            "down are left out rather than labelled with a guess. Levels of "
            "255 mean a class cannot cast the spell and are dropped. Nothing "
            "here describes a character."
        ),
        # The tag lives on the document as well as on each row: the loader
        # replaces one game's spells wholesale, so it needs to know which
        # game before it reads a single spell.
        "game": args.game,
        "source": os.path.basename(str(root.resolve())),
        "class_order": CLASS_NAMES,
        "spells": spells,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)

    castable = sum(1 for s in spells if s["classes"])
    described = sum(1 for s in spells if s["description"])
    effects = sum(len(s["effects"]) for s in spells)
    withreag = sum(1 for s in spells if s["reagents"])
    print(f"{len(spells)} spells -> {args.out}")
    print(f"  {castable} castable by a player class, {len(spells) - castable} "
          f"nobody can cast (creature and event spells)")
    print(f"  {effects} effect slots, {described} descriptions, "
          f"{withreag} need a reagent")
    print(f"  {inherited} filled from the client's description index, "
          f"{shared} of them shared with another spell")
    if missing_icon:
        print(f"  {len(missing_icon)} spell(s) gave a negative icon id, read as "
              f"no icon")
    if oversize:
        # Named, not just counted. One unreadable slot is a curiosity; a
        # column of them would mean the field order has moved.
        print(f"  {len(oversize)} effect slot(s) held a number too large to "
              f"store and were skipped: {', '.join(oversize[:3])}"
              + (" ..." if len(oversize) > 3 else ""))
    if skipped:
        print(f"  {skipped} row(s) skipped as malformed", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
