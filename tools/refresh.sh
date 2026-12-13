#!/bin/sh
# Rebuild the site from every source, in the order they depend on each other.
#
# The pipeline had grown to eight steps with an order you had to remember and
# a fifteen-flag export at the end, retyped by hand each run. That is a
# transcription error waiting to happen in a project whose whole argument is
# that transcription errors matter. Everything now lives in one config file
# and one command.
#
#   tools/refresh.sh eqdb.json
#
# What it does, and why in this order:
#
#   1. Parse the log with norrlogd. This writes drops, kills and the
#      bestiary into the parser's own history database, and serves the parts
#      that are never written to disk over its API.
#   2. Pull those API-only parts: tradeskill combines, the Sky chain, tasks.
#   3. Read the log again for the things the parser does not model — faction
#      by creature and zone, levels and rare marks from consider lines, and
#      the alternate advancement catalogue the client prints on request.
#      (These belong in norrlog eventually; see the tools' own headers.)
#   4. Read the client's other dumps: item ids from an inventory, categories
#      and requirements from the achievement window.
#   5. Read the game's own files, if a game directory is configured: the
#      spell database, the icon sheets, and the achievement and faction
#      tables. These ship with the client rather than being anybody's
#      observations, so they bypass the bundle entirely.
#   6. Export one bundle, ingest it, and load the committed patch history on
#      top — it names spells, so it has to follow the spell table it points
#      into. Computing that history is not done here; see step 7.
#
# What is deliberately *not* here:
#
#   7. Diffing a patch. tools/snapshot-client.py has to run before the patch
#      lands and tools/diff-client.py after it, which is a person at a
#      terminal on patch day and not something a nightly rebuild can do. The
#      answer is written to assets/patches.json once and committed, and step 6
#      loads it every time from then on.
#
# The wiki AA catalogue is not refreshed here, and is no longer loaded here at
# all: tools/import-aa.py reads eqlwiki.com, which is the *Legends* wiki, so
# assets/aa.json describes the other game and eqdb-export refuses it by name.
# This site's AA catalogue comes from the client's own listings in the logs
# above — ids, every rank's cost, every rank's description.
set -eu

CONFIG="${1:-eqdb.json}"
[ -f "$CONFIG" ] || { echo "refresh: no config at $CONFIG" >&2; exit 1; }

field() {
    python3 -c "import json,sys;print(json.load(open(sys.argv[1])).get(sys.argv[2],'') or '')" \
        "$CONFIG" "$1"
}

