#!/usr/bin/env bash
# Build eqdb and put it on the server.
#
# The binary is built here rather than there, because building needs the
# norrlog checkout (../eqlparser) next door and the server has no reason to hold a Rust
# toolchain. That makes the link against libc the thing to get right: this
# box runs a newer glibc than any server distro ships, so a dynamic binary
# built here will not start there. DEPLOY_STATIC=1 links against musl
# instead and the question goes away.
#
# Usage:
#   deploy/deploy.sh            build, upload, restart
#   deploy/deploy.sh --data     also upload the database and assets
#   deploy/deploy.sh --dry-run  say what would happen
set -euo pipefail

cd "$(dirname "$0")/.."

[ -f deploy/deploy.env ] || {
	echo "deploy/deploy.env missing — copy deploy.env.example and edit it" >&2
	exit 1
}
# shellcheck disable=SC1091
. deploy/deploy.env

: "${DEPLOY_HOST:?set DEPLOY_HOST in deploy/deploy.env}"
: "${DEPLOY_DIR:=/srv/eqdb}"
: "${DEPLOY_PORT:=8778}"
: "${EQDB_SECTIONS:=}"
: "${DEPLOY_STATIC:=1}"

data=0
dry=""
for a in "$@"; do
	case "$a" in
	--data) data=1 ;;
	--dry-run) dry="--dry-run" ;;
	*)
		echo "unknown argument: $a" >&2
		exit 1
		;;
	esac
done

# ------------------------------------------------------------------- build

if [ "$DEPLOY_STATIC" = 1 ]; then
	target=x86_64-unknown-linux-musl
	command -v musl-gcc >/dev/null || {
		echo "musl-gcc not found. Install it (Arch: sudo pacman -S musl)," >&2
		echo "or set DEPLOY_STATIC=0 if the server runs this same distro." >&2
		exit 1
	}
	rustup target list --installed | grep -qx "$target" ||
		rustup target add "$target"
	echo "==> building static ($target)"
	cargo build --release --target "$target" -p eqdb-web
	bin="target/$target/release/eqdb-web"
else
	echo "==> building dynamic (glibc $(ldd --version | head -1 | grep -o '[0-9.]*$'))"
	cargo build --release -p eqdb-web
	bin="target/release/eqdb-web"
fi

# Worth knowing before the upload rather than after the restart fails.
#
# ldd says one of two things about a static binary depending on which it is —
# "statically linked" for a static-pie, "not a dynamic executable" otherwise —
# and the first version of this check only knew the second, so it warned about
# every successful build.
if [ "$DEPLOY_STATIC" = 1 ]; then
	links=$(ldd "$bin" 2>&1 || true)
	case "$links" in
	*"statically linked"* | *"not a dynamic executable"*) ;;
	*)
		echo "warning: $bin still has dynamic links:" >&2
		echo "$links" | sed 's/^/  /' >&2
		;;
	esac
fi
echo "    $bin ($(du -h "$bin" | cut -f1))"

# ------------------------------------------------------------------ unit

unit=$(mktemp)
trap 'rm -f "$unit"' EXIT
sed -e "s|@DIR@|$DEPLOY_DIR|g" \
	-e "s|@PORT@|$DEPLOY_PORT|g" \
	-e "s|@SECTIONS@|$EQDB_SECTIONS|g" \
	deploy/eqdb.service >"$unit"

# ----------------------------------------------------------------- upload

# bin/ and data/ rather than everything in one directory, because that is
# how eqrng.com is already laid out on this box and a second convention
# would be a thing to remember for no gain.
echo "==> $DEPLOY_HOST:$DEPLOY_DIR"
# On a dry run too. rsync --dry-run still has to chdir into the destination,
# so skipping this made the dry run fail on exactly the deploy it is most
# worth running before — the first one. Empty directories are harmless.
ssh "$DEPLOY_HOST" \
	"mkdir -p $DEPLOY_DIR/bin $DEPLOY_DIR/data $DEPLOY_DIR/assets ~/.config/systemd/user"

rsync -avz --progress $dry "$bin" "$DEPLOY_HOST:$DEPLOY_DIR/bin/eqdb-web.new"
rsync -avz $dry "$unit" "$DEPLOY_HOST:.config/systemd/user/eqdb.service"
# A copy beside the site, the way eqrng.com keeps its units, so what is
# running can be read without going into ~/.config.
rsync -avz $dry "$unit" "$DEPLOY_HOST:$DEPLOY_DIR/eqdb.service"

# The files that need a root step to install. This repository is not checked
# out on the droplet, so they travel with the deploy rather than being pasted
# through a terminal.
rsync -avz $dry deploy/Caddyfile.snippet "$DEPLOY_HOST:$DEPLOY_DIR/"
rsync -avz $dry deploy/fail2ban/ "$DEPLOY_HOST:$DEPLOY_DIR/fail2ban/"

