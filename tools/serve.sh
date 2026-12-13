#!/usr/bin/env bash
# Run the site locally, always on the same port.
#
# Always 8778, and always exactly one of them. The port kept moving during
# development for a silly reason worth writing down: stopping the old server
# with `pkill -f "127.0.0.1:8778"` matches the shell running that very
# command, because the port is in its command line. The shell died, the
# server did not, the port stayed busy, and the next attempt moved to 8779.
#
# `pkill -x eqdb-web` matches the process *name* and cannot match the shell,
# so it stops the server and nothing else.
#
# Usage:
#   tools/serve.sh                     everything unlocked, eqdb.sqlite
#   tools/serve.sh spells              only the spells section, as deployed
#   EQDB_SHOW_UNPUBLISHED=0 tools/serve.sh    only released quests, as deployed
#   EQDB_DB=other.sqlite tools/serve.sh
set -euo pipefail

cd "$(dirname "$0")/.."

PORT="${EQDB_PORT:-8778}"
DB="${EQDB_DB:-eqdb.sqlite}"
SECTIONS="${1:-}"

[ -f "$DB" ] || { echo "no database at $DB" >&2; exit 1; }

# Only ever one. Exact name match, for the reason above.
if pkill -x eqdb-web 2>/dev/null; then
    echo "stopped the previous server"
    # Give it a moment to let go of the port, or the new one fails to bind
    # and the whole point of a fixed port is lost.
    for _ in $(seq 20); do
        pgrep -x eqdb-web >/dev/null || break
        sleep 0.1
    done
fi

cargo build --release --quiet

if [ -n "$SECTIONS" ]; then
    echo "sections: $SECTIONS"
    export EQDB_SECTIONS="$SECTIONS"
else
    echo "sections: all (nothing held back)"
fi

# A dev server shows quests that have not been released yet; production
# never sets this. Pass EQDB_SHOW_UNPUBLISHED=0 to see what the site will
# actually look like once deployed.
export EQDB_SHOW_UNPUBLISHED="${EQDB_SHOW_UNPUBLISHED:-1}"

nohup ./target/release/eqdb-web --db "$DB" --listen "127.0.0.1:$PORT" \
    > /tmp/eqdb-web.log 2>&1 &

for _ in $(seq 40); do
    if curl -sf -o /dev/null "http://127.0.0.1:$PORT/"; then
        echo "http://127.0.0.1:$PORT/   (log: /tmp/eqdb-web.log)"
        exit 0
    fi
    sleep 0.25
done

echo "it did not answer in 10s:" >&2
tail -20 /tmp/eqdb-web.log >&2
exit 1
