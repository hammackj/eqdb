#!/bin/sh
# Pull the parts of a parse that never reach the history database.
#
# Tradeskill combines and Plane of Sky progress are computed in the daemon's
# memory and served over its API; nothing writes them to disk. So they are
# fetched from a running norrlogd rather than read from history.db like
# everything else eqdb-export handles.
#
# Start the daemon over the log you want first:
#
#   norrlogd --log …/eqlog_Character_server.txt --game-dir … --port 8779
#
# then:
#
#   tools/fetch-parsed.sh 8779 out/ everquest
#   eqdb-export --contributor you --tradeskills out/tradeskills.json --sky out/sky.json …
#
# # Why the game is an argument
#
# None of these endpoints say which game they describe. The daemon knows --
# it was started over one log, and that log belongs to one game -- but the
# JSON it serves carries no tag, and every other input eqdb reads does.
#
# That gap cost 95 quests. A sky report fetched from a Legends daemon sat in
# an EverQuest build directory for a week; nothing regenerates it, so every
# export since carried the Plane of Sky tests into an EverQuest-tagged
# bundle, where being in that bundle was the only claim about which game they
# came from. The export could not tell, and neither could anybody reading the
# file. So the game is written in while it is still known.
#
# Everything here is a plain GET against localhost; the daemon is read-only
# over its own parse and this changes nothing.
set -eu

PORT="${1:-8777}"
OUT="${2:-.}"
GAME="${3:-}"
BASE="http://127.0.0.1:${PORT}"

[ -n "$GAME" ] || {
    echo "usage: $0 PORT OUT_DIR GAME   (GAME is everquest or everquest-legends)" >&2
    echo "  The daemon does not say which game it parsed and the files it" >&2
    echo "  serves carry no tag, so it has to be stated here. See above." >&2
    exit 2
}

mkdir -p "$OUT"

for endpoint in tradeskills sky quests tasks; do
    if curl -sf "${BASE}/api/${endpoint}" -o "${OUT}/${endpoint}.json"; then
        # Stamped into the document, so the file answers for itself wherever
        # it ends up and however long it sits there unregenerated.
        python3 -c 'import json,sys
path, game = sys.argv[1], sys.argv[2]
doc = json.load(open(path))
if isinstance(doc, dict):
    doc["game"] = game
    json.dump(doc, open(path, "w"))' "${OUT}/${endpoint}.json" "$GAME"
        bytes=$(wc -c < "${OUT}/${endpoint}.json")
        echo "  ${endpoint}.json  ${bytes} bytes  (${GAME})"
    else
        # A daemon that has not parsed a Sky log has no Sky data, which is not
        # an error worth stopping an export for.
        echo "  ${endpoint}: unavailable at ${BASE}" >&2
    fi
done
