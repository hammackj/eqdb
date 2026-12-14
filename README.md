# eqdb

An item, creature and recipe database for **EverQuest**, assembled from
parsed logs rather than scraped from the client.

EverQuest Legends lives in [eqldb](https://eqldb.hammackj.com). The two
games share a lineage and a parser and diverge everywhere else, and one
schema carrying both meant every table needed a game column and a row
tagged wrong landed in the other game's pages.

That column is gone. The two sites are two databases, so all 38 copies of it
held one value — and a filter that can only ever match is a filter that can
only ever be forgotten, silently, since forgetting it changes no result until
the day a second game's row arrives. The check that actually earns its keep
moved to where a row enters: a bundle names its game once, in its header, and
ingest refuses anything that is not this site's **before** it deletes the
contributor's existing rows. One check at the boundary, rather than a column
on every table behind it.

Data comes in as *bundles* exported from
[norrlog](https://github.com/hammackj/norrlog); the site serves it read-only.
Public read, private write: there is no upload form and no account system, so
the only way in is `eqdb-ingest` running on the host.


> **Archive.** eqdb.hammackj.com went offline on January 1, 2027. This
> repository is what is left: the code, and the site's whole database as a SQL
> dump in `data/`. It is not maintained. Contact: Jacob Hammack
> <jacob.hammack@hammackj.com>.

## The archive

```sh
gunzip -c data/eqdb.sql.gz | sqlite3 eqdb.sqlite
cargo build --release
./target/release/eqdb-web --db eqdb.sqlite --listen 127.0.0.1:8778
```

Then open http://127.0.0.1:8778. Every section is open locally. Pages that
draw icons or zone maps show none: those are Daybreak's artwork, extracted
from a local client by `tools/extract-spell-icons.py`, `tools/extract-item-icons.py`
and `tools/import-zone-maps.py`, and they are not in this repository.

`data/` holds:

| File | What it is |
|---|---|
| `eqdb.sql.gz` | The whole database, `sqlite3 .dump`, gzipped (about 19 MB, 165 MB unpacked) |
| `schema.sql` | The schema alone, readable on the web |

The dump was made by `tools/make-archive-dump.py` from the live database. It
takes out what was never the site's to publish: player character names (the
per-log table, names in melee tallies, players and their pets picked up by
/con), quest dialogue (it was the log verbatim, other players included),
EverQuest Legends rows from before the two sites split, the community item
catalogue's per-row contributor names, and upload bookkeeping. Every quest is
in, including those the site had not yet published.

**Licences.** The code is MIT (`LICENSE`). The data is not the author's to
license: spells, items, achievements, AAs, factions and zone names come from
EverQuest's own files and are Daybreak Game Company's; the item catalogue
behind most item pages is the community MQ2LinkDB catalogue; drops, kills,
vendors, recipes, quests and creature levels were observed in play. EverQuest
is a registered trademark of Daybreak Game Company LLC. This project is not
affiliated with Daybreak Game Company, LLC or its subsidiaries.

---

## The shape of it

```
norrlog history.db   ──► eqdb-export ──► bundle.json ──► eqdb-ingest ──► eqdb.sqlite ──► eqdb-web
     (one machine)                        (a contract)                     (the site)
```

Four crates:

| Crate | What it is |
|---|---|
| `eqdb-core` | The bundle format, the site database, and the formatters |
| `eqdb-export` | Reads a norrlog history database, writes a bundle |
| `eqdb-ingest` | Loads a bundle into the site database |
| `eqdb-web` | Serves the site |

The domain model is **not redeclared**. `eqdb-core` depends on
`norrlog-core`, so a recipe, a creature profile, a zone mode and the game tag
are the same Rust types the parser emits. The two sides cannot drift into
disagreeing about what a fact is, which is the whole reason the site is written
in Rust rather than something with a nicer web story.

## Running it

```sh
cargo build --release

# On the machine that plays the game:
./target/release/eqdb-export --contributor yourname -o bundle.json

# On the machine that serves the site:
./target/release/eqdb-ingest bundle.json --db eqdb.sqlite
./target/release/eqdb-web --db eqdb.sqlite --listen 127.0.0.1:8778
```

`eqdb-export` reads `~/.config/norrlog/history.db` by default, read-only, and
is safe to run while the parser daemon is following a log. Pass `--recipes` to
carry a fuller recipe book than the one embedded in `norrlog-core` — for
instance the one the EQTraders crawl is building.

`EQDB_DATABASE` and `EQDB_LISTEN` work in place of the flags.

### The whole pipeline, from one file

That command line is the short version. A full refresh has more in it: the
parser has to run to fill its history database, three things only its API
carries have to be fetched before it stops, two importers read the log for what
the parser does not model, one reads the inventory dump, and only then can the
export run — by then a fifteen-flag command.

Typing that out each time is a transcription error waiting to happen, in a
project whose entire argument is that transcription errors matter. So it lives
in one config file instead:

```sh
cp eqdb.example.json eqdb.json    # then edit the paths
tools/refresh.sh eqdb.json
```

`eqdb-export --config eqdb.json` reads the same file if you want only that
step; any flag given on the command line still wins over the file. Fields the
exporter itself does not use — `log`, `inventory_dump`, `parser`, `game_dir`,
`daemon_port`, `work_dir`, `database` — are there so one file describes the
whole pipeline rather than just its last stage.

The wiki AA catalogue is **not this site's** and no longer part of a refresh.
`tools/import-aa.py` reads eqlwiki.com, which is the *Legends* wiki, so what it
writes belongs to eqldb; `assets/aa.json` here says `everquest-legends` and the
export refuses it by name. It was loaded for weeks, and the sixteen `Unbound`
class abilities it grants at no cost — `Unbound Affliction`, `Unbound Alacrity`,
one for every class — sat on this site's class pages having never appeared in a
single EverQuest client dump. This site's AA catalogue comes from those dumps
instead, which is the better source anyway: ids, every rank's cost, and every
rank's own description.

### Spells, and why they are not in a bundle

Everything else here is somebody's observation, keyed on who observed it and
replaced wholesale when they contribute again. The spell database is not. It is
a file the client ships — `spells_us.txt`, 70,963 rows of 166 caret-separated
fields with no header — identical on every installation. There is nobody to
attribute it to and nothing for two contributors to disagree about, so it
bypasses the bundle and loads on its own:

```sh
tools/import-spells.py "/path/to/EverQuest" --game everquest -o spells.json
./target/release/eqdb-ingest --spells spells.json --db eqdb.sqlite

# and the icons, from the client's texture atlases
tools/extract-spell-icons.py "/path/to/EverQuest" -o assets/spells
tools/extract-item-icons.py  "/path/to/EverQuest" -o assets/items
```

The icon sheets stay atlases rather than being cut into fourteen thousand
files, so a list of fifty items loads a handful of images and finding one
within a sheet is four lines of CSS. Item icons number from **500**, not zero,
and their grid fills **top to bottom** — the client's own `EQUI_DragItems.xml`
says `<Grid>true</Grid><Vertical>true</Vertical>`, and reading it row-major
puts every icon somewhere wrong while looking plausible doing it. A Cloth Cap
comes out a skull on a chain. `items::IconSlot` does the arithmetic and its
tests pin the worked example.

`tools/refresh.sh` does both when the config names a `game_dir`.

The file has no documentation, so every field read from it was identified by
testing a guess against spells whose behaviour is already known — the class
array against Spirit of Wolf and Burst of Flame, the resist column against
seven elements, the icon column against the pictures themselves. The hundred or
so fields that could not be pinned down are not exported, and the spell pages
print an undecoded target type or effect as its number rather than inventing a
name for it. `crates/eqdb-core/src/spells.rs` records what was checked and how.

### Patches, and what a spell used to be

The client's files are the best source eqdb has and they are overwritten in
place on patch day. Once that happens the previous version is gone: the
database holds what was *parsed*, which is a lossy reading of the file and
cannot answer "what did this spell cost last week".

So a dated copy is taken before each patch, and two of them are compared
afterwards. Three tools, run by a person at a terminal rather than by
`refresh.sh`, because it needs two snapshots and a judgement about which two:

```sh
# before the patch lands: snapshot if the label is new, then re-hash the
# install against it and stop if the patcher has already moved anything
tools/prepatch.py 2026-08-19-pre-patch

# after it
tools/snapshot-client.py --game-dir "/path/to/EverQuest" --label 2026-08-20-post-patch --all-binaries
tools/diff-client.py 2026-08-19-pre-patch 2026-08-20-post-patch --json build/diff.json
tools/import-patches.py build/diff.json          # folds it into assets/patches.json
./target/release/eqdb-ingest --patches assets/patches.json --db eqdb.sqlite
```

A snapshot is kept at two resolutions, which is the whole design. The files
eqdb parses — the spell files, the string table, the Achievements and Faction
tables — are kept **in full**, along with the cheap ones a patch is known to
move whether or not eqdb reads them yet: `eqstr_us.txt`, `racedata.txt`,
`ZoneNames.txt`, the stock UI definitions and, with `--all-binaries`, every
top-level `.exe` and `.dll`. About 26 MB compressed. Every other file in the
install is kept as **a sha256** — 23,000 of them, minus screenshots, logs,
caches and EQSage's exports. The first gives a real before-and-after; the
second answers "did this change" everywhere else, which is what tells you
where to look next time.

Models and textures live in 3,900 PFS archives (`.eqg`, `.s3d`), 12.7 GB that
no snapshot could keep. So each archive's directory is listed instead, in
`archives.json.zst` beside the manifest: every member's name, size and a short
hash of its stored bytes, about 2.7 MB a snapshot. The diff then names what
moved inside an archive -- `+ it370812.mod`, `~ c_dvs_hd_s03_c.dds` -- rather
than only that the archive changed. Snapshots from before 1 Dec 2026 have no
listing, and `prepatch.py` adds one to a baseline that lacks it.

What a patch added to the art is drawn for its patch page by
`tools/render-patch-media.py`, from the installed client's own files via
`tools/render-model.py` (both ported from eqldb): new zones from above, new
models and creatures, and textures flat where a model cannot be posed. The
table of what to draw is written per patch from the archive diff, because
"the archive changed" overstates it -- most models in a changed archive are
the same model. The pictures land in `assets/patch-media/<label>/` and ship
with `deploy.sh --data`.

Each row also records whether the client shipped a `:crc` sidecar beside the
file. The player's own files — character `.ini`s, `/output` dumps, third-party
map packs — have none, and the diff lists them as *local*, apart from the
patch, instead of reporting them as changed. The manifest also records the
spell file's column count, and the diff warns when it moves, because the
importer reads columns by position.

The diff is not text. Both snapshots are run through `tools/import-spells.py`
— the same parser the site uses — and compared spell by spell, field by field,
then each change is rendered into a sentence while both sides are still in
hand: `classes: Shadowknight 8 → 5`, `effects: slot 1: max 12 → 16`. That is
worth stating plainly, because it bounds what the record can claim: **it
reports what eqdb understands to have changed, not what the file did.** A patch
that alters a field the parser does not read shows as files moved and no spell
changed — and those two lines together are the useful signal, because they mean
the game changed something this site is blind to. The pages say so in those
words rather than rendering blank.

The result is written down once and committed, and the snapshots can then be
pruned. A diff is only computable while both snapshots exist; the answer is a
few hundred bytes where a snapshot is megabytes, so keeping every snapshot
forever to answer "what did this used to cost" is the expensive way round.
Each row names the two snapshots that established it, so the claim is
checkable rather than taken on trust.

`assets/patches.json` only ever grows — a patch that happened stays happened —
and `--patches` is the one loader here that adds rather than replacing, for
exactly that reason. It shows up in three places: `/patches` lists every patch
compared, `/patch/<date>` is one of them, and every spell page carries a
**History** table of what patches did to that spell, which is the question the
whole thing exists to answer.

### Servers, and why a drop needs one

EverQuest's servers do not agree about what an item is. Firiona Vie makes
everything tradeable. Mischief and Teek shuffle the loot tables outright.
Frostreaver removes NO DROP rather than relaxing it. Lethar is to make every
item ALL/ALL. So "this mob drops that item" and "this item is NO DROP" are
answers to questions that mean nothing until a ruleset is named, and summing
them across servers produces a loot table no server has.

The parser has recorded the server all along — it is in the log's filename and
on thirteen of its tables. The export used to sum it away. It no longer does.

**Existence is global; evidence is not.** Whether an item exists, what it is
called and which spell it casts are facts about the game, and asking them per
server would hide an item from anyone who picked the wrong one. How often it
drops, from what, and whether it is tradeable are facts about a ruleset. Only
the second kind is filtered, which is why `drops` is read in 29 places and
only a handful take a ruleset.

**Rows store the server; queries pool by ruleset.** Servers sharing rules see
the same loot table, so keeping them apart would halve the evidence behind
every drop for no gain. That holds for the random-loot TLPs too: the shuffle
is a property of the ruleset rather than of each server, so Mischief and Teek
agree with each other and pool correctly. What a shuffled table says nothing
about is a *standard* server, which is the split that matters.

The server is still stored on every row, for provenance. A surprising drop can
be traced to the log that produced it, and a server filed under the wrong
ruleset can be found and moved without re-collecting anything.

`assets/servers.json` maps a log's server token to a ruleset. A server nobody
has listed is treated as standard, and the export names the ones it fell back
on, so a new special-ruleset server shows up in the run output rather than
quietly pooling with the classic ones:

```
eqdb-export: 1 server(s) are not in the registry and were treated as
'standard': quarm. Add them to assets/servers.json if they play by
different rules.
```

The picker sits under the version switcher and appears only for a game with
more than one server on file — a game with one server has nothing to pick, so its pages are
untouched. The choice rides in the URL as `?s=<server>`, so a link to a
Mischief loot table shows the same thing to whoever opens it.

### Zone maps, and clicking a mob on one

A zone page draws the zone and puts a marker on everything somebody has walked
up to. Clicking one opens that creature's page.

The picture and the markers arrive by different routes, because they are
different kinds of fact. The map is geometry out of the client's own `.s3d`
archives, identical on every installation with nobody to attribute it to, so
it travels as an asset the way the spell icon sheets do — copied from
[eqmaps](https://github.com/hammackj/eqmaps) into `assets/maps`. A marker is
an observation: somebody stood next to the thing, hailed it and typed `/loc`.
So markers travel in the bundle, keyed on who collected them and replaced
wholesale when they contribute again, like a drop or a price.

```sh
tools/import-labels.py ../eqmaps/labels --game eql -o build/labels.json
./target/release/eqdb-export --labels build/labels.json ...
```

`tools/refresh.sh` does both when the config names a `label_store` and a
`site_maps`.

Three details the wiring turns on:

**Markers are keyed on the zone's archive, not its display name.** A label
file is called `freportw.jsonl` because that is what a map is drawn from. The
join comes from `/who`, which prints `ZONE: West Freeport (freportw)` and is
the only place the client puts the two names together — eqmaps writes what it
learns to `labels/zones.json`. The mapping is used in that direction only:
"The Plane of Hate" and "The Plane of Hate - Solo" are one archive, so
inverting it would have to pick one and would file half the zone's markers
under a page nobody asked for.

**The article is dropped from the link but kept on the map.** A marker records
`a shadowknight`, since that is what was hailed; the parser files the creature
as `shadowknight`, because the article is the client's and not the creature's.
The link resolves through `canonical_npc`, the parser's own rule rather than a
second copy of it here. Getting this wrong is not subtle in effect and is
completely silent in the code: every generic spawn draws a marker and none of
them go anywhere.

**Position is part of a marker's key.** Befallen holds five `a shadowknight`
hundreds of units apart. Keyed on the name alone, four of them vanish.

A zone nobody has run `/who` in has no shortname, so it shows no map rather
than guessing at one. A marker whose name has no creature page is drawn hollow
instead of linked — city merchants mostly, since eqdb only files a creature
once something has killed it.

### Other things the client will tell you

Two more of its dumps are worth reading, and both are better than what eqdb
had been using.

`/outputfile achievements` writes the whole achievement window: 496
achievements in 25 categories with 1,324 requirements between them, against
the 97 bare names the log had shouted. `/outputfile inventory` gives item ids.
Asking the client to list your alternate advancement abilities writes
`Ability #119: Mental Clarity` blocks into the log, with a cost and a
description for every rank, which fills seven prices the wiki left as `?`,
corrects fourteen it had wrong, and adds three abilities it does not list at
all.

Two traps in that AA listing, both of which would have imported one
character's progress into a reference page:

* **It lists only the ranks you can still buy.** So the nth block is not the
  nth rank — Healing Adept reads 2 and 4 before a purchase and 4 and 6 after
  it. A rank is identified by its description instead, which states the
  magnitude, and across five dumps 127 such descriptions carried exactly one
  cost each.
* **Two listings close together look like one.** Ordering comes from chaining
  the fragments each dump agrees on, and an edge is only drawn where the cost
  does not fall, because the end of one listing otherwise chains to the start
  of the next.

The completion letter in front of every achievement row is dropped for the
same reason a character's level is. It also makes two players' dumps
identical, which is what lets one be shared.

### Spell ranks

EverQuest writes a spell's rank into its name — `Penitence Rk. II`,
`Beckon of the Tuffein Rk. III` — and **each rank is its own row in
`spells_us.txt`, with its own numbers.** Penitence costs 1,332 mana, Rk. II
costs 1,412 and Rk. III costs 1,462. 12,683 spells carry a rank and every one
of them is a record in its own right, so a rank's page is that rank's page and
nothing is inferred.

The client also groups them: `upgrade_of` names the family a rank belongs to,
8,351 of them, and the spell page uses it to list the other ranks in level
order. That group id is not a spell id, though 1,085 of the groups happen to
be led by a number that is also their first rank's — group 9519 is the ranks
of Pyre of the Forsaken while spell 9519 is Pelzia's Gift. The two are not
interchangeable and the page keys on the group.

This used to say the opposite, and it was true of the wrong game. EverQuest
Legends writes ranks as a bare numeral — `Chords of Dissonance IV` — and does
*not* put them in the file: every ranked spell there appears under its base
name only, so what a rank adds is genuinely unknown and a page can say no more
than "at least these". None of that applies here. See eqldb, which serves that
game and carries the note.


### Linking spells to the items that carry them

Two routes, and they are different kinds of claim, so the pages keep them
apart.

**A scroll is inferred from its name.** An item called `Song: Cassindra's
Chorus of Clarity` is taken to teach the spell it is named after, and nothing
in a log or a tooltip states that — the name is the whole of the evidence. It
is good evidence: 295 of 308 such items name a spell that exists exactly.

**An effect is read off a tooltip.** `Combat Effect: Earthquake (Req Level
45)` on Fangol +10 makes that item a source of Earthquake, and Earthquake's
page lists it. All 27 effect lines on file resolve to a spell.

Names are matched exactly first. A punctuation-insensitive key exists as a
fallback, for when an item name and a spell name were transcribed by different
hands, but it is only ever used where it resolves to a single spell: collapsing
punctuation merges 102 pairs of genuinely distinct names, Frost Bolt and
Frostbolt among them, and a link to the wrong spell is worse than no link. An
effect whose name matches nothing is still shown, greyed — a name that failed
to match is usually a transcription slip worth fixing, and hiding it would hide
the slip too.

**The icons and the spell text are the game's.** `assets/spells/` is generated
from a local installation and deliberately not committed, so a checkout has no
icons until you extract your own. Serving them publicly is a decision for
whoever runs the site; nothing here makes it on their behalf.

## How facts accumulate

A bundle is **complete, not incremental**: it states everything its contributor
knows at the moment it was written, because the history it is drawn from is
already cumulative over every log ever parsed on that machine.

Ingest therefore **replaces** a contributor's facts rather than adding to them.
That one rule is what keeps the arithmetic honest:

* Re-uploading is idempotent. Exporting twice in an hour does not double your
  own kill counts — which is exactly what merging would do, since the second
  bundle *contains* the first.
* Two different people's observations add up, because they are genuinely
  different kills.

## The item catalogue, and what most of a page is

The item stats here come from a catalogue the EverQuest community has
maintained for years — about 139,000 items, roughly 75,000 of them carrying
stats — and the whole of it is published. That sets what most of this site is,
so it is worth saying outright: **the great majority of the item pages
describe an item nobody here has seen.** The number this site has met for
itself, by carrying, photographing, looting, buying or making it, is closer to
fifteen hundred.

An item page therefore holds up to three kinds of statement, and they are not
worth the same:

| | Where it came from |
|---|---|
| A drop, a price, a recipe | Observed here, by somebody named, in a zone named |
| A tooltip reading | Transcribed here from a screenshot, and says which server |
| The stats block | Not observed here at all — the community's catalogue |

Where a reading and the catalogue disagree, the reading wins and is what the
page shows: it is the one somebody on this site can vouch for.

This was the other way round until 0.2. The catalogue was held back until an
item had been met some other way, so the site could never claim to have seen
more of EverQuest than it had — `met()` in the store, gone now. Publishing it
makes the site useful for looking an item up on the day it is asked about
rather than the year the parsing catches up, and the trade is that the
distinction above has to be made in prose instead of by omission.

## What the site refuses to say

The parser is careful about the difference between what a log proves and what
it merely suggests, and the site is built to preserve that rather than round it
off into confident-looking numbers.

**A drop count is not a drop rate.** A loot line names the corpse, so a
sighting is solid. The denominator is not: kills are counted whether or not the
corpse was looted, so sightings over kills is a **floor**. Item pages print
`≥17%`, show both raw numbers beside it, and never publish a bare rate. More
sightings than kills reads as `≥100%` rather than an impossible 200% — that
case means the kill count is missing kills, not that the rate exceeds
certainty.

**Medians do not merge.** A creature's health is shown as the observed spread.
The median appears only when a single contributor supplied every sample,
because three medians do not make a median.

**A turn-in's worth is per exchange, not per item.** Handing something over
moves faction by a fixed amount each time, and that amount is the fact a quest
page needs: Metal Bits are worth 5 to New Sebilisian Expedition and a Small
Piece of High Quality Ore is worth 10, so the ore is twice the trip. The number
of acknowledgements behind that is a floor, because the client collapses
repeated messages — four hundred bits produced sixty of them — and the site
never divides one by the other. That quotient would describe the client's
message throttling rather than the game.

**An absent component list is not an empty one.** A recipe nobody has written
down the inputs for says so, and hashes differently from a recipe recorded as
taking nothing.

**The two games are two sites.** EverQuest and EverQuest Legends share a
client and a log format, so a game tag can never be recovered after the fact —
which is why this site holds one game and eqldb holds the other. A log parsed
without its game established is not filed here on a guess.

Nothing in the database records which game a row belongs to, because
everything in it belongs to this one. What stops the other game's data
arriving is `Bundle::game`, checked once on the way in; a bundle that names no
game at all — which is every bundle written before version 2 — is refused
rather than assumed, because guessing is the failure the field exists to
prevent.

The export does the filtering, because it is the last place that can. The
parser's history holds every game it has been pointed at — one checkout here
has 7,911 Legends drops beside 23 EverQuest ones — and `tools/refresh.sh`
merges each log importer's output across logs, so one `faction.json` can hold
both games' hits. Every history query filters on the game, every loaded file
is filtered on the way in, and both say out loud what they left behind:

```
eqdb-export: faction data: left out 919 row(s) belonging to another game
```

A row with no tag is kept: an absent tag is a row written before the
convention, in a file that is this site's, while a tag naming another game is
a positive statement that the row is not ours.

EQTraders' recipe book documents classic EverQuest and lives here, where it
describes the game being browsed rather than a neighbouring one.

**Merchants are not averaged.** The same reagent costs different amounts from
different vendors and at different factions, and "which zone was that vendor
in" is the question one blended price cannot answer.

## What is not collected

* **Log file paths.** A log is identified by a hash of its path. Character and
  server names travel, since those are public in play; the filesystem is not.
* **Chat.** Tells, guild and group chat are parsed locally for alerts and never
  enter a bundle.
* **Derived rates.** Counts and their denominators travel; the division is left
  to whoever can say what they mean by it.

## API

Every page has a JSON twin, serialising the same view structs.

| Endpoint | Purpose |
|---|---|
| `GET /api/census` | What the site has **observed** — plus `items_listed`, which is what it will show |

Every JSON and HTML answer carries an `ETag`, and an `If-None-Match` that matches gets a `304` with no body — so a client that already has the answer spends a round trip rather than the bytes. `/items` is 54 KB and revalidates in nothing. Static assets are left alone: they have a long `max-age` already, and hashing 140 KB of PNG to save a resend it is not making is work for nothing.
| `GET /api/g/:game/item/:name` | Drop sources with kill denominators, vendors, recipes |
| `GET /api/g/:game/npc/:name` | Profile, health spread, drops, melee |
| `GET /api/g/:game/zone/:name` | Creatures, loot, merchants |

Quests, recipes and tradeskills are HTML-only so far.

## Item names, and the grades that are not here

An item is keyed on a normalised name — `base_key`, which folds case and
whitespace and nothing else — so every spelling of one item reaches one page.

That key used to do more. EverQuest Legends grades gear from base up to +10,
where a *Fine Steel Dagger +2* is the same item as a *Fine Steel Dagger* with
better numbers, so the key stripped a trailing grade and every row carried the
tier it was seen at. EverQuest has no such thing. All 38 of those columns held
zero, no item name in the catalogue carries a `+N`, and the slider that
projected the upgrade rule refused to draw for a game without grades — so the
whole apparatus was dormant code that made the schema harder to read than the
game is.

It is gone: `split_variant`, the four tier columns and the four primary keys
that included one, `grades_held`, the per-grade drop breakdown, and the
slider. `base_key` keeps its name and its job, which is the half that was
never about grades.

The migration carries the rows across rather than dropping them, by the same
mechanism that retired the game column — see `retire_columns`. Grading lives
in eqldb, which is the site for the game that has it.


## Status

Working end to end on real data — export, ingest, browse — with items,
creatures, zones, recipes and quests.

**Deliberately out of the bundle.** Character levels, AA purchases and class
levels are one player's progression rather than facts about the world, and a
public-read reference site should not carry them by default. The parser's
`status` field on a quest is dropped for the same reason.

**The spell database** is ~71,000 entries, read out of the
game's own `spells_us.txt` rather than out of any log, and shown with the
client's icon artwork. That was a redistribution question; it is settled —
permission covers a site that carries no advertising and sells nothing, and
the About page says where the data and the art come from rather than leaving
a reader to assume they were observed like everything else.

**Deploying** was `deploy/`: a static musl binary, a systemd `--user` unit
and a Caddy snippet, driven by `deploy/deploy.sh`. See `deploy/DEPLOY.md`.
`norrlog-core` now comes from github.com/hammackj/norrlog-engine at a pinned
commit, so the archive builds anywhere.

**Not done.** Multi-contributor behaviour is unexercised:
the median-suppression rule and cross-contributor summing have unit tests but
have never seen a second real bundle.
