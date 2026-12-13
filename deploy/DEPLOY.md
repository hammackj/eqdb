# Deploying eqdb

The site is one Rust binary with SQLite compiled into it. There is no
database server, no Node, no Python, and no template or asset directory the
binary cannot start without. Deploying is: copy a binary, copy a database,
restart a unit.

## What the server needs

| | |
|---|---|
| CPU / RAM | 1 vCPU, 1 GB. It serves read-only SQLite and rendered HTML. |
| Disk | ~135 MB — 107 MB database, 20 MB spell icons, 5 MB binary. |
| Packages | none |
| Process manager | systemd, a `--user` unit |
| Front | Caddy, reverse-proxying to `127.0.0.1:$DEPLOY_PORT` |
| Ports | 80 and 443 inbound. The binary binds localhost only. |

## The libc problem, and why the build is static

The binary is built on the development box, because building needs the
norrlog checkout (`../eqlparser`) beside this one and the server has no reason to hold a
Rust toolchain.

That makes libc the thing to get right. The development box runs glibc 2.44;
Debian 12 ships 2.36 and Ubuntu 24.04 ships 2.39. A dynamically linked binary
built here **will not start** on either — it fails at exec with a version
error, before any of its own code runs.

So `DEPLOY_STATIC=1` (the default) links against musl and the question goes
away. It needs one package that is not installed by default:

```sh
sudo pacman -S musl          # Arch/CachyOS
```

`rusqlite` with `bundled` is the only C in the tree, so nothing else should
need a cross toolchain. If the server happens to run the same distro as this
box, set `DEPLOY_STATIC=0` and skip musl entirely.

## One-time setup on the droplet

Three things need root, and only once. The blog deploys by dropping static
files into a directory Caddy serves; eqdb is a process, which needs more.

```sh
sudo mkdir -p /srv/eqdb && sudo chown deploy:deploy /srv/eqdb
sudo loginctl enable-linger deploy    # or the service dies with the ssh session
```

and the Caddy block in step 5 below.

`enable-linger` is the one worth not forgetting. `deploy.sh` attempts it with
`|| true`, so a missing linger does not fail the deploy — it fails later,
quietly, the next time nobody is logged in.

## First deploy

1. Install musl (above), and confirm the target exists:

   ```sh
   rustup target add x86_64-unknown-linux-musl
   ```

2. Write the config:

   ```sh
   cp deploy/deploy.env.example deploy/deploy.env
   $EDITOR deploy/deploy.env      # DEPLOY_HOST at minimum
   ```

3. See what it would do, without touching anything:

   ```sh
   deploy/deploy.sh --dry-run --data
   ```

4. Go, with the database and icons:

   ```sh
   deploy/deploy.sh --data
   ```

5. On the server, add `deploy/Caddyfile.snippet` to `/etc/caddy/Caddyfile`
   beside the hammackj.com block, and `sudo systemctl reload caddy`. Caddy
   gets the certificate itself; the hostname is already pointed here.

## After that

```sh
deploy/deploy.sh              # code only — a few MB
deploy/deploy.sh --data       # after a refresh.sh run rebuilds the database
```

`--data` sends 107 MB of database, but `rsync -z` compresses it in transit
(the file gzips to about 18 MB) and only changed blocks go after the first
push.

## What is released

`EQDB_SECTIONS` in `deploy/deploy.env` names the open sections, comma
separated. Anything unnamed is held back: no nav entry, no list page, and no
detail pages either — a locked section is not reachable by URL, it answers
with a page saying it is built but not released.

Unset means everything is open, which is what a local run wants.

Changing it is a redeploy of the unit file, which `deploy.sh` does every run:

```sh
EQDB_SECTIONS=spells          # what ships today
EQDB_SECTIONS=spells,aa       # when the AA data is ready
EQDB_SECTIONS=                # everything
```

The `game:` prefix this variable used to accept is still parsed, so an
existing `deploy.env` keeps working — the game half is simply discarded.
There is one game here and naming it says nothing:

```
EQDB_SECTIONS=everquest:spells    # still understood
EQDB_SECTIONS=spells              # and means the same thing
```