LOG=$(field log)
DUMP=$(field inventory_dump)
PORT=$(field daemon_port); PORT=${PORT:-8779}
WORK=$(field work_dir);    WORK=${WORK:-build}
DB=$(field database);      DB=${DB:-eqdb.sqlite}
GAME=$(field game);        GAME=${GAME:-unknown}
BUNDLE=$(field out);       BUNDLE=${BUNDLE:-eqdb-bundle.json}
GAMEDIR=$(field game_dir)
# Repo-relative unless the config gives an absolute path, because the asset is
# committed here rather than kept beside the client like everything else above.
PATCHES=$(field patches);  PATCHES=${PATCHES:-assets/patches.json}
case "$PATCHES" in /*) ;; *) PATCHES="$(cd "$(dirname "$0")/.." && pwd)/$PATCHES" ;; esac
# The parser is a separate project. Take it from the config, then PATH, then
# the sibling checkout the path dependency already assumes is there.
PARSER=$(field parser)
[ -n "$PARSER" ] || PARSER=$(command -v norrlogd 2>/dev/null || true)
[ -n "$PARSER" ] || PARSER="$(cd "$(dirname "$0")/../.." && pwd)/eqlparser/target/release/norrlogd"

mkdir -p "$WORK"
here=$(cd "$(dirname "$0")/.." && pwd)
export_bin="$here/target/release/eqdb-export"
ingest_bin="$here/target/release/eqdb-ingest"
[ -x "$export_bin" ] || export_bin="$here/target/debug/eqdb-export"
[ -x "$ingest_bin" ] || ingest_bin="$here/target/debug/eqdb-ingest"

# One log, start to finish: parse it, interview the daemon, then read it
# again for what the parser does not model. Called once per configured
# log, because a contributor may play more than one game and the two do
# not share a loot table.
parse_one_log() {
    log=$1; game=$2; tag=$3; gamedir=$4; klass=$5
    echo "==> parsing $(basename "$log") as $game"
    # A log is from one game. If it was ever parsed under a different tag, its
    # old rows are still in the history — the parser keys on game as well as
    # source, so a re-tag adds rather than replaces. Clear them before the
    # daemon opens the database, or the export carries both.
    HIST=$(field history); HIST=${HIST:-$HOME/.config/norrlog/history.db}
    python3 "$here/tools/forget-mistagged.py" "$HIST" "$log" "$game" || true
        # The daemon parses on start, then follows. It is stopped once the API has
        # been read: this is a snapshot, not a live feed.
        [ -x "$PARSER" ] || { echo "refresh: no norrlogd at $PARSER" >&2; exit 1; }
        # Refuse to start if something already answers on the port. The poll below
        # cannot tell our daemon from a stranger's, so a leftover parser — or the
        # live session on a neighbouring port that got configured here by mistake —
        # would be quietly interviewed instead. That happened: a stale daemon
        # running a previous build served the API while the new one failed to bind,
        # and the export came back missing a field the new build had just added,
        # with nothing anywhere saying why.
        if curl -sf "http://127.0.0.1:$PORT/api/tradeskills" -o /dev/null 2>/dev/null; then
            echo "refresh: something is already serving port $PORT." >&2
            echo "  That is either a leftover parse or your live session. Stop it," >&2
            echo "  or set daemon_port in the config to a port nothing is using." >&2
            exit 1
        fi
        # --game per log, explicitly. The daemon can infer it from the install
        # path, but the install path here is whatever the config named once —
        # so every log got tagged with the same game, and a Firiona Vie kobold
        # was filed as a Legends creature. The config knows which game each log
        # is; saying so beats letting a shared path guess.
        #
        # gamedir is per log too, for the same reason: it is where spells_us.txt
        # is read from, and the two games do not share one.
        if [ -n "$gamedir" ]; then
            "$PARSER" --log "$log" --game "$game" --game-dir "$gamedir" \
                --port "$PORT" >/dev/null 2>&1 &
        else
            "$PARSER" --log "$log" --game "$game" --port "$PORT" >/dev/null 2>&1 &
        fi
        daemon=$!
        trap 'kill -INT "$daemon" 2>/dev/null || true' EXIT INT TERM
        tries=0
        while ! curl -sf "http://127.0.0.1:$PORT/api/tradeskills" -o /dev/null 2>/dev/null; do
            tries=$((tries + 1))
            [ "$tries" -gt 120 ] && { echo "refresh: daemon never came up" >&2; exit 1; }
            sleep 2
        done

        echo "==> fetching what only the daemon has"
        # The game, again, explicitly. These four endpoints are the only
        # inputs to a bundle that carry no tag of their own, so fetch-parsed
        # stamps them on the way out and refuses to run without being told
        # which game to stamp -- the check that cost 95 quests to learn.
        # Passing the log's own game rather than the config's top-level one,
        # for the same reason every other step here does.
        "$here/tools/fetch-parsed.sh" "$PORT" "$WORK" "$game"

        # Stop it, and *wait* for the port to come back. A clean stop finishes the
        # work in flight and can take a few seconds on a large log, so returning
        # the moment the signal is sent leaves a daemon behind — which the guard
        # above then trips over on the next run, or worse, which the next run
        # silently interviews instead of its own.
        kill -INT "$daemon" 2>/dev/null || true
        trap - EXIT INT TERM
        waited=0
        while curl -sf "http://127.0.0.1:$PORT/api/tradeskills" -o /dev/null 2>/dev/null; do
            waited=$((waited + 1))
            # SIGINT asks it to finish and save. Observed not to be enough on a
            # daemon that has moved on to following the log, so escalate rather
            # than wait forever — the history was already flushed after the
            # backlog parse, which is the part worth being careful about.
            if [ "$waited" -eq 15 ]; then
                kill -TERM "$daemon" 2>/dev/null || true
            fi
            if [ "$waited" -gt 40 ]; then
                echo "refresh: parser still holding port $PORT; kill $daemon by hand" >&2
                exit 1
            fi
            sleep 1
        done

        echo "==> reading the player roster from /who"
        python3 "$here/tools/import-players.py" "$log" --game "$game" \
            -o "$WORK/players.$tag.json"

        echo "==> reading faction, considers and the AA listing from the log"
        python3 "$here/tools/import-faction.py"  "$log" --game "$game" -o "$WORK/faction.$tag.json"
        python3 "$here/tools/import-consider.py" "$log" --game "$game" -o "$WORK/consider.$tag.json"
        # The class normally comes from the /say AA: marker beside each
        # listing in the log, so one log can carry sixteen of them. A log
        # recorded before that convention -- or with the marker forgotten,
        # which is the usual way -- says nothing, and the whole listing lands
        # with no class on it. That is not a small loss: a necromancer dump
        # read this way proved 247 abilities buyable by nobody in particular.
        # So a log may name its class in the config, and a marker in the log
        # still wins over it.
        if [ -n "$klass" ]; then
            python3 "$here/tools/import-aa-dump.py"  "$log" --game "$game" \
                --class "$klass" -o "$WORK/aa-dump.$tag.json"
        else
            python3 "$here/tools/import-aa-dump.py"  "$log" --game "$game" \
                -o "$WORK/aa-dump.$tag.json"
        fi
}

# Each configured log in turn, into one shared history database. The parser
# keys its rows per source log and per game, so a second log adds to the
# history rather than replacing it.
LOGS=$(python3 - "$CONFIG" <<'EOF'
import json, os, sys
c = json.load(open(sys.argv[1]))
rows = c.get("logs") or ([{"path": c["log"], "game": c.get("game", "unknown")}]
                         if c.get("log") else [])
for i, r in enumerate(rows):
    path = r["path"] if isinstance(r, dict) else r
    game = (r.get("game") if isinstance(r, dict) else None) or c.get("game", "unknown")
    tag = os.path.basename(path)[:-4] if path.endswith(".txt") else f"log{i}"
    gdir = (r.get("game_dir") if isinstance(r, dict) else None) or c.get("game_dir", "")
    klass = (r.get("class") if isinstance(r, dict) else None) or c.get("class", "")
    print(f"{path}\t{game}\t{tag}\t{gdir}\t{klass}")
EOF
)
TAGS=""
if [ -n "$LOGS" ]; then
    OLDIFS=$IFS
    IFS='
'
    for row in $LOGS; do
        IFS=$(printf '\t') read -r lpath lgame ltag lgamedir lclass <<ROW
$row
ROW
        IFS='
'
        [ -f "$lpath" ] || { echo "refresh: no log at $lpath" >&2; continue; }
        parse_one_log "$lpath" "$lgame" "$ltag" "$lgamedir" "$lclass"
        TAGS="$TAGS $ltag"
    done
    IFS=$OLDIFS

    # One file per kind again. Each importer aggregates within a log; this
    # concatenates across them, which is safe because every row already
    # carries the game it belongs to — stamped per log, so a Firiona Vie
    # faction hit cannot be filed as a Legends one.
    echo "==> merging what the logs gave up"
    for kind in players faction consider aa-dump; do
        python3 "$here/tools/merge-imports.py" --out "$WORK/$kind.json" \
            $(for t in $TAGS; do printf '%s ' "$WORK/$kind.$t.json"; done)
    done
fi

ACHIEVEMENTS=$(field achievement_dump)
if [ -n "$ACHIEVEMENTS" ] && [ -f "$ACHIEVEMENTS" ]; then
    echo "==> reading the achievement window"
    python3 "$here/tools/import-achievements.py" "$ACHIEVEMENTS" --game "$GAME" \
        -o "$WORK/achievements.json"
fi

# Item ids, from every inventory-shaped dump the config names.
#
# `inventory_dump` was one path stamped with the config's own game, which is
# the same mistake the logs had before they carried a game each: a contributor
# with characters in both games could describe only one of them, and the
# EverQuest side sat at zero item ids while a dump of 1,381 of them existed.
# `inventory_dumps` is a list of {path, game}, and a guild bank is the same
# five columns as a bag so it goes in the list too.
DUMPS=$(python3 - "$CONFIG" <<'EOF'
import json, os, sys
c = json.load(open(sys.argv[1]))
rows = c.get("inventory_dumps") or ([c["inventory_dump"]] if c.get("inventory_dump") else [])
for i, r in enumerate(rows):
    path = r["path"] if isinstance(r, dict) else r
    game = (r.get("game") if isinstance(r, dict) else None) or c.get("game", "unknown")
    tag = os.path.basename(path)[:-4] if path.endswith(".txt") else f"dump{i}"
    print(f"{path}\t{game}\t{tag}")
EOF
)
INV_PARTS=""
if [ -n "$DUMPS" ]; then
    echo "==> reading item ids from inventory dumps"
    while IFS=$(printf '\t') read -r path game tag; do
        [ -n "$path" ] && [ -f "$path" ] || continue
        python3 "$here/tools/import-inventory.py" "$path" --game "$game" \
            -o "$WORK/inventory.$tag.json"
        INV_PARTS="$INV_PARTS $WORK/inventory.$tag.json"
    done <<EOF
$DUMPS
EOF
fi

# What the norrlog collector read off the wire: items, recipes and tasks the
# game itself sent. Its store is local and read in place -- there is no
# endpoint and nothing is uploaded. Item ids join the inventory dumps' (an item
# the game sent is an item met); the game's recipes and tasks are added to the
# configured book and quests file, and the export reads those copies instead.
# Last run's copies go first, so a missing store or another game's config
# cannot leave stale ones behind for the export to pick up.
COLLECTED=$(field collector_store)
COLLECTED=${COLLECTED:-$HOME/.local/share/norrlog-collector/collected.sqlite}
rm -f "$WORK/collected-inventory.json" "$WORK/recipes.json" "$WORK/quests.json" \
    "$WORK/collected-labels.json"
if [ -f "$COLLECTED" ]; then
    echo "==> folding in what the collector read off the wire"
    python3 "$here/tools/import-collected.py" --store "$COLLECTED" --game "$GAME" \
        --game-dir "$GAMEDIR" --book "$(field recipes)" --quests "$(field quests)" \
        --db "$DB" --out-dir "$WORK"
    [ -f "$WORK/collected-inventory.json" ] && \
        INV_PARTS="$INV_PARTS $WORK/collected-inventory.json"
fi
COLLECTED_RECIPES=""; COLLECTED_QUESTS=""
[ -f "$WORK/recipes.json" ] && COLLECTED_RECIPES="$WORK/recipes.json"
[ -f "$WORK/quests.json" ] && COLLECTED_QUESTS="$WORK/quests.json"
# Where NPCs stand, from the spawn lists the collector reads at zone-in. Passed
# as --labels, which replaces the config's: the eqmaps labels it once named
# are Legends' and the export drops them anyway.
COLLECTED_LABELS=""
[ -f "$WORK/collected-labels.json" ] && COLLECTED_LABELS="$WORK/collected-labels.json"

if [ -n "$INV_PARTS" ]; then
    # shellcheck disable=SC2086
    python3 "$here/tools/merge-imports.py" -o "$WORK/inventory.json" $INV_PARTS
fi

# Map markers, from the eqmaps label store. That project owns the walking and
# the map geometry; this reads the observations it wrote down and carries them
# in the bundle like any other. The SVGs come across as assets in the same
# step, since a marker with no picture under it is not much use.
# Map markers and zone maps are eqmaps' work, and eqmaps reads the Legends
# client. They belong to eqldb; this pipeline no longer looks for them.

# The game's own files: the spell database, the icon sheets that go with it,
# and the achievement and faction tables. Not part of the bundle — they ship
# with the client, are identical on every installation, and there is nobody to
# attribute them to — so they bypass it entirely and load on their own.
#
# This step went missing when the map section above was cut, and took the
# spell reload with it: `SPELL_GAMES` was referenced at the ingest below and
# never assigned, so the loop ran zero times and a refresh quietly stopped
# updating spells, achievements and factions altogether. It is unconditional
# now rather than accumulated in a loop variable, because there is one game
# and one client directory to read it from.
if [ -n "$GAMEDIR" ] && [ -f "$GAMEDIR/spells_us.txt" ]; then
    echo "==> reading the spell database"
    python3 "$here/tools/import-spells.py" "$GAMEDIR" --game "$GAME" \
        -o "$WORK/spells.json"

    if [ -d "$GAMEDIR/uifiles" ]; then
        echo "==> extracting the spell icon sheets"
        python3 "$here/tools/extract-spell-icons.py" "$GAMEDIR" \
            -o "$here/assets/spells"
        echo "==> extracting the item icon sheets"
        python3 "$here/tools/extract-item-icons.py" "$GAMEDIR" \
            -o "$here/assets/items"
    fi

    # The client's own achievement and faction tables. Not the same thing as
    # the two importers further up: those read what one character has done and
    # which factions one log saw move, which is progress. These read what the
    # game defines, which is a fact about the game and does not depend on
    # anybody having played.
    if [ -d "$GAMEDIR/Resources/Achievements" ]; then
        echo "==> reading the client's achievement tables"
        python3 "$here/tools/import-achievements-client.py" \
            --resources "$GAMEDIR/Resources" --game "$GAME" \
            -o "$WORK/achievements-client.json"
    fi
    if [ -d "$GAMEDIR/Resources/Faction" ] && [ -f "$GAMEDIR/dbstr_us.txt" ]; then
        echo "==> reading the client's faction tables"
        python3 "$here/tools/import-faction-client.py" \
            --resources "$GAMEDIR/Resources" --dbstr "$GAMEDIR/dbstr_us.txt" \
            --game "$GAME" -o "$WORK/faction-client.json"
    fi
elif [ -n "$GAMEDIR" ]; then
    echo "refresh: no spells_us.txt under $GAMEDIR; skipping the client's own files" >&2
fi

# Which expansion every zone belongs to, from the client: its expansion list
# (dbstr_us.txt) and zone table (ZoneNames.txt), added to eqrng's catalogue in
# assets/expansions.json, which stops at the zones and expansions eqrng knew.
CLIENT_EXPANSIONS=""
rm -f "$WORK/expansions.json"
EXP_BASE=$(field expansions); EXP_BASE=${EXP_BASE:-assets/expansions.json}
if [ -n "$GAMEDIR" ] && [ -f "$EXP_BASE" ]; then
    echo "==> reading the client's expansions and zones"
    python3 "$here/tools/import-expansions-client.py" "$GAMEDIR" --base "$EXP_BASE" \
        -o "$WORK/expansions.json"
    [ -f "$WORK/expansions.json" ] && CLIENT_EXPANSIONS="$WORK/expansions.json"
fi

echo "==> exporting"
"$export_bin" --config "$CONFIG" \
    ${COLLECTED_RECIPES:+--recipes "$COLLECTED_RECIPES"} \
    ${COLLECTED_QUESTS:+--quests "$COLLECTED_QUESTS"} \
    ${COLLECTED_LABELS:+--labels "$COLLECTED_LABELS"} \
    ${CLIENT_EXPANSIONS:+--expansions "$CLIENT_EXPANSIONS"}

echo "==> ingesting"
"$ingest_bin" "$BUNDLE" --db "$DB"
# Each of these replaces its table wholesale, so a run that did not read the
# client leaves the last one's rows alone rather than clearing them.
[ -s "$WORK/spells.json" ] && "$ingest_bin" --spells "$WORK/spells.json" --db "$DB"
[ -s "$WORK/achievements-client.json" ] && \
    "$ingest_bin" --achievements "$WORK/achievements-client.json" --db "$DB"
[ -s "$WORK/faction-client.json" ] && \
    "$ingest_bin" --factions "$WORK/faction-client.json" --db "$DB"

# What each patch changed, from the committed asset rather than from the
# client. Unconditional and last: the asset is in the repository, so every
# rebuild gets the whole history back, and it has to land *after* --spells
# because that replaces the spell table a patch row's links point into.
#
# Nothing here computes a diff. That is patch-day work for a person at a
# terminal — tools/snapshot-client.py before the patch, tools/diff-client.py
# and tools/import-patches.py after it — because it needs two snapshots and
# a judgement about which two. This step only loads what that already wrote
# down. See the tools' own headers.
if [ -s "$PATCHES" ]; then
    echo "==> loading the patch history"
    "$ingest_bin" --patches "$PATCHES" --db "$DB"
fi

# Which expansion each recipe arrived in, from eqtraders' per-expansion recipe
# lists (tools/import-recipe-expansions.py writes it from the collector VM's
# cache; the asset is committed). Reference, so it replaces what was there.
if [ -s "$here/assets/recipe-expansions.json" ]; then
    echo "==> loading recipe expansions"
    "$ingest_bin" --recipe-expansions "$here/assets/recipe-expansions.json" --db "$DB"
fi