if [ "$data" = 1 ]; then
	# Only the assets a released section actually reads. Zone maps are
	# eqmaps' live-client output, exported by tools/import-zone-maps.py.
	echo "==> data (database and assets)"

	# The item catalogue carries who submitted each row and who verified
	# it -- 51 and 29 real handles from the community catalogue it was
	# built from, whose origin was given on the condition that it not be
	# made public. Nothing here serves those columns and the database is
	# not reachable over HTTP, but the deployed copy sits on a public
	# server's disk, and "unserved" is a weaker promise than "not there":
	# a backup, a support session, or one `file_server` line in the
	# Caddyfile would each turn it into a published file without anybody
	# revisiting this decision.
	#
	# So the local database keeps the attribution, because a number is
	# worth more when it can say who established it, and the deployed one
	# does not. Stripped from a copy rather than in place, so the working
	# database is never the thing being edited; VACUUM because blanking a
	# column leaves the old bytes in the file's free pages, and a strip
	# that leaves the strings recoverable is not a strip.
	strip_db=$(mktemp -t eqdb-deploy-XXXXXX.sqlite)
	trap 'rm -f "$strip_db"' EXIT
	echo "    stripping catalogue attribution from the shipped copy"
	# Through SQLite, not cp: the database is in WAL mode, and while anything
	# holds it open (a local eqdb-web) recent writes -- a quest published a
	# minute ago -- sit in eqdb.sqlite-wal, which cp would leave behind.
	sqlite3 eqdb.sqlite ".backup '$strip_db'"
	sqlite3 "$strip_db" \
		"PRAGMA journal_mode=DELETE;
		 UPDATE item_catalogue SET submitter='', verified_by='', source='';
		 VACUUM;"
	left=$(sqlite3 "$strip_db" \
		"SELECT COUNT(*) FROM item_catalogue
		  WHERE submitter <> '' OR verified_by <> '' OR source <> '';")
	[ "$left" = 0 ] || {
		echo "strip left $left row(s) attributed; not shipping" >&2
		exit 1
	}
	rsync -avz --progress $dry "$strip_db" "$DEPLOY_HOST:$DEPLOY_DIR/data/eqdb.sqlite.new"
	rsync -avz --progress --delete $dry assets/spells/ "$DEPLOY_HOST:$DEPLOY_DIR/assets/spells/"
	rsync -avz --progress --delete $dry assets/items/ "$DEPLOY_HOST:$DEPLOY_DIR/assets/items/"
	if [ -d assets/maps ]; then
		rsync -avz --delete $dry assets/maps/ "$DEPLOY_HOST:$DEPLOY_DIR/assets/maps/"
	fi
	# The renders of what each patch added to the art, written by
	# tools/render-patch-media.py and looked for by the patch page.
	if [ -d assets/patch-media ]; then
		rsync -avz --delete $dry assets/patch-media/ "$DEPLOY_HOST:$DEPLOY_DIR/assets/patch-media/"
	fi
fi

[ -n "$dry" ] && {
	echo "==> dry run, nothing restarted"
	exit 0
}

# ---------------------------------------------------------------- restart
#
# The binary and the database move into place in one step each, after both
# have finished uploading. A half-uploaded binary is never the one systemd
# is asked to start.

ssh "$DEPLOY_HOST" bash -euo pipefail <<EOF
cd $DEPLOY_DIR
chmod +x bin/eqdb-web.new
mv -f bin/eqdb-web.new bin/eqdb-web

# A replaced database is stopped for, and its sidecars go with it.
#
# SQLite keeps -wal and -shm beside the file, and they belong to *that*
# file: the running site had the old one open with 11 MB of WAL against it.
# Moving a different database into place underneath leaves those two behind
# describing a database that is no longer there, and leaves the live process
# holding an inode nothing on disk points at any more. SQLite does check the
# WAL's salt against the header and would most likely discard it, but "most
# likely" is not the standard for the file every page is served from.
#
# So the swap happens with nothing holding it open, and the sidecars are
# removed rather than inherited. The binary above does not need this — a
# restart re-execs it either way.
if [ -f data/eqdb.sqlite.new ]; then
        systemctl --user stop eqdb.service 2>/dev/null || true
        mv -f data/eqdb.sqlite.new data/eqdb.sqlite
        rm -f data/eqdb.sqlite-wal data/eqdb.sqlite-shm
fi
# Already on for this user, but a rebuilt box would not have it and the
# service would then die with the ssh session rather than at deploy time.
loginctl enable-linger "\$USER" >/dev/null 2>&1 || true
systemctl --user daemon-reload
systemctl --user enable eqdb.service >/dev/null
systemctl --user restart eqdb.service
EOF

# It either answers or it does not, and finding out here beats finding out
# from the blog.
echo "==> waiting for it to answer"
for _ in $(seq 30); do
	if ssh "$DEPLOY_HOST" "curl -sf -o /dev/null http://127.0.0.1:$DEPLOY_PORT/"; then
		echo "    up"
		ssh "$DEPLOY_HOST" "systemctl --user --no-pager status eqdb.service | head -4"
		exit 0
	fi
	sleep 1
done

echo "it did not answer in 30s — last lines of its log:" >&2
ssh "$DEPLOY_HOST" "journalctl --user -u eqdb.service -n 30 --no-pager" >&2
exit 1