One section is worth calling out because it gates more than its own page.
`patches` opens `/patches` and every `/patch/<date>`, and it also opens the
**History** table on a spell page — what patches did to that spell is patch
data wherever it is shown, and every date in it links to a patch page. Held
back, the table is not rendered rather than rendered with dead links.

The startup log prints what was understood. Read it after every deploy, so a
typo shows up as a section missing from the summary rather than as a page that
404s in production:

```
[eqdb-web] released: spells
```

## The first open after the game column went

`eqdb-web` and `eqdb-ingest` both migrate the database when they open it, and
this release has one migration that rewrites every table: the `game` column is
retired. It runs once, takes a second or two, and is idempotent — a run
interrupted half way finishes on the next open rather than leaving rows
stranded.

**Back the database up first anyway.** It is a table rewrite, and `cp
eqdb.sqlite eqdb.sqlite.backup-$(date +%Y%m%d)` costs nothing next to
re-ingesting everything.

Rows belonging to another game are left behind rather than carried across —
with the column gone there would be nothing left to tell them apart — and the
count is printed if there are any:

```
[eqdb] retired the game column: N row(s) belonging to another game were left
behind rather than reclassified
```

Silence means every row was this game's, which is the expected case.

Two other things change with it. Bundles are now **version 2**: a bundle names
its game once, in its header, instead of tagging every row. A version 1 bundle
still parses but names no game, so ingest refuses it — re-export with a current
`eqdb-export` rather than assuming. And the spell icon sheets lost their game
directory: `assets/spells/<game>/spells/NN.png` is now
`assets/spells/spells/NN.png`. Re-run `tools/extract-spell-icons.py`, or move
the directory up a level.

## The content security policy

eqdb-web sends its own `Content-Security-Policy` on every HTML response,
naming each inline script by sha256. Caddy keeps sending the rest — HSTS,
nosniff, referrer-policy, `X-Frame-Options` — and keeps its own CSP under
`/embed/*` naming the blog hostnames.

**The two do not fight, and that is deliberate.** Two CSP headers are both
enforced and a browser takes the intersection, so the app's policy contains no
`frame-ancestors` at all: framing is the proxy's to decide, and a directive
here would silently override the embed exception. If you ever add one to the
app, the spell cards stop rendering on hammackj.com and nothing logs it.

The startup line says how many scripts were hashed:

```
[eqdb-web] csp: 5 script hash(es)
```

If a script is ever added without being listed in `views::INLINE_SCRIPTS`, it
stops running in browsers and nothing on the server notices. There is a test
for exactly that — `the_policy_names_every_inline_script`.

## Releasing one quest at a time

`EQDB_SECTIONS` opens a whole section. Quests are also held back
individually, so a section can be open while the quests inside it are
released as they are finished.

A quest is invisible until it is published — on its own page, in the
list, on its zone's page, and in the census totals alike, so a held-back
quest cannot show up in a count while its page 404s.

```
eqdb-ingest --releases                            # what is out
eqdb-ingest --publish "Quest Name"
eqdb-ingest --unpublish "Quest Name"
```

The mark is stored apart from the quest, so re-sending the bundle the
quest arrived in does not undo it. There is a test for that.

`EQDB_SHOW_UNPUBLISHED=1` shows everything regardless, which is what the
dev server runs with. **Never set it in `deploy.env`.**
```

The deploy skips `assets/maps` (14 MB) unless zones are released, since
nothing serves a map otherwise.

## Error pages

A failing request answers with a short page and puts the whole reason in the
log. The reason used to go on the page, which was right while the only reader
was the operator and wrong the moment the site was public: it carries the
database path, the SQL that failed and a fair amount of the schema.

Set `EQDB_ERROR_DETAIL=1` to get the old behaviour back while working
locally. Do not set it on the deployed unit.

## Checking on it

```sh
ssh $DEPLOY_HOST systemctl --user status eqdb
ssh $DEPLOY_HOST journalctl --user -u eqdb -f
```

`deploy.sh` already waits for the service to answer on localhost after the
restart, and prints the last 30 log lines if it does not come up. A deploy
that reports success has been checked.
