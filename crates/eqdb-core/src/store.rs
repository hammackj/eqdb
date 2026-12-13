//! The site's database: bundles in, pages out.
//!
//! # How facts accumulate
//!
//! Every row belongs to the contributor who asserted it, and a bundle is a
//! contributor's complete statement of what they know (see [`crate::bundle`]).
//! Ingest therefore deletes everything that contributor previously said and
//! writes the new bundle in its place. That single rule is what keeps the
//! arithmetic honest:
//!
//! * Re-uploading is free and idempotent. The same machine exporting twice in
//!   an hour does not double its own kill counts, which is exactly what would
//!   happen if bundles were merged rather than substituted — the export is
//!   drawn from a cumulative history, so the second bundle *contains* the
//!   first.
//! * Two different people's observations add up, because they are genuinely
//!   different kills.
//!
//! # What the queries refuse to do
//!
//! Aggregation sums counts and takes the extremes of ranges. It never divides,
//! and it never averages an average. A drop page reports sightings and kills
//! side by side and leaves the division to a reader who can say what they mean
//! by it; a creature's health median is dropped rather than blended when more
//! than one contributor supplied it, because three medians do not make a
//! median.

use anyhow::{Context, Result};
use norrlog_core::recipe::{Component, Recipe};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::aa::aa_key;
use crate::bundle::{Bundle, FactionHit};
use std::collections::BTreeMap;

/// A zone key with a leading "the " folded off.
///
/// The expansion catalogue and the game do not always agree about the
/// article: the catalogue says "Steamfont Mountains" where a log says "The
/// Steamfont Mountains". That much is mechanical and safe to fold.
///
/// What it does NOT do is guess at the rest. The catalogue's "North Ro" is a
/// log's "North Desert of Ro", and its single "Freeport" is three zones in
/// the game. Those need somebody to write the pairs down; inventing them from
/// a similarity score would put zones in expansions they were never in, and
/// look exactly as confident as the ones that are right.
const ZONE_FOLD: &str = "CASE WHEN {k} LIKE 'the %' THEN substr({k}, 5) ELSE {k} END";

fn zone_fold(col: &str) -> String {
    ZONE_FOLD.replace("{k}", col)
}

/// The `AND ruleset = ...` a query needs, or nothing at all.
///
/// Existence is global; evidence is not. Whether an item exists, what it is
/// called and which spell it casts are facts about the game, and asking them
/// per server would hide an item from anyone who picked the wrong one. How
/// often it drops, and from what, is a fact about a ruleset — on Mischief the
/// loot tables are shuffled, so a sighting there is evidence about that
/// ruleset and not about a standard server, and must not be summed with one.
///
/// Only the evidence queries take this. The split is deliberate and is the
/// reason this is not applied blanket-fashion to all 29 places `drops` is
/// read.
/// Returns the predicate and the value to bind at `n`, or nothing at all.
///
/// It used to interpolate the ruleset into the SQL with the quotes stripped
/// out of it. That was safe by accident rather than by construction: the value
/// is a column read back by `ruleset_of`, which binds the server name, so a
/// visitor picks which row is returned and never the string. Nothing said so
/// anywhere near the code, and it was the one place in this file building SQL
/// out of data rather than out of constants.
///
/// The index is passed in because the two callers have different numbers of
/// parameters ahead of it — a creature page binds the difficulty when it has
/// one — and a placeholder has to know where it sits.
fn ruleset_filter(alias: &str, n: usize, ruleset: Option<&str>) -> (String, Option<String>) {
    match ruleset {
        Some(r) if !r.is_empty() => (
            format!(" AND {alias}ruleset = ?{n}"),
            Some(r.to_string()),
        ),
        _ => (String::new(), None),
    }
}

/// Case-folded lookup key. Stored beside the display text rather than
/// computed in a query, so an index can be used and every reader agrees on
/// what "the same item" means.
pub fn key(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The highest grade EverQuest Legends puts on an item.
pub const MAX_VARIANT_TIER: u8 = 10;

/// An item's lookup key.
///
/// It used to strip a trailing grade — `Fine Steel Dagger +2` and `Fine Steel
/// Dagger` are one item in EverQuest Legends, and every item key in this
/// schema went through the split to keep them on one page. EverQuest has no
/// grades, so there is nothing to strip and this is `key` by another name.
///
/// Kept as its own function rather than folded into `key`, because the
/// columns are called `base_key` and the distinction it draws is real even
/// where it currently costs nothing: this is the key for an *item*, where
/// `key` is the key for any string at all.
pub fn base_key(name: &str) -> String {
    key(name)
}


/// Fold faction hits onto the *place* they happened in.
///
/// The log writes a zone string that carries three facts at once, and the
/// importer records it verbatim so a row can be traced back to the line that
/// produced it. But "Befallen", "Befallen 1 (Awakened)" and "Befallen 4
/// (Refined)" are one dungeon at three difficulties, and a faction table is a
/// property of the dungeon: splitting them files one creature's kills under
/// three headings, each with a fraction of the count, and invents a
/// distinction the game does not make. Solo and group instances of a place
/// fold in for the same reason.
///
/// What must *not* fold is two places that share a creature name. An orc
/// centurion in Clan Crushbone moves four Faydwer factions; one in West
/// Commonlands moves five Freeport factions, and the two tables have nothing
/// in common. That is the distinction the zone key exists to keep, and
/// [`Zone::parse`](norrlog_core::zone::Zone::parse) — the one implementation
/// of the rule, shared with every other zone-aware page — is what tells the
/// two cases apart.
///
/// Merging happens here rather than in the SQL because the primary key would
/// otherwise resolve the collision by `REPLACE`: three tiers would land on one
/// row and the last one written would silently discard the other two's kills.
fn merge_faction(hits: &[crate::bundle::FactionHit]) -> BTreeMap<FactionKey, FactionHit> {
    let mut out: BTreeMap<FactionKey, FactionHit> = BTreeMap::new();
    for h in hits {
        // An empty zone means the burst was attributed before any zone line
        // was seen. It stays empty rather than being guessed at, and groups
        // with the other unplaced kills.
        let place = if h.zone.trim().is_empty() {
            String::new()
        } else {
            norrlog_core::zone::Zone::parse(&h.zone).name
        };
        let k = (key(&h.creature), key(&place), key(&h.faction));
        let e = out.entry(k).or_insert_with(|| FactionHit {
            zone: place,
            adjustments: Vec::new(),
            kills: 0,
            ..h.clone()
        });
        e.kills += h.kills;
        // Amounts stay distinct, and their counts add. A creature awarding 5
        // in one tier and 8 in another awards both; averaging would report a
        // number nobody was ever given.
        for a in &h.adjustments {
            match e.adjustments.iter_mut().find(|x| x.amount == a.amount) {
                Some(x) => x.times += a.times,
                None => e.adjustments.push(a.clone()),
            }
        }
        e.adjustments.sort_by_key(|a| a.amount);
    }
    out
}

/// contributor-independent identity of a merged faction row.
type FactionKey = (String, String, String);

/// The item an exaltation was made from.
///
/// "Golem Metal Wand (Exaltation)" is the augment form of Golem Metal Wand,
/// and the effect it grants is that wand's. Dropping the suffix is what lets
/// a socket link to the item the effect actually belongs to.
pub fn exaltation_source_key(name: &str) -> String {
    let n = name.trim();
    let stem = n.strip_suffix("(Exaltation)").unwrap_or(n).trim();
    base_key(stem)
}

/// A macro rather than a `const` so the ORDER BY can `concat!` it into a
/// `&'static str`. A constant beside a query that spells the number out again
/// documents a boundary the query need not agree with; this one cannot
/// disagree, because there is only the one copy.
macro_rules! not_a_level {
    () => {
        "250"
    };
}

/// A recipe's identity is its content.
///
/// Recipes arrive without ids — the recipe book is a list, and two
/// contributors who both know how to make a bandage should land on the same
/// row rather than two. Hashing the fields that make a recipe what it is
/// gives that for free, and means an edited recipe becomes a new row instead
/// of silently rewriting history under the old one.
pub fn recipe_id(r: &Recipe) -> String {
    let mut h = Sha256::new();
    h.update(r.game.slug().as_bytes());
    h.update([0]);
    h.update(key(&r.skill).as_bytes());
    h.update([0]);
    h.update(key(&r.product).as_bytes());
    h.update([0]);
    h.update(format!("{:?}|{:?}", r.yields, r.trivial).as_bytes());
    h.update([0]);
    let mut containers: Vec<String> = r.containers.iter().map(|c| key(c)).collect();
    containers.sort();
    h.update(containers.join(",").as_bytes());
    h.update([0]);
    match &r.components {
        // An absent component list is not an empty one: it means the inputs
        // were never recorded. The two must not hash alike, or a recipe we
        // know nothing about would merge with one we know takes nothing.
        None => h.update(b"components:unknown"),
        Some(cs) => {
            let mut cs: Vec<String> = cs.iter().map(|c| format!("{}x{}", key(&c.item), c.qty)).collect();
            cs.sort();
            h.update(format!("components:{}", cs.join(",")).as_bytes());
        }
    }
    crate::fmt::short_hex(&h.finalize())
}

pub struct Store {
    conn: Connection,
    /// Whether to serve things that have not been released yet.
    ///
    /// False everywhere by default, so forgetting to set it shows less
    /// rather than more. The dev server turns it on; production never does.
    show_unpublished: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).ok();
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        let mut s = Store { conn, show_unpublished: false };
        s.migrate()?;
        Ok(s)
    }

    /// A second way in, for reading only.
    ///
    /// The site never writes: `App::with` hands out `&Store` and every page is
    /// a query. What it did do was share one connection behind one mutex, so
    /// two readers took turns — and once `/items` grew to sorting 139,442 rows
    /// that turn was 0.22s long, which every other page on the site queued
    /// behind. Eight concurrent item browses took a spell page from 0.05s to
    /// 2.19s.
    ///
    /// SQLite in WAL mode lets readers run concurrently; the queue was ours,
    /// not the database's. So readers get their own connections.
    ///
    /// Opened `SQLITE_OPEN_READ_ONLY`, which is the part worth having beyond
    /// the speed: a reader that cannot write cannot migrate, and a pool of
    /// connections all deciding to migrate at once is a thing not to leave
    /// possible. It also does not create the file — a missing database is an
    /// error here rather than an empty one appearing.
    pub fn open_read_only(path: &Path) -> Result<Store> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_URI
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening {} read-only", path.display()))?;
        Ok(Store { conn, show_unpublished: false })
    }

    pub fn in_memory() -> Result<Store> {
        let mut s = Store {
            conn: Connection::open_in_memory()?,
            show_unpublished: false,
        };
        s.migrate()?;
        Ok(s)
    }

    fn migrate(&mut self) -> Result<()> {
        self.migrate_schema()?;
        self.migrate_columns()?;
        // Retiring the game column rebuilds the tables that carried it, so the
        // schema pass has to run again to recreate them and the column pass to
        // re-widen them. Both are idempotent, which is what makes saying it
        // twice cheaper than teaching either one to do it conditionally.
        // Two retirements, both the same shape: a column dropped, sometimes
        // out of a primary key, with the rows kept. `game` went when the two
        // sites split; the grade columns go because EverQuest does not grade
        // items and every one of them holds zero.
        if self.retire_columns(&["game"], "__pregame")?
            | self.retire_columns(&["tier", "product_tier", "grades_held"], "__retired")?
        {
            self.migrate_schema()?;
            self.migrate_columns()?;
        }
        // Unconditional, so a run interrupted between the rename and the copy
        // finishes on the next open rather than leaving the data stranded in a
        // table nothing reads.
        self.refill_retired()?;
        // The safety net, not the mechanism: a database from before the index
        // existed, or one whose ingest died half way, comes up right rather
        // than serving a list that is quietly short. The loaders rebuild it
        // explicitly.
        self.refresh_item_index_if_stale()
    }

    /// Move every table that still carries a `game` column aside, so the
    /// schema pass can rebuild it without one.
    ///
    /// # Why the column went
    ///
    /// One schema used to serve both games. Every table needed the column,
    /// every query needed the filter, and a row tagged wrong landed in the
    /// other game's pages. eqdb holds EverQuest and eqldb holds EverQuest
    /// Legends now, so all 38 copies of the column held one value, and a
    /// filter that can only ever match is a filter that can only ever be
    /// forgotten — silently, since forgetting it changes no result until the
    /// day a second game's row arrives. The guard that actually earns its keep
    /// moved to the bundle header, where it is checked once: see
    /// [`Bundle::check_game`](crate::bundle::Bundle::check_game).
    ///
    /// # Why the data is copied rather than dropped
    ///
    /// The precedent in this file for a key change is to drop the table and
    /// let the next ingest refill it, which is honest for a contributor's
    /// observations and wrong for everything else. The spell database is
    /// 70,963 rows read out of a client installation, the item catalogue is
    /// 144,615, and the patch history is the only copy of something no
    /// snapshot on disk can still re-derive; none of them comes back from a
    /// bundle. So the rows are carried across.
    ///
    /// Columns are matched by name rather than by position. The rebuilt table
    /// is the current shape and the old one is whatever shape it was left in,
    /// so a column the old table never had is simply absent from the copy and
    /// takes its default — which is the same thing an `ALTER TABLE ADD COLUMN`
    /// would have given it.
    /// Move aside every table still carrying one of `cols`, so the schema
    /// pass can rebuild it without them.
    ///
    /// Written for the game column and generalised for the item grades, which
    /// need exactly the same thing: a column dropped, sometimes out of a
    /// primary key, with the rows kept. `refill_retired` copies by shared
    /// column name, so anything the rebuilt table no longer has is simply not
    /// carried — which is the whole trick, and why dropping a column needs no
    /// code of its own beyond taking it out of the schema.
    fn retire_columns(&mut self, cols: &[&str], suffix: &str) -> Result<bool> {
        let wanted = cols
            .iter()
            .map(|c| format!("'{c}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let tables: Vec<String> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT m.name FROM sqlite_master m
                  WHERE m.type = 'table'
                    AND m.name NOT LIKE 'sqlite_%'
                    AND m.name NOT LIKE '%__retired'
                    AND m.name NOT LIKE '%__pregame'
                    AND EXISTS (SELECT 1 FROM pragma_table_info(m.name)
                                 WHERE name IN ({wanted}))
                  ORDER BY m.name"
            ))?;
            let v = stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            v
        };
        if tables.is_empty() {
            return Ok(false);
        }

        for table in &tables {
            // Indexes and triggers follow a renamed table and keep their
            // names, so `CREATE INDEX IF NOT EXISTS` would find them already
            // taken and leave the rebuilt table unindexed — quietly, since an
            // unindexed table answers every query correctly and slowly.
            let attached: Vec<(String, String)> = {
                let mut stmt = self.conn.prepare(
                    "SELECT type, name FROM sqlite_master
                      WHERE tbl_name = ?1 AND type IN ('index', 'trigger')
                        AND sql IS NOT NULL",
                )?;
                let v = stmt.query_map(params![table], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
                v
            };
            for (kind, name) in attached {
                self.conn
                    .execute_batch(&format!("DROP {kind} IF EXISTS \"{name}\""))?;
            }
            self.conn
                .execute_batch(&format!("ALTER TABLE {table} RENAME TO {table}{suffix}"))?;
        }

        // The full-text index is external-content: it holds trigrams keyed on
        // `spells` rowids and no copy of the names. Its triggers have just
        // been dropped, so it can no longer be kept level, and the rowids it
        // holds belong to a table that is about to be rebuilt. Dropped whole
        // and rebuilt from the copied rows by the triggers the schema pass
        // puts back — see `spell_search_index`.
        self.conn.execute_batch("DROP TABLE IF EXISTS spells_fts")?;
        Ok(true)
    }

    /// Copy the rows out of the tables `retire_columns` moved aside, and
    /// drop the originals.
    ///
    /// Only this game's rows are carried. eqdb was the database that held both,
    /// so unlike the other direction there genuinely may be Legends rows here —
    /// and with the column gone there would be nothing left to tell them apart.
    /// They are left behind rather than merged, and counted out loud, because a
    /// row silently reclassified into another game is the exact failure this
    /// whole boundary exists to prevent.
    fn refill_retired(&mut self) -> Result<()> {
        let stranded: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT name FROM sqlite_master
                  WHERE type = 'table'
                    AND (name LIKE '%__retired' OR name LIKE '%__pregame')
                  ORDER BY name",
            )?;
            let v = stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            v
        };
        let mut discarded = 0i64;
        for old in stranded {
            // Both suffixes: `__pregame` is what the game-column retirement
            // used, and a database interrupted during that one has to finish
            // rather than being stranded by a rename.
            let table = old
                .trim_end_matches("__retired")
                .trim_end_matches("__pregame")
                .to_string();
            let shared = self.shared_columns(&table, &old)?;
            if shared.is_empty() {
                anyhow::bail!(
                    "{old} and the rebuilt {table} share no columns, so the rows \
                     cannot be carried across. {old} still holds them"
                );
            }
            let cols = shared.join(", ");
            // The game filter applies only where there is a game to filter
            // on. This mechanism was written for that column and generalised
            // for the grades, and the grade-retired tables never had one — a
            // filter assuming it emptied every table it touched, which is why
            // this asks rather than assumes.
            let mine = crate::bundle::SITE_GAME.slug();
            let has_game: i64 = self.conn.query_row(
                &format!("SELECT COUNT(*) FROM pragma_table_info('{old}') WHERE name = 'game'"),
                [],
                |r| r.get(0),
            )?;
            let only_mine = if has_game > 0 {
                format!(" WHERE game = '{mine}'")
            } else {
                String::new()
            };
            // One transaction per table: the copy and the drop of the original
            // are the same decision, and a crash between them would lose the
            // rows outright.
            let tx = self.conn.transaction()?;
            let left: i64 = if has_game > 0 {
                tx.query_row(
                    &format!("SELECT COUNT(*) FROM {old} WHERE game <> ?1"),
                    params![mine],
                    |r| r.get(0),
                )?
            } else {
                0
            };
            tx.execute_batch(&format!(
                "INSERT INTO {table} ({cols})
                 SELECT {cols} FROM {old}{only_mine};"
            ))
            .with_context(|| {
                format!(
                    "copying {old} into the rebuilt {table}. A key collision here \
                     means two rows differed only by the game column, which is the \
                     one thing that is no longer recorded"
                )
            })?;
            let (moved, held): (i64, i64) = tx.query_row(
                &format!(
                    "SELECT (SELECT COUNT(*) FROM {table}),
                            (SELECT COUNT(*) FROM {old}{only_mine})"
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if moved != held {
                anyhow::bail!(
                    "{held} of {old}'s rows should have become {moved} in {table}. \
                     Not dropping {old}: whatever was lost is still in it"
                );
            }
            tx.execute_batch(&format!("DROP TABLE {old};"))?;
            tx.commit()?;
            discarded += left;
        }
        if discarded > 0 {
            eprintln!(
                "[eqdb] retired the game column: {discarded} row(s) belonging to \
                 another game were left behind rather than reclassified"
            );
        }
        Ok(())
    }

    /// The columns two tables have in common, in the first one's order.
    fn shared_columns(&self, table: &str, other: &str) -> Result<Vec<String>> {
        let cols = |t: &str| -> Result<Vec<String>> {
            let mut stmt = self
                .conn
                .prepare(&format!("SELECT name FROM pragma_table_info('{t}')"))?;
            let v = stmt
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(v)
        };
        let theirs: std::collections::HashSet<String> = cols(other)?.into_iter().collect();
        Ok(cols(table)?.into_iter().filter(|c| theirs.contains(c)).collect())
    }

    /// Every `CREATE TABLE IF NOT EXISTS`, on its own so a table that has to
    /// be rebuilt rather than widened can be recreated in place.
    fn migrate_schema(&self) -> Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        Ok(())
    }
}

/// The whole schema. Idempotent: every statement is `IF NOT EXISTS`, so it is
/// safe to run on an existing database and again after dropping one table.
const SCHEMA: &str = r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS bundles (
                id           TEXT PRIMARY KEY,
                contributor  TEXT NOT NULL,
                generator    TEXT NOT NULL,
                generated_at INTEGER NOT NULL,
                ingested_at  INTEGER NOT NULL,
                note         TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS logs (
                contributor TEXT NOT NULL,
                id          TEXT NOT NULL,
                character   TEXT NOT NULL,
                server      TEXT NOT NULL,
                bytes       INTEGER NOT NULL,
                last_seen   INTEGER NOT NULL,
                PRIMARY KEY (contributor, id)
            );

            CREATE TABLE IF NOT EXISTS drops (
                contributor TEXT NOT NULL,
                -- Both, deliberately. The RULESET is what pages group by,
                -- and it is the right unit: servers sharing rules see the same
                -- table, including the random-loot TLPs, which shuffle once
                -- per ruleset rather than once per server. Splitting them
                -- would halve the evidence behind every drop for nothing.
                -- The SERVER is kept for provenance -- a surprising drop can
                -- be traced back to the log that produced it, and a server
                -- filed under the wrong ruleset can be found and moved
                -- without re-collecting anything.
                server      TEXT NOT NULL DEFAULT '',
                ruleset     TEXT NOT NULL DEFAULT 'standard',
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                zones       TEXT NOT NULL,
                looted      INTEGER NOT NULL,
                quantity    INTEGER NOT NULL,
                first_seen  INTEGER NOT NULL,
                last_seen   INTEGER NOT NULL,
                PRIMARY KEY (contributor, server, item_key, npc_key)
            );
            CREATE INDEX IF NOT EXISTS drops_item ON drops(ruleset, item_key);
            CREATE INDEX IF NOT EXISTS drops_npc  ON drops(ruleset, npc_key);

            CREATE TABLE IF NOT EXISTS servers (
                server      TEXT NOT NULL,
                display     TEXT NOT NULL,
                ruleset     TEXT NOT NULL,
                client_ruleset TEXT NOT NULL DEFAULT '',
                expansion   TEXT NOT NULL DEFAULT '',
                true_box    INTEGER NOT NULL DEFAULT 0,
                all_access  INTEGER NOT NULL DEFAULT 0,
                random_loot INTEGER NOT NULL DEFAULT 0,
                free_trade  INTEGER NOT NULL DEFAULT 0,
                observed    INTEGER NOT NULL DEFAULT 0,
                -- Not contributor-keyed: which ruleset Mischief plays by is a
                -- fact about the game, not somebody's observation, and two
                -- contributors disagreeing about it would be a bug rather
                -- than evidence.
                PRIMARY KEY (server)
            );
            CREATE TABLE IF NOT EXISTS expansions (
                name        TEXT NOT NULL,
                sort_order  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (name)
            );
            CREATE TABLE IF NOT EXISTS expansion_zones (
                expansion   TEXT NOT NULL,
                zone        TEXT NOT NULL,
                -- Folded the same way every other zone name is, so a
                -- catalogue that says "Commonlands" can meet a log that says
                -- "West Commonlands" halfway.
                zone_key    TEXT NOT NULL,
                -- The expansion is part of the key because a zone can belong
                -- to more than one. Chardok and Veeshan's Peak shipped with
                -- Kunark and were revamped into later expansions, and both
                -- entries are true; keying on the zone alone silently kept
                -- whichever was written last.
                PRIMARY KEY (expansion, zone_key)
            );
            CREATE INDEX IF NOT EXISTS expzone_exp
                ON expansion_zones(expansion);

            CREATE TABLE IF NOT EXISTS rulesets (
                id          TEXT PRIMARY KEY,
                display     TEXT NOT NULL,
                note        TEXT NOT NULL,
                random_loot INTEGER NOT NULL DEFAULT 0
            );

            -- A drop row carries every zone the pairing was seen in, which is
            -- a list rather than a key. Normalising it here is what lets a
            -- zone have a page at all: creature profiles are the richer
            -- source, but a log parsed before the bestiary existed still knows
            -- perfectly well where it looted things.
            CREATE TABLE IF NOT EXISTS drop_zones (
                contributor TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                zone        TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                -- The zone label carries the difficulty: "The Ruins of Old
                -- Guk 2 (Adaptive)" is the same place as "The Ruins of Old
                -- Guk" at tier 2. Split so loot can be read one tier at a
                -- time instead of pooled across a place that plays
                -- differently at each.
                zone_base   TEXT NOT NULL DEFAULT '',
                difficulty  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (contributor, item_key, npc_key, zone_key)
            );
            CREATE INDEX IF NOT EXISTS drop_zones_zone ON drop_zones(zone_key);

            CREATE TABLE IF NOT EXISTS kills (
                contributor TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                kills       INTEGER NOT NULL,
                PRIMARY KEY (contributor, npc_key)
            );

            CREATE TABLE IF NOT EXISTS vendors (
                contributor TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                merchant    TEXT NOT NULL,
                merchant_key TEXT NOT NULL,
                zone        TEXT NOT NULL,
                unit_copper INTEGER NOT NULL,
                bought      INTEGER NOT NULL,
                -- Times the merchant stated the price without a sale. The
                -- same number a purchase establishes, gathered by clicking
                -- the item in their window instead of buying it.
                quoted      INTEGER NOT NULL DEFAULT 0,
                last_bought INTEGER NOT NULL,
                PRIMARY KEY (contributor, item_key, merchant_key)
            );
            CREATE INDEX IF NOT EXISTS vendors_item ON vendors(item_key);

            CREATE TABLE IF NOT EXISTS creatures (
                contributor    TEXT NOT NULL,
                name           TEXT NOT NULL,
                name_key       TEXT NOT NULL,
                zone           TEXT NOT NULL,
                zone_key       TEXT NOT NULL,
                mode           TEXT NOT NULL,
                difficulty     INTEGER NOT NULL,
                kills          INTEGER NOT NULL,
                deaths_to_it   INTEGER NOT NULL,
                health_samples INTEGER NOT NULL,
                health_min     INTEGER NOT NULL,
                health_median  INTEGER NOT NULL,
                health_max     INTEGER NOT NULL,
                max_hit        INTEGER NOT NULL,
                first_seen     INTEGER NOT NULL,
                last_seen      INTEGER NOT NULL,
                PRIMARY KEY (contributor, zone_key, mode, difficulty, name_key)
            );
            CREATE INDEX IF NOT EXISTS creatures_name ON creatures(name_key);
            CREATE INDEX IF NOT EXISTS creatures_zone ON creatures(zone_key);

            CREATE TABLE IF NOT EXISTS creature_melee (
                contributor TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                mode        TEXT NOT NULL,
                difficulty  INTEGER NOT NULL,
                character   TEXT NOT NULL,
                level       INTEGER NOT NULL,
                stance      TEXT NOT NULL,
                swings      INTEGER NOT NULL,
                hits        INTEGER NOT NULL,
                misses      INTEGER NOT NULL,
                avoided     INTEGER NOT NULL,
                damage      INTEGER NOT NULL,
                max_hit     INTEGER NOT NULL,
                PRIMARY KEY (contributor, zone_key, mode, difficulty, name_key, character, level, stance)
            );
            CREATE INDEX IF NOT EXISTS melee_name ON creature_melee(name_key);

            CREATE TABLE IF NOT EXISTS recipes (
                contributor TEXT NOT NULL,
                id          TEXT NOT NULL,
                product     TEXT NOT NULL,
                product_key TEXT NOT NULL,
                skill       TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                yields      INTEGER,
                trivial     INTEGER,
                containers  TEXT NOT NULL,
                notes       TEXT NOT NULL,
                -- Whether the inputs are recorded at all. An absent list is
                -- not an empty one, and the page has to be able to say so.
                has_components INTEGER NOT NULL,
                PRIMARY KEY (contributor, id)
            );
            CREATE INDEX IF NOT EXISTS recipes_product ON recipes(product_key);
            CREATE INDEX IF NOT EXISTS recipes_skill   ON recipes(skill_key);
            CREATE INDEX IF NOT EXISTS recipes_id      ON recipes(id);

            CREATE TABLE IF NOT EXISTS recipe_components (
                contributor TEXT NOT NULL,
                recipe_id   TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                qty         INTEGER NOT NULL,
                vendor      INTEGER NOT NULL,
                PRIMARY KEY (contributor, recipe_id, item_key)
            );
            CREATE INDEX IF NOT EXISTS components_item ON recipe_components(item_key);

            -- Dialogue and the list fields stay JSON: they are read whole and
            -- displayed whole, never queried across, so normalising them would
            -- buy nothing but joins.
            CREATE TABLE IF NOT EXISTS quests (
                contributor TEXT NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                giver       TEXT NOT NULL,
                zone        TEXT NOT NULL,
                zone_key    TEXT NOT NULL,
                classes     TEXT NOT NULL,
                start       TEXT NOT NULL,
                steps       TEXT NOT NULL,
                items       TEXT NOT NULL,
                reward      TEXT NOT NULL,
                notes       TEXT NOT NULL,
                dialogue    TEXT NOT NULL,
                source      TEXT NOT NULL,
                -- Whether the game tracks this as a task. A quest and a task
                -- are the same thing; older quests simply predate the system
                -- and are driven by talking to somebody instead.
                task        INTEGER NOT NULL DEFAULT 0,
                weekly      INTEGER NOT NULL DEFAULT 0,
                updated     INTEGER NOT NULL,
                PRIMARY KEY (contributor, name_key)
            );
            CREATE INDEX IF NOT EXISTS quests_zone ON quests(zone_key);

            -- One row per item a quest asks for, so an item page can answer
            -- "what wants this" the same way it answers "what is it made of".
            CREATE TABLE IF NOT EXISTS quest_items (
                contributor TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                PRIMARY KEY (contributor, name_key, base_key)
            );
            CREATE INDEX IF NOT EXISTS quest_items_item ON quest_items(base_key);

            -- What has been released, a row at a time.
            --
            -- Kept apart from the quests table on purpose. Loading a bundle
            -- is INSERT OR REPLACE, so a flag living on the quest row would
            -- be reset to unpublished every time its contributor re-sent it —
            -- silently unreleasing work that was already public. Publishing
            -- is a decision about a quest, not a fact the contributor
            -- reported, so it is stored where re-reading the report cannot
            -- touch it.
            --
            -- Presence is the whole of it: a row means released. `kind` is
            -- here so zones and creatures can use the same table later
            -- without a second one that drifts.
            CREATE TABLE IF NOT EXISTS published (
                kind    TEXT NOT NULL,
                key     TEXT NOT NULL,
                marked  INTEGER NOT NULL,
                PRIMARY KEY (kind, key)
            );

            CREATE TABLE IF NOT EXISTS aa (
                contributor  TEXT NOT NULL,
                name         TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                category     TEXT NOT NULL,
                class        TEXT NOT NULL,
                -- '|'-joined. The wiki tables an ability once per class that
                -- can buy it, but Quick Evacuation bought by a druid is the
                -- same ability a wizard buys; the classes are merged onto one
                -- row rather than one of them being dropped on the floor.
                ranks        INTEGER NOT NULL,
                -- JSON array of costs, nulls preserved: an unestablished rank
                -- price is not a free one, and flattening it to 0 would erase
                -- exactly the gaps observations can fill.
                costs        TEXT NOT NULL,
                description  TEXT NOT NULL,
                requirements TEXT NOT NULL,
                -- The game's own id, where a client dump supplied one. The
                -- wiki knows abilities only by name.
                ability_id   INTEGER,
                -- JSON array: what each rank does, in the client's words. The
                -- wiki has one sentence for the whole ability, and the
                -- difference between rank 1 and rank 4 is the point.
                rank_descriptions TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (contributor, name_key)
            );
            CREATE INDEX IF NOT EXISTS aa_cat ON aa(category, class);

            CREATE TABLE IF NOT EXISTS aa_observed (
                contributor  TEXT NOT NULL,
                ability      TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                rank         INTEGER NOT NULL,
                invested     INTEGER NOT NULL,
                observations INTEGER NOT NULL,
                PRIMARY KEY (contributor, name_key, rank, invested)
            );
            CREATE INDEX IF NOT EXISTS aa_obs_name ON aa_observed(name_key);

            -- Tooltip readings. Keyed on base item plus grade, because the
            -- numbers describe the item at that grade and a +10 reading is
            -- not a statement about the base.
            CREATE TABLE IF NOT EXISTS item_facts (
                contributor  TEXT NOT NULL,
                item         TEXT NOT NULL,
                base_key     TEXT NOT NULL,
                source       TEXT NOT NULL,
                evidence     TEXT NOT NULL,
                flags        TEXT NOT NULL,
                classes      TEXT NOT NULL,
                races        TEXT NOT NULL,
                slot         TEXT NOT NULL,
                size         TEXT NOT NULL,
                weight       REAL,
                skill        TEXT NOT NULL,
                base_dmg     INTEGER,
                delay        INTEGER,
                dmg_bon      INTEGER,
                ratio        REAL,
                effects      TEXT NOT NULL,
                note         TEXT NOT NULL,
                lore         TEXT NOT NULL DEFAULT '',
                value_copper INTEGER,
                -- Whether the client's "Unmodified" box was ticked. NULL for
                -- a reading taken before anybody recorded it, which is not
                -- the same as false.
                unmodified   INTEGER,
                PRIMARY KEY (contributor, base_key)
            );
            CREATE INDEX IF NOT EXISTS item_facts_item ON item_facts(base_key);

            CREATE TABLE IF NOT EXISTS item_augments (
                contributor TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                slot        TEXT NOT NULL,
                item        TEXT NOT NULL,
                -- The base item an exaltation is made from: "Golem Metal Wand
                -- (Exaltation)" links to Golem Metal Wand, because that is
                -- where the effect actually comes from.
                source_key  TEXT NOT NULL,
                PRIMARY KEY (contributor, base_key, slot)
            );

            CREATE TABLE IF NOT EXISTS item_facts_stats (
                contributor TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                name        TEXT NOT NULL,
                value       INTEGER NOT NULL,
                -- Nullable: a reading from a game without heroic stats has
                -- no answer here, which is not the same as +0.
                heroic      INTEGER,
                PRIMARY KEY (contributor, base_key, name)
            );

            CREATE TABLE IF NOT EXISTS faction_hits (
                contributor  TEXT NOT NULL,
                creature     TEXT NOT NULL,
                creature_key TEXT NOT NULL,
                -- Part of the key. The same name in two zones is usually two
                -- creatures with different faction tables, and merging them
                -- reports a creature that moves every faction either does.
                zone         TEXT NOT NULL DEFAULT '',
                zone_key     TEXT NOT NULL DEFAULT '',
                faction      TEXT NOT NULL,
                faction_key  TEXT NOT NULL,
                -- JSON array of {amount, times}: a hit that varies keeps both
                -- values rather than being averaged into one nobody got.
                adjustments  TEXT NOT NULL,
                kills        INTEGER NOT NULL,
                PRIMARY KEY (contributor, creature_key, zone_key, faction_key)
            );
            CREATE INDEX IF NOT EXISTS faction_by_npc ON faction_hits(creature_key);
            CREATE INDEX IF NOT EXISTS faction_by_fac ON faction_hits(faction_key);

            -- The other half of faction. Killing is not the only way standing
            -- moves, and a quest that accepts two items is only answerable
            -- with the thing that tells them apart: a Metal Bit is worth 5 to
            -- New Sebilisian Expedition and a Small Piece of High Quality Ore
            -- is worth 10.
            --
            -- Keyed on the item and the NPC, not the quest. An item's worth
            -- is a fact about the item and stays true for a quest nobody has
            -- written up; the same item handed to two people is two bargains.
            CREATE TABLE IF NOT EXISTS turnins (
                contributor TEXT NOT NULL,
                npc         TEXT NOT NULL,
                npc_key     TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                faction     TEXT NOT NULL,
                faction_key TEXT NOT NULL,
                adjustments TEXT NOT NULL,
                -- How many items crossed, and in how many gestures. Kept
                -- apart because one offer of four hundred is not four hundred
                -- offers, and only the second is a count of anything.
                offered     INTEGER NOT NULL,
                handins     INTEGER NOT NULL,
                PRIMARY KEY (contributor, npc_key, base_key, faction_key)
            );
            -- The client's own spell database.
            --
            -- Not keyed on a contributor, unlike everything else here. Every
            -- other table records what somebody observed and is replaced
            -- wholesale when that person contributes again; this one is the
            -- game's file, identical on every installation, and there is
            -- nothing for two people to disagree about. It is loaded
            -- separately and replaced per game.
            CREATE TABLE IF NOT EXISTS spells (
                id          INTEGER NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                -- Punctuation stripped. A fallback for matching an item name
                -- against a spell name when the two were transcribed by
                -- different hands, and only ever used where it is unique:
                -- it merges Frost Bolt with Frostbolt.
                loose_key   TEXT NOT NULL DEFAULT '',
                mana        INTEGER NOT NULL,
                range_      INTEGER NOT NULL,
                aoe_range   INTEGER NOT NULL,
                cast_ms     INTEGER NOT NULL,
                recovery_ms INTEGER NOT NULL,
                recast_ms   INTEGER NOT NULL,
                duration_formula INTEGER NOT NULL,
                duration_ticks   INTEGER NOT NULL,
                resist      INTEGER NOT NULL,
                target      INTEGER NOT NULL,
                skill       INTEGER NOT NULL,
                icon        INTEGER NOT NULL,
                gem_icon    INTEGER NOT NULL,
                description TEXT NOT NULL,
                -- JSON, because they are read back whole and never queried
                -- across: effect slots, reagents and the client's messages.
                effects     TEXT NOT NULL,
                reagents    TEXT NOT NULL,
                messages    TEXT NOT NULL,
                -- The lowest level any class can cast it at, and how many
                -- classes can. Denormalised so the list can sort and filter
                -- without opening every spell's class table.
                min_level   INTEGER NOT NULL,
                class_count INTEGER NOT NULL,
                PRIMARY KEY (id)
            );
            CREATE INDEX IF NOT EXISTS spells_name ON spells(name_key);

            -- One row per class that can cast a spell, so "what can a Druid
            -- learn at 34" is a query rather than a scan of 74,000 blobs.
            CREATE TABLE IF NOT EXISTS spell_classes (
                id       INTEGER NOT NULL,
                class    TEXT NOT NULL,
                level    INTEGER NOT NULL,
                PRIMARY KEY (id, class)
            );
            CREATE INDEX IF NOT EXISTS spell_class_lvl
                ON spell_classes(class, level);

            -- Spells an item casts, pulled out of the effect lines of its
            -- tooltip so that "what procs Earthquake" is a query rather than
            -- a scan of every tooltip on file.
            --
            -- Derived entirely from item_facts, which is bundle data, so it
            -- is keyed on the contributor and replaced with their rows. It
            -- deliberately does not reference the spells table: the spell
            -- database is loaded separately and either side can be reloaded
            -- without the other, so the two are joined by name at read time
            -- rather than frozen into a link here.
            CREATE TABLE IF NOT EXISTS item_effects (
                contributor TEXT NOT NULL,
                item        TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                -- proc, click, charge, worn or focus.
                kind        TEXT NOT NULL,
                spell       TEXT NOT NULL,
                spell_key   TEXT NOT NULL,
                -- What the tooltip said after the name: a level requirement,
                -- a cast time, a cooldown. Verbatim.
                detail      TEXT NOT NULL,
                PRIMARY KEY (contributor, base_key, kind, spell_key)
            );
            CREATE INDEX IF NOT EXISTS item_effect_spell
                ON item_effects(spell_key);
            CREATE INDEX IF NOT EXISTS item_effect_item
                ON item_effects(base_key);

            CREATE INDEX IF NOT EXISTS turnin_by_npc ON turnins(npc_key);
            CREATE INDEX IF NOT EXISTS turnin_by_item ON turnins(base_key);
            CREATE INDEX IF NOT EXISTS turnin_by_fac ON turnins(faction_key);

            CREATE TABLE IF NOT EXISTS item_ids (
                contributor  TEXT NOT NULL,
                item         TEXT NOT NULL,
                base_key     TEXT NOT NULL,
                item_id      INTEGER NOT NULL,
                -- Keyed on the id as well as the name: two items can share a
                -- display name, and collapsing them would invent one item
                -- where the game has two.
                PRIMARY KEY (contributor, base_key, item_id)
            );
            CREATE INDEX IF NOT EXISTS item_ids_key ON item_ids(base_key);

            CREATE TABLE IF NOT EXISTS markers (
                contributor  TEXT NOT NULL,
                name         TEXT NOT NULL,
                name_key     TEXT NOT NULL,
                -- The zone ARCHIVE, not the display name: two difficulty
                -- variants of a zone share one map, so the display name does
                -- not identify the picture a marker belongs on.
                zone_short   TEXT NOT NULL,
                x            REAL NOT NULL,
                y            REAL NOT NULL,
                z            REAL NOT NULL,
                kind         TEXT NOT NULL,
                -- Position is part of the key. A zone holds several spawns
                -- sharing a name -- Befallen has five `a shadowknight`
                -- hundreds of units apart -- and keying on the name alone
                -- would keep one of them and silently drop the rest.
                PRIMARY KEY (contributor, zone_short, name_key, x, y)
            );
            CREATE INDEX IF NOT EXISTS markers_zone ON markers(zone_short);
            CREATE INDEX IF NOT EXISTS markers_name ON markers(name_key);

            CREATE TABLE IF NOT EXISTS zone_shortnames (
                contributor  TEXT NOT NULL,
                zone         TEXT NOT NULL,
                zone_key     TEXT NOT NULL,
                zone_short   TEXT NOT NULL,
                PRIMARY KEY (contributor, zone_key)
            );
            CREATE INDEX IF NOT EXISTS zone_short_key
                ON zone_shortnames(zone_key);

            CREATE TABLE IF NOT EXISTS considers (
                contributor  TEXT NOT NULL,
                creature     TEXT NOT NULL,
                creature_key TEXT NOT NULL,
                -- JSON array of {level, times}: a name can cover spawns at
                -- several levels and they are kept apart, not averaged.
                levels       TEXT NOT NULL,
                rare         INTEGER NOT NULL,
                considers    INTEGER NOT NULL,
                PRIMARY KEY (contributor, creature_key)
            );
            CREATE INDEX IF NOT EXISTS consider_npc ON considers(creature_key);

            CREATE TABLE IF NOT EXISTS achievements (
                contributor TEXT NOT NULL,
                name        TEXT NOT NULL,
                name_key    TEXT NOT NULL,
                -- Both empty for an achievement known only from the log line
                -- that announced it. A dump of the achievement window fills
                -- them in, and it lists the ones nobody has earned too.
                category    TEXT NOT NULL DEFAULT '',
                requirements TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (contributor, name_key)
            );

            CREATE TABLE IF NOT EXISTS observed_recipes (
                contributor TEXT NOT NULL,
                product     TEXT NOT NULL,
                product_key TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                skill       TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                basis       TEXT NOT NULL,
                combines    INTEGER NOT NULL,
                costed      INTEGER NOT NULL,
                successes   INTEGER NOT NULL,
                failures    INTEGER NOT NULL,
                unpriced    TEXT NOT NULL,
                PRIMARY KEY (contributor, product_key, skill_key)
            );
            CREATE INDEX IF NOT EXISTS obs_recipes_product ON observed_recipes(base_key);
            CREATE INDEX IF NOT EXISTS obs_recipes_skill   ON observed_recipes(skill_key);

            CREATE TABLE IF NOT EXISTS observed_components (
                contributor TEXT NOT NULL,
                product_key TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                item        TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                base_key    TEXT NOT NULL,
                per_combine REAL NOT NULL,
                PRIMARY KEY (contributor, product_key, skill_key, item_key)
            );
            CREATE INDEX IF NOT EXISTS obs_comps_item ON observed_components(base_key);

            -- The item list, precomputed.
            --
            -- `items` used to build this on every request: a CTE over five
            -- tables, six correlated subqueries a key, and a sort of 139,442
            -- rows to return a hundred. That was 0.22s a page, and on the
            -- one-core host the site runs on it was 0.22s that every other
            -- page waited behind.
            --
            -- Nothing in it changes between ingests, so it is a table now and
            -- the sort is an index. Page one went 0.226s to 0.003s, and the
            -- "has stats" filter 0.5s to 0.002s.
            --
            -- Derived data, and the only derived table here. It is rebuilt
            -- wholesale rather than kept level by triggers: the inputs are
            -- five tables that a bundle replaces in bulk, so there is no
            -- incremental change to track, and 0.4s at the end of an ingest
            -- is cheaper than five sets of triggers nobody can check.
            CREATE TABLE IF NOT EXISTS item_index (
                base_key  TEXT PRIMARY KEY,
                name      TEXT NOT NULL,
                looted    INTEGER NOT NULL DEFAULT 0,
                creatures INTEGER NOT NULL DEFAULT 0,
                vendors   INTEGER NOT NULL DEFAULT 0,
                recipes   INTEGER NOT NULL DEFAULT 0,
                stats     INTEGER NOT NULL DEFAULT 0,
                icon      INTEGER NOT NULL DEFAULT 0
            );
            -- Matches the browse order exactly, expression and direction, so
            -- the ORDER BY disappears instead of becoming a temp b-tree.
            CREATE INDEX IF NOT EXISTS item_index_browse
                ON item_index(looted DESC, creatures DESC, name ASC);

            CREATE TABLE IF NOT EXISTS recipe_tools (
                contributor TEXT NOT NULL,
                item_key    TEXT NOT NULL,
                PRIMARY KEY (contributor, item_key)
            );

            -- What each patch changed, established by diffing two copies of
            -- the client's own files. Outside the bundle entirely: a patch is
            -- something the *game* did rather than something a contributor
            -- observed, so it belongs to nobody and an ingest must not be
            -- able to clear it.
            --
            -- Keyed on the game beside it because the two clients patch on
            -- their own days, and a spell id means a different spell in each.
            -- Which expansion a recipe arrived in, by product and skill, from
            -- eqtraders' per-expansion recipe lists. Reference, like the item
            -- catalogue: loaded wholesale with `eqdb-ingest
            -- --recipe-expansions`, belonging to no contributor, and joined
            -- onto recipes rather than stored in them, because the recipe
            -- itself is a norrlog type this crate does not own.
            -- Where each task step was done, from the norrlog collector's
            -- `taskloc` records. Reference like recipe_expansions: loaded
            -- wholesale with `eqdb-ingest --task-locations`, no contributor.
            -- One row per place, so an area step keeps its spread. x/y are
            -- EQ map coordinates, as markers are.
            CREATE TABLE IF NOT EXISTS quest_locations (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                text      TEXT NOT NULL,
                zone      TEXT NOT NULL,
                zone_key  TEXT NOT NULL,
                x         REAL NOT NULL,
                y         REAL NOT NULL,
                z         REAL NOT NULL,
                src       TEXT NOT NULL,
                seen      INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS quest_locations_quest ON quest_locations(quest_key);
            CREATE INDEX IF NOT EXISTS quest_locations_zone ON quest_locations(zone_key);

            -- Quest kill steps, from the collector's `taskkill` records: the
            -- creatures each step's kills counted and where they died. And
            -- where those creatures stand (`npcspot`): only creatures that
            -- count for some kill step are kept, by the user's call. Both
            -- loaded wholesale with `eqdb-ingest --task-kills`. Map coords.
            CREATE TABLE IF NOT EXISTS quest_kills (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                target    TEXT NOT NULL,
                npc       TEXT NOT NULL,
                npc_key   TEXT NOT NULL,
                zone      TEXT NOT NULL,
                x         REAL NOT NULL,
                y         REAL NOT NULL,
                z         REAL NOT NULL,
                seen      INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS quest_kills_quest ON quest_kills(quest_key);
            CREATE TABLE IF NOT EXISTS npc_spots (
                npc        TEXT NOT NULL,
                npc_key    TEXT NOT NULL,
                zone_short TEXT NOT NULL,
                x          REAL NOT NULL,
                y          REAL NOT NULL,
                z          REAL NOT NULL,
                how        TEXT NOT NULL,
                seen       INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS npc_spots_npc ON npc_spots(npc_key, zone_short);
            -- The NPC a quest step names (deliver to, speak with, a named kill).
            CREATE TABLE IF NOT EXISTS quest_npcs (
                quest_key TEXT NOT NULL,
                quest     TEXT NOT NULL,
                step      INTEGER NOT NULL,
                npc       TEXT NOT NULL,
                npc_key   TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS quest_npcs_quest ON quest_npcs(quest_key);
            CREATE INDEX IF NOT EXISTS quest_npcs_npc ON quest_npcs(npc_key);
            -- The levels a kill-step creature spawns at, per zone, from the
            -- collector's `npclevel` records (only creatures some kill step
            -- counted, as with npc_spots). Loaded with --task-kills.
            CREATE TABLE IF NOT EXISTS npc_levels (
                npc        TEXT NOT NULL,
                npc_key    TEXT NOT NULL,
                zone_short TEXT NOT NULL,
                level      INTEGER NOT NULL,
                seen       INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS npc_levels_npc ON npc_levels(npc_key);

            -- How zones connect, from the collector's `zonepoint` and `door`
            -- records: where each zone point leads, and the portals, stones
            -- and switches that send you through one. Loaded wholesale with
            -- `eqdb-ingest --zone-links`. Doors in map coords; a point's
            -- arrival in /loc order, in the zone it leads to.
            CREATE TABLE IF NOT EXISTS zone_points (
                zone_short    TEXT NOT NULL,
                idx           INTEGER NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                x             REAL NOT NULL,
                y             REAL NOT NULL,
                z             REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS zone_points_zone ON zone_points(zone_short);
            CREATE TABLE IF NOT EXISTS zone_doors (
                zone_short    TEXT NOT NULL,
                model         TEXT NOT NULL,
                point         INTEGER NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                x             REAL NOT NULL,
                y             REAL NOT NULL,
                z             REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS zone_doors_zone ON zone_doors(zone_short);
            -- NPCs that send you to another zone when asked (the magi), from
            -- the collector's `teleport` records. Where they stand is not kept.
            CREATE TABLE IF NOT EXISTS zone_teleports (
                zone_short    TEXT NOT NULL,
                npc           TEXT NOT NULL,
                to_zone       TEXT NOT NULL,
                to_zone_short TEXT NOT NULL,
                phrase        TEXT NOT NULL
            );

            -- When the collector first met each item, recipe and quest, for
            -- the front page's "recently added". name_key and skill_key as
            -- key() makes them; skill_key is '' except for recipes.
            CREATE TABLE IF NOT EXISTS first_seen (
                kind       TEXT NOT NULL,
                name_key   TEXT NOT NULL,
                skill_key  TEXT NOT NULL DEFAULT '',
                first_seen INTEGER NOT NULL,
                PRIMARY KEY (kind, name_key, skill_key)
            );

            -- The game's event calendar, from the collector's `event` and
            -- `calendar` records: one row per schedule entry, its dates as
            -- the game gives them (JSON), resolved by eqdb_core::calendar.
            CREATE TABLE IF NOT EXISTS calendar (
                id        INTEGER PRIMARY KEY,
                event     INTEGER NOT NULL,
                name      TEXT NOT NULL,
                category  INTEGER NOT NULL,
                kind      INTEGER NOT NULL,
                tz        TEXT NOT NULL,
                start     TEXT NOT NULL,
                "end"     TEXT NOT NULL
            );

            -- AAs as the game sends them, from the collector's `aa` records,
            -- named from the client's dbstr. Reference: loaded wholesale with
            -- `eqdb-ingest --aa-collected`. `id` is the name's string id, one
            -- per ability; two abilities may share a name (one per class).
            CREATE TABLE IF NOT EXISTS aa_abilities (
                id        INTEGER PRIMARY KEY,
                name      TEXT NOT NULL,
                name_key  TEXT NOT NULL,
                classes   INTEGER NOT NULL,
                max_rank  INTEGER NOT NULL,
                type      INTEGER NOT NULL,
                timer     INTEGER NOT NULL,
                ord       INTEGER NOT NULL,
                activated INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS aa_abilities_name ON aa_abilities(name_key);
            CREATE TABLE IF NOT EXISTS aa_ranks (
                aa          INTEGER NOT NULL,
                rank        INTEGER NOT NULL,
                rank_id     INTEGER NOT NULL,
                level       INTEGER NOT NULL,
                cost        INTEGER NOT NULL,
                total_cost  INTEGER NOT NULL,
                recast      INTEGER NOT NULL,
                spell       INTEGER NOT NULL,
                timer       INTEGER NOT NULL,
                requires    TEXT NOT NULL,
                effects     TEXT NOT NULL,
                description TEXT NOT NULL,
                PRIMARY KEY (aa, rank)
            );

            CREATE TABLE IF NOT EXISTS recipe_expansions (
                product_key TEXT NOT NULL,
                skill_key   TEXT NOT NULL,
                expansion   TEXT NOT NULL,
                PRIMARY KEY (product_key, skill_key)
            );

            CREATE TABLE IF NOT EXISTS patches (
                -- The snapshot this patch was read from, e.g.
                -- 2026-08-18-post-patch. Unique, and what patch_spells joins.
                label         TEXT NOT NULL,
                -- The label's date, lifted out at import so everything
                -- downstream sorts and reads by it without parsing again.
                date          TEXT NOT NULL,
                -- The snapshot it was compared against, so a reader can check
                -- the claim rather than take it on trust.
                previous      TEXT NOT NULL DEFAULT '',
                files_changed INTEGER NOT NULL DEFAULT 0,
                files_added   INTEGER NOT NULL DEFAULT 0,
                files_removed INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (label)
            );
            CREATE INDEX IF NOT EXISTS patches_by_date ON patches(date);

            CREATE TABLE IF NOT EXISTS patch_spells (
                label    TEXT NOT NULL,
                spell_id INTEGER NOT NULL,
                -- Carried rather than joined. A spell the patch removed has
                -- no row in `spells` any more, and the name it went out under
                -- is the only thing left to call it.
                name     TEXT NOT NULL DEFAULT '',
                -- added, removed, or changed.
                kind     TEXT NOT NULL,
                -- Which field moved, for a change; empty otherwise.
                field    TEXT NOT NULL DEFAULT '',
                -- Position within that field's changes, assigned at ingest.
                -- In the key because one field routinely moves in several
                -- ways at once: `effects` is a list of slots, and a rebalance
                -- says "slot 1: base 7454 -> 3314" and eleven more like it.
                -- Keyed on the field alone those twelve are one row and the
                -- last written wins — 297 of one patch's 380 changes vanished
                -- without a word, which is the same bug `achievement_steps`
                -- carries a `seq` to avoid.
                seq      INTEGER NOT NULL DEFAULT 0,
                -- The change already rendered into a sentence — "Shadowknight
                -- 8 -> 5". Done at import while both sides are still in hand;
                -- see tools/import-patches.py.
                said     TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (label, spell_id, kind, field, seq)
            );
            CREATE INDEX IF NOT EXISTS patch_spells_by_spell
                ON patch_spells(spell_id);
            "#;

/// Every table a contribution puts rows in, each keyed by contributor.
///
/// Ingest clears these before writing, so a bundle *replaces* everything its
/// contributor previously asserted rather than adding to it, and `forget`
/// clears them and writes nothing. The two share one list because a table
/// missing from either would leave a contributor half-present: rows nobody
/// can replace, under a name the site no longer lists.
///
/// `bundles` is not here. It is the ledger of what was ingested and when,
/// which is a fact about this database rather than a claim about the game,
/// and it has to outlive the bundle it describes. `forget` clears it
/// separately, since a contributor being removed outright should not stay in
/// the ledger.
const CONTRIBUTED_TABLES: [&str; 27] = [
    "logs",
    "drops",
    "drop_zones",
    "kills",
    "vendors",
    "creatures",
    "creature_melee",
    "recipes",
    "recipe_components",
    "recipe_tools",
    "quests",
    "quest_items",
    "achievements",
    "item_facts",
    "item_facts_stats",
    "item_augments",
    "faction_hits",
    "turnins",
    "item_effects",
    "considers",
    "item_ids",
    "markers",
    "zone_shortnames",
    "aa",
    "aa_observed",
    "observed_recipes",
    "observed_components",
];

impl Store {
    fn migrate_columns(&mut self) -> Result<()> {
        // Later sources taught these tables more than they were built to
        // hold: the client's own AA listing gives an ability id and a
        // sentence per rank, and its achievement window gives a category and
        // a checklist where a log line gave only a name. `CREATE TABLE IF NOT
        // EXISTS` cannot widen a table that already exists, so they are added
        // in place and default to "nothing known", which is what an older row
        // genuinely is.
        self.add_column("aa", "ability_id", "INTEGER")?;
        self.add_column("aa", "rank_descriptions", "TEXT NOT NULL DEFAULT '[]'")?;
        self.add_column("achievements", "category", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("achievements", "requirements", "TEXT NOT NULL DEFAULT '[]'")?;
        // The loose spell key arrived with the item-to-spell links. Its index
        // has to be created after the column rather than in the schema batch,
        // which runs first and would index a column that is not there yet.
        self.add_column("spells", "loose_key", "TEXT NOT NULL DEFAULT ''")?;
        // Nullable on purpose: a reading taken before anybody thought to
        // record the client's "Unmodified" state is unknown, not modified.
        self.add_column("item_facts", "unmodified", "INTEGER")?;
        // Vendor rows written before merchant quotes were read can only have
        // come from purchases, so 0 is their true quote count rather than a
        // placeholder.
        self.add_column("vendors", "quoted", "INTEGER NOT NULL DEFAULT 0")?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_loose ON spells(loose_key)",
        )?;


        // The item key arrived after the first databases were written, and
        // `CREATE TABLE IF NOT EXISTS` cannot widen a table that already
        // exists. Added in place instead, then backfilled, so an existing
        // site does not have to be rebuilt from bundles nobody kept.
        //
        // The backfill used to be Rust, because the key had a grade to split
        // off the name and SQL could not do it. Now that grades are gone the
        // key is `lower(trim(name))`, which SQL can, so one statement a table
        // replaces reading every distinct name out and writing it back.
        for (table, col) in [
            ("drops", "item"),
            ("vendors", "item"),
            ("recipe_components", "item"),
        ] {
            self.add_column(table, "base_key", "TEXT NOT NULL DEFAULT ''")?;
            self.conn.execute_batch(&format!(
                "UPDATE {table} SET base_key = lower(trim({col})) WHERE base_key = ''"
            ))?;
        }
        // A quest and a task turned out to be the same thing, so quests grew
        // two flags after the fact.
        self.add_column("item_facts", "lore", "TEXT NOT NULL DEFAULT ''")?;
        // faction_hits gained the zone as part of its *primary key*, which
        // ALTER TABLE cannot do. It is dropped and rebuilt rather than
        // widened: every row in it comes from a bundle and is replaced
        // wholesale on the next ingest, so nothing is lost that re-ingesting
        // does not restore — and keeping the old key would silently merge two
        // creatures that share a name, which is the bug this fixes.
        let has_zone: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('faction_hits') WHERE name = 'zone'",
            [],
            |r| r.get(0),
        )?;
        let table_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='faction_hits'",
            [],
            |r| r.get(0),
        )?;
        if table_exists > 0 && has_zone == 0 {
            self.conn.execute_batch("DROP TABLE faction_hits")?;
            self.migrate_schema()?;
        }

        // `patch_spells` gained `seq` in its *primary key*, for the same
        // reason and with the same remedy. Without it every change to one
        // field collapsed to a single row: a spell whose `effects` moved in
        // twelve places kept one of them, chosen by whichever was written
        // last. Nothing is lost by rebuilding — assets/patches.json is
        // committed and `--patches` reads it back in full.
        let has_seq: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('patch_spells') WHERE name = 'seq'",
            [],
            |r| r.get(0),
        )?;
        let patch_spells_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='patch_spells'",
            [],
            |r| r.get(0),
        )?;
        if patch_spells_exists > 0 && has_seq == 0 {
            self.conn.execute_batch("DROP TABLE patch_spells")?;
            self.migrate_schema()?;
        }

        // `drops` gained the server in its *primary key*, for the same reason
        // faction_hits gained the zone and with the same remedy: ALTER TABLE
        // cannot change a key, and every row here comes from a bundle that is
        // replaced wholesale on the next ingest. Keeping the old key would
        // merge two servers' loot tables into one row and let the last one
        // written win — which is exactly the bug this is here to fix, and it
        // would look like data rather than like a mistake.
        let has_server: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('drops') WHERE name = 'server'",
            [],
            |r| r.get(0),
        )?;
        let drops_exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='drops'",
            [],
            |r| r.get(0),
        )?;
        if drops_exists > 0 && has_server == 0 {
            self.conn.execute_batch("DROP TABLE drops")?;
            self.migrate_schema()?;
        }
        // A tooltip reading is taken on a server, and an item's flags are the
        // part that differs most between rulesets. Widened rather than
        // rebuilt: the server is not part of this table's key, because two
        // readings of the same item on two servers are two readings of one
        // item and the page wants to say so.
        self.add_column("servers", "client_ruleset", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("servers", "expansion", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("servers", "true_box", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("servers", "all_access", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("servers", "random_loot", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("servers", "free_trade", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("servers", "observed", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("item_facts_stats", "heroic", "INTEGER")?;
        self.add_column("item_facts", "server", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("item_facts", "ruleset", "TEXT NOT NULL DEFAULT 'standard'")?;

        self.add_column("drop_zones", "zone_base", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("drop_zones", "difficulty", "INTEGER NOT NULL DEFAULT 0")?;
        // The rank group. `line` was doing this job and doing it wrong: it
        // put 2,083 unrelated spells in Knee Strike's progression.
        self.add_column("spells", "upgrade_of", "INTEGER NOT NULL DEFAULT 0")?;
        // The four columns the description sentences quote by name.
        for col in ["recourse", "hate", "hit_number", "max_targets",
                    "endurance", "discipline", "bonus_hate", "aoe_duration"] {
            self.add_column("spells", col, "INTEGER NOT NULL DEFAULT 0")?;
        }
        // How the client's own browser files a spell, and where a port goes.
        // Both are names by the time they get here; the spell file holds
        // numbers into dbstr_us.txt type 5.
        self.add_column("spells", "category", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("spells", "subcategory", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("spells", "teleport_zone", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("spells", "timer_id", "INTEGER NOT NULL DEFAULT 0")?;
        // The list filters on it, the same way it filters on expansion.
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_category ON spells(category)",
        )?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_upgrade
                 ON spells(upgrade_of);",
        )?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_upgrade
                 ON spells(upgrade_of);",
        )?;
        self.add_column("quests", "achievement", "TEXT NOT NULL DEFAULT ''")?;
        self.add_column("quests", "task", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("quests", "weekly", "INTEGER NOT NULL DEFAULT 0")?;
        self.add_column("quests", "expansion", "TEXT NOT NULL DEFAULT ''")?;

        self.add_column("recipes", "product_base_key", "TEXT NOT NULL DEFAULT ''")?;
        self.conn.execute_batch(
            "UPDATE recipes SET product_base_key = lower(trim(product))
              WHERE product_base_key = ''",
        )?;

        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS drops_base   ON drops(base_key);
             CREATE INDEX IF NOT EXISTS vendors_base ON vendors(base_key);
             CREATE INDEX IF NOT EXISTS comps_base   ON recipe_components(base_key);
             CREATE INDEX IF NOT EXISTS recipes_base ON recipes(product_base_key);",
        )?;
        // The expansion an AA arrived in, from the window's Category column.
        // Added rather than rebuilt: the table is a contributor's statement
        // and dropping it would throw away the Legends catalogue to gain a
        // column that is empty for it anyway.
        self.add_column("aa", "expansion", "TEXT NOT NULL DEFAULT ''")?;
        // Which progression a spell belongs to. Quickness, Alacrity,
        // Celerity, Swift Like the Wind, Aanya's Quickening and Wondrous
        // Rapidity are one line; the client numbers them the same in both
        // games. Empty for a spell in no line, which is most of them.
        self.add_column("spells", "line", "TEXT NOT NULL DEFAULT ''")?;
        // Which expansion owns the spell, by the client's own name for it.
        // Empty for the creature and event spells nobody assigned to one.
        self.add_column("spells", "expansion", "TEXT NOT NULL DEFAULT ''")?;
        // Release order, which is the field's own value. Kept so expansions
        // can be listed the way they came out rather than alphabetically or
        // by how many spells they happen to hold.
        self.add_column("spells", "expansion_order", "INTEGER NOT NULL DEFAULT 0")?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_expansion
                 ON spells(expansion);",
        )?;

        // A community item catalogue, held as reference rather than as
        // evidence. Nothing here is anybody's observation, so it is not in a
        // bundle and carries no contributor — it carries a source instead,
        // and the source travels wherever a number from it is shown.
        //
        // Nothing in this table reaches a page on its own. `item_known`
        // decides what is visible, and it asks whether eqdb has met the item
        // some other way. The catalogue explains an item that is already
        // known to exist; it never introduces one.
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS item_catalogue (
                 id          INTEGER NOT NULL,
                 name        TEXT NOT NULL,
                 name_key    TEXT NOT NULL,
                 base_key    TEXT NOT NULL,
                 lore        TEXT NOT NULL,
                 icon        INTEGER NOT NULL,
                 itemtype    INTEGER NOT NULL,
                 slots       INTEGER NOT NULL,
                 size        INTEGER NOT NULL,
                 -- Tenths of a stone, as the file writes it. The client
                 -- shows 7.2 for 72 and so does the page.
                 weight      INTEGER NOT NULL,
                 req_level   INTEGER NOT NULL,
                 rec_level   INTEGER NOT NULL,
                 classes     INTEGER NOT NULL,
                 races       INTEGER NOT NULL,
                 stack_size  INTEGER NOT NULL,
                 -- Two separate facts, not one stronger one. no_drop is the
                 -- standard-server rule; no_drop_fv says it holds on Firiona
                 -- Vie too, where the ruleset otherwise frees no-drop items.
                 no_drop     INTEGER NOT NULL,
                 no_drop_fv  INTEGER NOT NULL,
                 no_rent     INTEGER NOT NULL,
                 magic       INTEGER NOT NULL,
                 attunable   INTEGER NOT NULL,
                 prestige    INTEGER NOT NULL,
                 heirloom    INTEGER NOT NULL,
                 tradeskills INTEGER NOT NULL,
                 stats       TEXT NOT NULL,
                 effects     TEXT NOT NULL,
                 augslots    TEXT NOT NULL,
                 -- The collection's own attribution, carried rather than
                 -- stripped: a number is worth more when it can say who
                 -- established it and when.
                 submitter   TEXT NOT NULL,
                 verified    TEXT NOT NULL,
                 verified_by TEXT NOT NULL,
                 collected   TEXT NOT NULL,
                 source      TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
             CREATE INDEX IF NOT EXISTS item_cat_key
                 ON item_catalogue(base_key);
             CREATE INDEX IF NOT EXISTS item_cat_name
                 ON item_catalogue(name_key);

             -- The catalogue's effects column turned inside out: one row per
             -- item-carries-spell, so a spell page can ask 'what carries
             -- this' with an index lookup.
             --
             -- Derived, not a second source of truth. It is rebuilt in the
             -- same transaction that loads the catalogue and written nowhere
             -- else. The alternative was json_each over the effects column,
             -- which reads and parses all 144,615 rows on every spell page:
             -- 120ms whether or not the spell is on anything, paid by every
             -- spell in the game.
             CREATE TABLE IF NOT EXISTS item_catalogue_effects (
                 spell_id INTEGER NOT NULL,
                 base_key TEXT NOT NULL,
                 name     TEXT NOT NULL,
                 -- worn, click, proc, focus, scroll, bard.
                 kind     TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS item_cat_fx
                 ON item_catalogue_effects(spell_id);",
        )?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_line ON spells(line);",
        )?;

        // achievement_steps was first keyed on the client's index, which is
        // not unique within an achievement. Rebuilt rather than migrated: it
        // is a catalogue, reloaded from the client in one command, so there
        // is nothing in it worth preserving through a schema change.
        let stale_steps: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master
              WHERE type = 'table' AND name = 'achievement_steps'
                AND sql NOT LIKE '%seq%'",
            [],
            |r| r.get(0),
        )?;
        if stale_steps > 0 {
            self.conn.execute_batch("DROP TABLE achievement_steps;")?;
        }

        // The catalogues the client ships, as opposed to what anybody saw.
        //
        // Kept apart from `achievements` and `faction_hits`, which are a
        // contributor's observations and are replaced per contributor. These
        // are replaced per game, the way spells are, because they are not
        // anybody's statement — they are what the client's own tables say
        // exists. The two games ship different ones and never share a row:
        // every key here leads with the game.
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS factions (
                 id       INTEGER NOT NULL,
                 name     TEXT NOT NULL,
                 name_key TEXT NOT NULL,
                 -- Where standing can go. Shown beside a value, because
                 -- 1,100 means little without the 2,000 it is out of.
                 floor    INTEGER NOT NULL,
                 ceiling  INTEGER NOT NULL,
                 category TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
             CREATE INDEX IF NOT EXISTS factions_name ON factions(name_key);

             -- Where standing with a faction starts, for one race, class
             -- or deity. See `FactionModifier`: this was read as a
             -- faction-to-faction ripple and is not one. `who` is a class,
             -- race or deity id and `kind` says which, so a reader does not
             -- have to know the id ranges to group them.
             CREATE TABLE IF NOT EXISTS faction_modifiers (
                 faction  INTEGER NOT NULL,
                 who      INTEGER NOT NULL,
                 who_name TEXT NOT NULL,
                 kind     TEXT NOT NULL,
                 adjust   INTEGER NOT NULL,
                 PRIMARY KEY (faction, who)
             );
             -- The misreading it replaces. Dropped rather than left behind:
             -- the client file rebuilds this wholesale on every load, so
             -- there is nothing in it worth keeping and a stale table under
             -- a wrong name is exactly what caused the confusion.
             DROP TABLE IF EXISTS faction_effects;

             CREATE TABLE IF NOT EXISTS achievement_catalogue (
                 id          INTEGER NOT NULL,
                 name        TEXT NOT NULL,
                 name_key    TEXT NOT NULL,
                 description TEXT NOT NULL,
                 points      INTEGER NOT NULL,
                 category    TEXT NOT NULL,
                 -- JSON: the category and everything above it, so a page can
                 -- show where something sits without climbing the tree.
                 path        TEXT NOT NULL,
                 PRIMARY KEY (id)
             );
             CREATE INDEX IF NOT EXISTS ach_cat
                 ON achievement_catalogue(category);
             CREATE INDEX IF NOT EXISTS ach_name
                 ON achievement_catalogue(name_key);

             CREATE TABLE IF NOT EXISTS achievement_steps (
                 achievement INTEGER NOT NULL,
                 -- Position within the achievement, assigned here. The
                 -- client's own index is not unique: Epic 1.0 numbers both
                 -- \"Obtain Earthcaller\" and \"Obtain Swiftwind\" as 1, being
                 -- different classes' epics under one achievement. Keying on
                 -- it dropped 225 real requirements without a word.
                 seq         INTEGER NOT NULL,
                 idx         INTEGER NOT NULL,
                 kind        TEXT NOT NULL,
                 value       INTEGER NOT NULL,
                 text        TEXT NOT NULL,
                 PRIMARY KEY (achievement, seq)
             );",
        )?;
        self.spell_search_index()?;
        Ok(())
    }

    /// What makes the spell list quick.
    ///
    /// Two problems, measured rather than guessed at. Browsing with no search
    /// term spent 18ms sorting 34,000 rows and another 14ms counting them,
    /// because the ORDER BY leads with an expression and no index could serve
    /// it. Searching spent 17ms twice over on `name_key LIKE '%x%'`, which no
    /// ordinary index can help at all — a leading wildcard has nothing to
    /// seek to.
    ///
    /// The index answers the first by matching the ORDER BY exactly, the
    /// expression included, so the sort disappears and the count reads the
    /// index instead of the table. The trigram index answers the second: it
    /// is the one kind that can find a substring.
    ///
    /// Together they cost about 18MB and take the page's SQL from 35ms to 7.
    fn spell_search_index(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS spells_browse ON spells(class_count, (CASE WHEN min_level = 0 OR min_level >= 250 THEN 1 ELSE 0 END),
                 min_level DESC, name, id);

             CREATE VIRTUAL TABLE IF NOT EXISTS spells_fts USING fts5(
                 name_key, content='spells', content_rowid='rowid',
                 tokenize='trigram');

             -- External content: the index holds no copy of the text, only
             -- the trigrams, and these keep it level with the table. Written
             -- as triggers rather than as a rebuild step after ingest so
             -- there is nothing anybody can forget to run.
             CREATE TRIGGER IF NOT EXISTS spells_fts_ai AFTER INSERT ON spells BEGIN
                 INSERT INTO spells_fts(rowid, name_key) VALUES (new.rowid, new.name_key);
             END;
             CREATE TRIGGER IF NOT EXISTS spells_fts_ad AFTER DELETE ON spells BEGIN
                 INSERT INTO spells_fts(spells_fts, rowid, name_key)
                 VALUES ('delete', old.rowid, old.name_key);
             END;
             CREATE TRIGGER IF NOT EXISTS spells_fts_au AFTER UPDATE ON spells BEGIN
                 INSERT INTO spells_fts(spells_fts, rowid, name_key)
                 VALUES ('delete', old.rowid, old.name_key);
                 INSERT INTO spells_fts(rowid, name_key) VALUES (new.rowid, new.name_key);
             END;",
        )?;

        // Build it once, for a database whose spells were loaded before any
        // of this existed. The triggers keep it level from then on.
        //
        // The emptiness test reads the shadow table and not the virtual one.
        // `SELECT COUNT(*) FROM spells_fts` looks like the obvious question
        // and is not: an external-content index has no rows of its own, so
        // that count is proxied straight through to `spells`. It answered
        // 144,926 against a completely empty index, the backfill never ran,
        // and every search returned nothing — quietly, because an empty index
        // and a genuine miss look identical from the query side.
        //
        // `spells_fts_data` is the index itself. Unbuilt it holds two rows,
        // the config and the structure; built, it holds thousands.
        let built: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM spells_fts_data", [], |r| r.get(0))
            .unwrap_or(0);
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM spells", [], |r| r.get(0))?;
        if built <= 2 && total > 0 {
            // FTS5's own repopulate-from-content, rather than an INSERT of
            // our own: it is the operation this situation is named for, and
            // it heals an index left half-made as readily as it fills a new
            // one. About a second and a half for 145,000 names.
            self.conn
                .execute_batch("INSERT INTO spells_fts(spells_fts) VALUES('rebuild');")?;
        }
        Ok(())
    }

    fn add_column(&self, table: &str, column: &str, decl: &str) -> Result<()> {
        let present: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
            params![column],
            |r| r.get(0),
        )?;
        if present == 0 {
            self.conn
                .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- ingest

    /// Replace everything `bundle.contributor` has previously asserted with
    /// what this bundle says.
    ///
    /// The whole substitution is one transaction: a bundle that fails halfway
    /// leaves the site exactly as it was, rather than with a contributor's
    /// facts deleted and not yet replaced.
    pub fn ingest(&mut self, bundle: &Bundle, id: &str, now: i64) -> Result<IngestStats> {
        bundle.check_version()?;
        let who = bundle.contributor.trim();
        anyhow::ensure!(!who.is_empty(), "bundle has no contributor");
        // Before anything is deleted. Ingest replaces everything this
        // contributor previously asserted, so a bundle from the wrong game
        // would cost them all of it on its way to being refused — and the two
        // games are indistinguishable line by line, so this is the only place
        // the question can still be asked. See `Bundle::check_game`.
        bundle.check_game()?;

        let tx = self.conn.transaction()?;
        let mut stats = IngestStats::default();

        for table in CONTRIBUTED_TABLES {
            let n = tx.execute(&format!("DELETE FROM {table} WHERE contributor = ?1"), params![who])?;
            stats.replaced += n;
        }

        for l in &bundle.logs {
            tx.execute(
                "INSERT OR REPLACE INTO logs (contributor, id, character, server, bytes, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![who, l.id, l.character, l.server, l.bytes as i64, l.last_seen],
            )?;
            stats.logs += 1;
        }

        for d in &bundle.drops {
            tx.execute(
                "INSERT OR REPLACE INTO drops
                 (contributor, server, ruleset, item, item_key, base_key, npc,
                 npc_key, zones, looted, quantity, first_seen, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![who, d.server.to_lowercase(),
                    if d.ruleset.is_empty() { "standard" } else { &d.ruleset },
                    d.item, key(&d.item), base_key(&d.item), d.npc, key(&d.npc),
                    d.zones
                        .iter()
                        .filter(|z| !not_a_zone(z))
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("|"),
                    d.looted as i64, d.quantity as i64,
                    d.first_seen, d.last_seen
                ],
            )?;
            stats.drops += 1;

            for z in d.zones.iter().filter(|z| !not_a_zone(z)) {
                let parsed = norrlog_core::zone::Zone::parse(z);
                tx.execute(
                    "INSERT OR REPLACE INTO drop_zones
                     (contributor, item_key, npc_key, zone, zone_key, zone_base,
                     difficulty)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![who, key(&d.item), key(&d.npc), z, key(z),
                            key(&parsed.name), parsed.difficulty],
                )?;
            }
        }

        for k in &bundle.kills {
            tx.execute(
                "INSERT OR REPLACE INTO kills (contributor, npc, npc_key, kills)
                 VALUES (?1,?2,?3,?4)",
                params![who, k.npc, key(&k.npc), k.kills as i64],
            )?;
            stats.kills += 1;
        }

        for v in &bundle.vendors {
            tx.execute(
                "INSERT OR REPLACE INTO vendors
                 (contributor, item, item_key, base_key, merchant, merchant_key,
                 zone, unit_copper, bought, quoted, last_bought)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![who, v.item, key(&v.item), base_key(&v.item), v.merchant, key(&v.merchant),
                    // The price is still a fact if the zone was a notice; only
                    // the place is unknown.
                    if not_a_zone(&v.zone) { "" } else { v.zone.as_str() },
                    v.unit_copper as i64, v.bought as i64, v.quoted as i64,
                    v.last_bought
                ],
            )?;
            stats.vendors += 1;
        }

        for c in &bundle.creatures {
            // A creature filed under a notice is filed in the wrong zone, not
            // in a new one: these were Commonlands mobs. Dropping the row
            // loses the sighting; keeping it invents a place. It is skipped,
            // and the same creature seen in a real zone still lands.
            if not_a_zone(&c.zone) {
                continue;
            }
            let (zk, nk, mode) = (key(&c.zone), key(&c.name), c.mode.as_str());
            tx.execute(
                "INSERT OR REPLACE INTO creatures
                 (contributor, name, name_key, zone, zone_key, mode, difficulty,
                 kills, deaths_to_it, health_samples, health_min, health_median,
                 health_max, max_hit, first_seen, last_seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                params![who, c.name, nk, c.zone, zk, mode, c.difficulty,
                    c.kills as i64, c.deaths_to_it as i64, c.health_samples as i64,
                    c.health_min as i64, c.health_median as i64, c.health_max as i64,
                    c.max_hit as i64, c.first_seen, c.last_seen
                ],
            )?;
            stats.creatures += 1;

            for m in &c.melee {
                tx.execute(
                    "INSERT OR REPLACE INTO creature_melee
                     (contributor, name_key, zone_key, mode, difficulty, character,
                     level, stance, swings, hits, misses, avoided, damage, max_hit)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                    params![who, nk, zk, mode, c.difficulty, m.character,
                        m.level, m.stance, m.swings as i64, m.hits as i64,
                        m.misses as i64, m.avoided as i64, m.damage as i64,
                        m.max_hit as i64
                    ],
                )?;
            }
        }

        for r in &bundle.recipes {
            let id = recipe_id(r);
            tx.execute(
                "INSERT OR REPLACE INTO recipes
                 (contributor, id, product, product_key, product_base_key,
                 skill, skill_key, yields, trivial, containers,
                 notes, has_components)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![who, id, r.product, key(&r.product),
                    base_key(&r.product), r.skill,
                    key(&r.skill), r.yields, r.trivial, r.containers.join("|"),
                    r.notes.join("\n"), r.components.is_some() as i64
                ],
            )?;
            stats.recipes += 1;

            if let Some(cs) = &r.components {
                for c in cs {
                    // A recipe listing the same item twice is folded rather
                    // than dropped: the quantities are what matters.
                    tx.execute(
                        "INSERT INTO recipe_components
                         (contributor, recipe_id, item, item_key, base_key, qty, vendor)
                         VALUES (?1,?2,?3,?4,?5,?6,?7)
                         ON CONFLICT(contributor, recipe_id, item_key)
                         DO UPDATE SET qty = qty + excluded.qty",
                        params![who, id, c.item, key(&c.item), base_key(&c.item), c.qty, c.vendor as i64
                        ],
                    )?;
                }
            }
        }

        for q in &bundle.quests {
            let nk = key(&q.name);
            tx.execute(
                "INSERT OR REPLACE INTO quests
                 (contributor, name, name_key, giver, zone, zone_key, classes,
                 start, steps, items, reward, notes, dialogue, source, task,
                 weekly, updated, achievement, expansion)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![who, q.name, nk, q.giver, q.zone, key(&q.zone),
                    q.classes.join("|"), q.start,
                    serde_json::to_string(&q.steps)?,
                    serde_json::to_string(&q.items)?,
                    q.reward, q.notes,
                    serde_json::to_string(&q.dialogue)?,
                    q.source, q.task as i64, q.weekly as i64, q.updated,
                    q.achievement, q.expansion
                ],
            )?;
            stats.quests += 1;

            // "Metal Bits ×400" names an item and a count in one string. Only
            // the item is indexed; the count stays in the displayed text,
            // because parsing it into a number would invent a precision the
            // walkthrough's prose does not claim.
            for entry in &q.items {
                let item = entry
                    .split(['×', 'x'])
                    .next()
                    .unwrap_or(entry)
                    .trim()
                    .trim_end_matches(',');
                if item.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO quest_items
                     (contributor, name_key, item, base_key)
                     VALUES (?1,?2,?3,?4)",
                    params![who, nk, item, base_key(item)],
                )?;
            }
        }

        for f in &bundle.item_facts {
            // A reading that fails its own arithmetic is refused rather than
            // stored with a warning nobody will read.
            let problems = crate::items::check(f);
            if !problems.is_empty() {
                anyhow::bail!(
                    "item facts for {:?} ({}): {}",
                    f.item,
                    if f.evidence.is_empty() { "no evidence given" } else { &f.evidence },
                    problems.iter().map(|p| p.to_string()).collect::<Vec<_>>().join("; ")
                );
            }
            let bk = base_key(&f.item);
            tx.execute(
                "INSERT OR REPLACE INTO item_facts
                 (contributor, server, ruleset, item, base_key, source, evidence,
                 flags, classes, races, slot, size, weight, skill, base_dmg,
                 delay, dmg_bon, ratio, effects, note, lore, value_copper,
                 unmodified)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
                params![who, f.server.to_lowercase(),
                    if f.ruleset.is_empty() { "standard" } else { &f.ruleset },
                    f.item, bk, f.source, f.evidence,
                    f.flags.join("|"), f.classes.join("|"), f.races.join("|"), f.slot,
                    f.size, f.weight, f.skill, f.base_dmg, f.delay, f.dmg_bon, f.ratio,
                    serde_json::to_string(&f.effects)?, f.note, f.lore,
                    f.value_copper.map(|v| v as i64),
                    f.unmodified
                ],
            )?;
            stats.item_facts += 1;
            for line in &f.effects {
                let Some(e) = crate::spells::parse_effect(line) else { continue };
                tx.execute(
                    "INSERT OR REPLACE INTO item_effects
                     (contributor, item, base_key, kind, spell, spell_key, detail)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![who, f.item, bk, e.kind.label(), e.spell,
                        key(&e.spell), e.detail
                    ],
                )?;
            }
            for a in &f.augments {
                tx.execute(
                    "INSERT OR REPLACE INTO item_augments
                     (contributor, base_key, slot, item, source_key)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![who, bk, a.slot, a.item,
                            exaltation_source_key(&a.item)],
                )?;
            }
            for st in &f.stats {
                tx.execute(
                    "INSERT OR REPLACE INTO item_facts_stats
                     (contributor, base_key, name, value, heroic)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![who, bk, st.name, st.value, st.heroic],
                )?;
            }
        }

        for (_, h) in merge_faction(&bundle.faction_hits) {
            tx.execute(
                "INSERT OR REPLACE INTO faction_hits
                 (contributor, creature, creature_key, zone, zone_key, faction,
                 faction_key, adjustments, kills)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![who, h.creature, key(&h.creature), h.zone, key(&h.zone),
                    h.faction, key(&h.faction), serde_json::to_string(&h.adjustments)?,
                    h.kills as i64
                ],
            )?;
            stats.faction_hits += 1;
        }

        for t in &bundle.turnins {
            tx.execute(
                "INSERT OR REPLACE INTO turnins
                 (contributor, npc, npc_key, item, base_key, faction,
                 faction_key, adjustments, offered, handins)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![who, t.npc, key(&t.npc), t.item, base_key(&t.item),
                    t.faction, key(&t.faction), serde_json::to_string(&t.adjustments)?,
                    t.offered as i64, t.handins as i64
                ],
            )?;
            stats.turnins += 1;
        }

        for i in &bundle.item_ids {
            tx.execute(
                "INSERT OR REPLACE INTO item_ids
                 (contributor, item, base_key, item_id)
                 VALUES (?1,?2,?3,?4)",
                params![who, i.item, base_key(&i.item), i.item_id],
            )?;
            stats.item_ids += 1;
        }

        for m in &bundle.markers {
            tx.execute(
                "INSERT OR REPLACE INTO markers
                 (contributor, name, name_key, zone_short, x, y, z, kind)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                // The display name is what was hailed, article and all; the
                // key drops it. `canonical_npc` is the parser's own rule
                // rather than a second copy of it here, which is what makes
                // a marker for "a shadowknight" find the creature page the
                // parser filed under "shadowknight".
                params![who, m.name,
                        key(norrlog_core::drops::canonical_npc(&m.name)),
                        m.zone_short, m.x, m.y, m.z, m.kind],
            )?;
            stats.markers += 1;
        }

        // The registry is not contributor-keyed and is not cleared with a
        // contributor's rows: which ruleset Mischief plays by is a fact about
        // the game. Two bundles asserting it agree or one of them is wrong,
        // and REPLACE keeps the newest statement either way.
        for sv in &bundle.servers {
            tx.execute(
                "INSERT OR REPLACE INTO servers
                 (server, display, ruleset, client_ruleset, expansion, true_box,
                 all_access, random_loot, free_trade, observed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![sv.server.to_lowercase(),
                        if sv.display.is_empty() { &sv.server } else { &sv.display },
                        sv.ruleset, sv.client_ruleset, sv.expansion,
                        sv.true_box as i64, sv.all_access as i64,
                        sv.random_loot as i64, sv.free_trade as i64,
                        sv.observed as i64],
            )?;
        }
        // The expansion list is a catalogue, so a bundle that carries one
        // replaces it rather than adding to it. Adding left every spelling the
        // catalogue ever used standing beside the client's -- "Kunark" next to
        // "Ruins of Kunark" at the same place in release order -- and a zone
        // filed under both.
        if !bundle.expansions.is_empty() {
            tx.execute("DELETE FROM expansions", [])?;
            tx.execute("DELETE FROM expansion_zones", [])?;
        }
        for e in &bundle.expansions {
            tx.execute(
                "INSERT OR REPLACE INTO expansions (name, sort_order)
                 VALUES (?1,?2)",
                params![e.name, e.sort_order],
            )?;
        }
        for z in &bundle.expansion_zones {
            tx.execute(
                "INSERT OR REPLACE INTO expansion_zones (expansion, zone, zone_key)
                 VALUES (?1,?2,?3)",
                params![z.expansion, z.zone, key(&z.zone)],
            )?;
        }

        for r in &bundle.rulesets {
            tx.execute(
                "INSERT OR REPLACE INTO rulesets (id, display, note, random_loot)
                 VALUES (?1,?2,?3,?4)",
                params![r.id, r.display, r.note, r.random_loot as i64],
            )?;
        }

        for z in &bundle.zone_shortnames {
            tx.execute(
                "INSERT OR REPLACE INTO zone_shortnames
                 (contributor, zone, zone_key, zone_short)
                 VALUES (?1,?2,?3,?4)",
                params![who, z.zone, key(&z.zone), z.zone_short],
            )?;
        }

        for c in &bundle.considers {
            tx.execute(
                "INSERT OR REPLACE INTO considers
                 (contributor, creature, creature_key, levels, rare, considers)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![who, c.creature, key(&c.creature),
                        serde_json::to_string(&c.levels)?, c.rare as i64, c.considers as i64],
            )?;
            stats.considers += 1;
        }

        for a in &bundle.achievements {
            tx.execute(
                "INSERT INTO achievements
                 (contributor, name, name_key, category, requirements)
                 VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(contributor, name_key) DO UPDATE SET
                   -- A row from the achievement window knows what a row from
                   -- a log line cannot, so detail is only ever added. The
                   -- reverse order of ingest must not blank it again.
                   category = CASE WHEN excluded.category = ''
                                   THEN category ELSE excluded.category END,
                   requirements = CASE WHEN excluded.requirements = '[]'
                                       THEN requirements ELSE excluded.requirements END",
                params![who, a.name, key(&a.name), a.category,
                    serde_json::to_string(&a.requirements)?
                ],
            )?;
            stats.achievements += 1;
        }

        for r in &bundle.observed_recipes {
            let (pk, sk) = (key(&r.product), key(&r.skill));
            tx.execute(
                "INSERT OR REPLACE INTO observed_recipes
                 (contributor, product, product_key, base_key, skill, skill_key,
                 basis, combines, costed, successes, failures, unpriced)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![who, r.product, pk, base_key(&r.product), r.skill, sk,
                    r.basis, r.combines as i64, r.costed as i64, r.successes as i64,
                    r.failures as i64, r.unpriced.join("|")
                ],
            )?;
            stats.observed_recipes += 1;

            for c in &r.components {
                tx.execute(
                    "INSERT OR REPLACE INTO observed_components
                     (contributor, product_key, skill_key, item, item_key, base_key,
                     per_combine)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![who, pk, sk, c.item, key(&c.item), base_key(&c.item),
                        c.per_combine
                    ],
                )?;
            }
        }

        for a in &bundle.aa {
            tx.execute(
                "INSERT INTO aa
                 (contributor, name, name_key, category, class, ranks, costs,
                 description, requirements, ability_id, rank_descriptions,
                 expansion)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                 ON CONFLICT(contributor, name_key) DO UPDATE SET
                   class = CASE
                     WHEN excluded.class = '' THEN class
                     WHEN class = '' THEN excluded.class
                     WHEN instr('|' || class || '|', '|' || excluded.class || '|') > 0
                       THEN class
                     ELSE class || '|' || excluded.class
                   END",
                params![who, a.name, aa_key(&a.name), a.category, a.class, a.ranks,
                    serde_json::to_string(&a.costs)?, a.description, a.requirements,
                    a.ability_id.map(|v| v as i64),
                    serde_json::to_string(&a.rank_descriptions)?,
                    a.expansion
                ],
            )?;
        }
        // Counted from the table rather than the loop: an ability tabled once
        // per class merges into a single row, so attempts and rows differ and
        // the caller wants to know the difference.
        if !bundle.aa.is_empty() {
            stats.aa = tx.query_row(
                "SELECT COUNT(*) FROM aa WHERE contributor = ?1",
                params![who],
                |r| r.get::<_, i64>(0),
            )? as usize;
        }

        for o in &bundle.aa_observed {
            tx.execute(
                "INSERT OR REPLACE INTO aa_observed
                 (contributor, ability, name_key, rank, invested, observations)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![who, o.ability, aa_key(&o.ability), o.rank, o.invested,
                    o.observations
                ],
            )?;
        }

        for t in &bundle.recipe_tools {
            tx.execute(
                "INSERT OR REPLACE INTO recipe_tools (contributor, item_key) VALUES (?1,?2)",
                params![who, key(t)],
            )?;
        }

        tx.execute(
            "INSERT OR REPLACE INTO bundles
             (id, contributor, generator, generated_at, ingested_at, note)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, who, bundle.generator, bundle.generated_at, now, bundle.note],
        )?;

        tx.commit()?;
        // The list is derived from what just changed.
        self.rebuild_item_index()?;
        Ok(stats)
    }

    /// Remove everything a contributor asserted, as though they had never
    /// contributed at all.
    ///
    /// This is not the same as ingesting an empty bundle. Ingest clears a
    /// contributor's rows on the way to writing new ones and records the
    /// bundle that did it; this clears them and takes the contributor out of
    /// the ledger too, so nothing anywhere still names them.
    ///
    /// Returns how many rows went, which is the only honest report available:
    /// there is no way to say afterwards what was lost, because the point is
    /// that it is gone.
    ///
    /// # When this is the right thing
    ///
    /// A contributor is a claim about who observed what, and removing one
    /// throws away observations. That is correct only when the observations
    /// themselves are wrong -- a dump taken through a since-fixed importer,
    /// say -- and not merely redundant. Anything a retired contributor knew
    /// that no live one does has to be folded into a real source *first*, or
    /// this quietly loses it.
    pub fn forget(&mut self, who: &str) -> Result<usize> {
        anyhow::ensure!(!who.trim().is_empty(), "no contributor named");
        let tx = self.conn.transaction()?;
        let mut gone = 0;
        for table in CONTRIBUTED_TABLES {
            gone += tx.execute(
                &format!("DELETE FROM {table} WHERE contributor = ?1"),
                params![who],
            )?;
        }
        // Last, and only once the rows it accounted for are actually gone.
        gone += tx.execute("DELETE FROM bundles WHERE contributor = ?1", params![who])?;
        tx.commit()?;
        self.rebuild_item_index()?;
        Ok(gone)
    }

    // ----------------------------------------------------------------- pages

    pub fn census(&self) -> Result<Census> {
        let one = |sql: &str| -> Result<i64> {
            Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
        };
        Ok(Census {
            // Counted per base item, not per grade: eleven grades of one
            // dagger are one item the database knows about, not eleven.
            // Observed: looted, bought or crafted by somebody. Deliberately
            // not the catalogue, which is the `items_listed` count below.
            items: one("SELECT COUNT(*) FROM (SELECT base_key FROM drops
                        UNION SELECT base_key FROM vendors
                        UNION SELECT product_base_key FROM recipes)")?,
            // What `/items` will actually offer, so the two sit together and
            // a reader of the API cannot mistake one for the other.
            items_listed: one("SELECT COUNT(*) FROM (
                        SELECT base_key FROM drops
                        UNION SELECT base_key FROM vendors
                        UNION SELECT product_base_key FROM recipes
                        UNION SELECT base_key FROM item_facts
                        UNION SELECT base_key FROM item_catalogue)")?,
            creatures: one("SELECT COUNT(DISTINCT npc_key) FROM
                            (SELECT npc_key FROM kills
                             UNION SELECT npc_key FROM drops
                             UNION SELECT name_key AS npc_key FROM creatures)")?,
            zones: one("SELECT COUNT(*) FROM (SELECT zone_key FROM creatures
                        UNION SELECT zone_key FROM drop_zones)")?,
            recipes: one("SELECT COUNT(DISTINCT id) FROM recipes")?,
            drop_sightings: one("SELECT COALESCE(SUM(looted), 0) FROM drops")?,
            kills: one("SELECT COALESCE(SUM(kills), 0) FROM kills")?,
            // Counted through the same gate as the pages, or a total says
            // 97 while the list shows 3.
            quests: one(&format!(
                "SELECT COUNT(*) FROM (SELECT DISTINCT q.name_key
                 FROM quests q WHERE 1=1{})",
                self.published_only()
            ))?,
            contributors: one("SELECT COUNT(DISTINCT contributor) FROM bundles")?,
            logs: one("SELECT COUNT(*) FROM logs")?,
        })
    }


    pub fn sections(&self) -> Result<Sections> {
        let one = |sql: &str| -> Result<i64> {
            Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
        };
        Ok(Sections {
            servers: one("SELECT COUNT(*) FROM servers")?,
            expansions: one("SELECT COUNT(*) FROM expansions")?,
            // The same table `items` pages through, so the card and the page
            // cannot disagree by construction rather than by both being
            // maintained. It was three short even before the catalogue
            // arrived, because it never counted item_facts.
            items: one("SELECT COUNT(*) FROM item_index")?,
            creatures: one(
                "SELECT COUNT(*) FROM (
                    SELECT npc_key FROM kills
                    UNION SELECT name_key FROM creatures)",
            )?,
            zones: one(
                "SELECT COUNT(*) FROM (
                    SELECT zone_key FROM creatures
                    UNION SELECT zone_key FROM drop_zones)",
            )?,
            recipes: one(
                "SELECT (SELECT COUNT(DISTINCT id) FROM recipes)
                      + (SELECT COUNT(*) FROM (SELECT DISTINCT product_key, skill_key
                           FROM observed_recipes))",
            )?,
            quests: one(&format!(
                "SELECT COUNT(DISTINCT q.name_key) FROM quests q WHERE 1=1{}",
                self.published_only()
            ))?,
            aa: one(
                "SELECT COUNT(*) FROM (
                    SELECT name_key FROM aa
                    UNION SELECT name_key FROM aa_observed)",
            )?,
            // Both halves, the way aa already counts both. These counted
            // only what was observed, so EverQuest's nav offered no
            // Achievements link while its page held 6,574 of them: the
            // catalogue was loaded and the menu had never heard of it.
            // The catalogue counted by its own id, plus whatever was seen
            // and is not in it. Unioning on the name instead undercounts by
            // exactly the duplicates — sixteen classes' "Epic 1.0" is one
            // name and sixteen achievements — so the card said 6,365 where
            // the page it linked to said 6,574.
            achievements: one(
                "SELECT (SELECT COUNT(*) FROM achievement_catalogue)
                      + (SELECT COUNT(*) FROM (
                            SELECT DISTINCT name_key FROM achievements
                             WHERE name_key NOT IN
                               (SELECT name_key FROM achievement_catalogue)))",
            )?,
            factions: one(
                "SELECT (SELECT COUNT(*) FROM factions)
                      + (SELECT COUNT(*) FROM (
                            SELECT faction_key FROM faction_hits
                            UNION SELECT faction_key FROM turnins
                            EXCEPT SELECT name_key FROM factions))",
            )?,
            spells: one("SELECT COUNT(*) FROM spells")?,
            patches: one("SELECT COUNT(*) FROM patches")?,
            events: one("SELECT COUNT(*) FROM calendar")?,
        })
    }


    pub fn bundles(&self) -> Result<Vec<BundleRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, contributor, generator, generated_at, ingested_at, note
             FROM bundles ORDER BY ingested_at DESC",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(BundleRecord {
                    id: r.get(0)?,
                    contributor: r.get(1)?,
                    generator: r.get(2)?,
                    generated_at: r.get(3)?,
                    ingested_at: r.get(4)?,
                    note: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Who has contributed, one row each.
    ///
    /// Not one row an upload, which is what `bundles` holds and what this
    /// page used to show. Ingest is a substitution: everything a contributor
    /// previously asserted is replaced by their latest bundle, so of one
    /// person's twenty-three uploads exactly one is live and the other
    /// twenty-two are history. Listing them all read as twenty-three
    /// contributions where the honest count is the number of people, and it
    /// buried the two other contributors under a wall of one person's
    /// repeated exports.
    ///
    /// The uploads are still counted, as `updates`, because "has sent
    /// twenty-three exports since March" is a true and useful thing to say
    /// about somebody. It is just not twenty-three contributions.
    pub fn contributors(&self) -> Result<Vec<ContributorRecord>> {
        // `note` and `generator` are bare columns beside a MAX aggregate,
        // which SQLite defines as coming from the row the MAX was found on —
        // so they describe the most recent upload rather than an arbitrary
        // one. That is the whole reason this is not a correlated subquery.
        let mut stmt = self.conn.prepare(
            "SELECT contributor, COUNT(*), MIN(ingested_at), MAX(ingested_at),
                    note, generator
             FROM bundles
             GROUP BY contributor
             ORDER BY MAX(ingested_at) DESC",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(ContributorRecord {
                    contributor: r.get(0)?,
                    updates: r.get(1)?,
                    first_at: r.get(2)?,
                    last_at: r.get(3)?,
                    note: r.get(4)?,
                    generator: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Name search across everything that has a page.
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<Hit>> {
        let like = format!("%{}%", key(q));
        let mut stmt = self.conn.prepare(
            // Items collapse to their base grade: a search for "fine steel
            // dagger" should offer one item, not the same item eleven times
            // under eleven grades that all lead to the same page.
            "SELECT kind, name, n FROM (
                SELECT 'item' AS kind, MIN(item) AS name, SUM(looted) AS n, base_key AS k
                  FROM drops WHERE base_key LIKE ?1 GROUP BY base_key
                UNION ALL
                SELECT 'item', MIN(item), SUM(bought), base_key
                  FROM vendors WHERE base_key LIKE ?1
                   AND base_key NOT IN (SELECT base_key FROM drops)
                 GROUP BY base_key
                UNION ALL
                SELECT 'item', MIN(product), 0, product_base_key
                  FROM recipes WHERE product_base_key LIKE ?1
                   AND product_base_key NOT IN (SELECT base_key FROM drops)
                   AND product_base_key NOT IN (SELECT base_key FROM vendors)
                 GROUP BY product_base_key
                UNION ALL
                -- The catalogue, last of the item sources and scored zero, so
                -- an item this site has actually seen outranks one it has
                -- only read about. Every name here has a page now.
                SELECT 'item', MIN(name), 0, base_key
                  FROM item_catalogue WHERE base_key LIKE ?1
                   AND base_key NOT IN (SELECT base_key FROM drops)
                   AND base_key NOT IN (SELECT base_key FROM vendors)
                   AND base_key NOT IN (SELECT product_base_key FROM recipes)
                 GROUP BY base_key
                UNION ALL
                SELECT 'creature', npc, SUM(kills), npc_key
                  FROM kills WHERE npc_key LIKE ?1 GROUP BY npc_key
                UNION ALL
                SELECT 'zone', zone, SUM(kills), zone_key
                  FROM creatures WHERE zone_key LIKE ?1 GROUP BY zone_key
                UNION ALL
                SELECT 'zone', zone, 0, zone_key
                  FROM drop_zones WHERE zone_key LIKE ?1
                   AND zone_key NOT IN (SELECT zone_key FROM creatures)
                 GROUP BY zone_key
             )
             ORDER BY n DESC, name ASC LIMIT ?2",
        )?;
        let v = stmt
            .query_map(params![like, limit as i64], |r| {
                let kind: String = r.get(0)?;
                let name: String = r.get(1)?;
                // The grouped row may have been named by a graded spelling if
                // no ungraded one exists; the result should still read as the
                // item, which is what the page it links to is titled.
                                Ok(Hit { kind, name, weight: r.get::<_, Option<i64>>(2)?.unwrap_or(0) })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Everything the site knows about one item.
    ///
    /// Returns `None` only when no table mentions it at all — an item that is
    /// solely a recipe component still has a page, because "what is this for"
    /// is a real question.
    /// Everything known about one item, all of its grades together.
    ///
    /// The lookup key is the *base* name, so `Fine Steel Dagger +2` and
    /// `Fine Steel Dagger` reach the same page — they are the same item, and
    /// splitting them would leave eleven thinly-attested pages where there is
    /// one well-attested item. Which grade a given sighting was stays on the
    /// row, since that is real information and the page shows it.
    pub fn item(&self, name: &str, ruleset: Option<&str>)
        -> Result<Option<ItemPage>> {
        let (rs, rs_bind) = ruleset_filter("d.", 2, ruleset);
        let k = base_key(name);

        // Display name: the spelling as the data actually wrote it. The
        // ordering used to prefer an ungraded row, so a title did not inherit
        // a "+2" that belonged to one sighting; with no grades the sources are
        // ranked instead, and the catalogue comes last because the ones above
        // it are how somebody who met the item wrote it down.
        let display: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM (
                    SELECT item AS name, 0 AS rank FROM drops WHERE base_key=?1
                    UNION ALL SELECT item, 0 FROM vendors WHERE base_key=?1
                    UNION ALL SELECT product, 0 FROM recipes
                       WHERE product_base_key=?1
                    UNION ALL SELECT item, 0 FROM recipe_components WHERE base_key=?1
                    -- An item nobody has looted or crafted still has a page
                    -- when somebody has photographed its tooltip.
                    UNION ALL SELECT item, 0 FROM item_facts
                       WHERE base_key=?1
                    -- Or when a character was simply carrying it. An
                    -- inventory dump is an observation like any other: the
                    -- item was in somebody's bags, which is as good a reason
                    -- for a page as having watched it drop.
                    UNION ALL SELECT item, 0 FROM item_ids
                       WHERE base_key=?1
                    -- Or when the catalogue is the only thing that knows it.
                    -- Ranked last, so every spelling above wins the title.
                    UNION ALL SELECT name, 1 FROM item_catalogue
                       WHERE base_key=?1
                 ) ORDER BY rank ASC LIMIT 1",
                params![k],
                |r| r.get(0),
            )
            .optional()?;
        let Some(display) = display else { return Ok(None) };
        // Whatever spelling won, the page is titled with the base item.
        let display = display;

        // Grouped by creature *and* grade: one creature commonly drops several
        // grades, and collapsing them would hide which.
        let mut stmt = self.conn.prepare(
            &format!("SELECT d.npc,
                    group_concat(d.zones, '|'),
                    SUM(d.looted),
                    SUM(d.quantity),
                    MIN(d.first_seen),
                    MAX(d.last_seen),
                    COUNT(DISTINCT d.contributor),
                    (SELECT COALESCE(SUM(k.kills), 0) FROM kills k
                      WHERE k.npc_key = d.npc_key),
                    0
             FROM drops d
             WHERE d.base_key = ?1{rs}
             GROUP BY d.npc_key
             ORDER BY SUM(d.looted) DESC"),
        )?;
        let mut bind: Vec<&dyn rusqlite::ToSql> = vec![&k];
        if let Some(v) = &rs_bind {
            bind.push(v);
        }
        let sources = stmt
            .query_map(bind.as_slice(), |r| {
                let zones: Option<String> = r.get(1)?;
                Ok(DropSource {
                    npc: r.get(0)?,
                    zones: split_zones(zones.as_deref().unwrap_or_default()),
                    looted: r.get::<_, i64>(2)? as u64,
                    quantity: r.get::<_, i64>(3)? as u64,
                    first_seen: r.get(4)?,
                    last_seen: r.get(5)?,
                    contributors: r.get::<_, i64>(6)? as u64,
                    kills: r.get::<_, i64>(7)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut stmt = self.conn.prepare(
            "SELECT merchant, zone, unit_copper, SUM(bought), MAX(last_bought),
                    COALESCE(SUM(quoted), 0)
             FROM vendors WHERE base_key = ?1
             GROUP BY merchant_key ORDER BY unit_copper ASC",
        )?;
        let vendors = stmt
            .query_map(params![k], |r| {
                Ok(VendorPrice {
                    merchant: r.get(0)?,
                    zone: r.get(1)?,
                    unit_copper: r.get::<_, i64>(2)? as u64,
                    bought: r.get::<_, i64>(3)? as u64,
                    last_bought: r.get(4)?,
                    quoted: r.get::<_, i64>(5)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT item_id FROM item_ids
             WHERE base_key = ?1 ORDER BY item_id",
        )?;
        let item_ids: Vec<u32> = stmt
            .query_map(params![&*k], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let wanted_by = self.quests_for_item(&display)?;
        let turnins = self.turnins_for_item(&display)?;
        let spells = self.item_spells(&display)?;
        // A scroll's whole claim is its name, so this costs one lookup and
        // is skipped entirely for the other four thousand items.
        let teaches = match crate::spells::scroll_of(&display) {
            Some(spell) => {
                let hit = self.resolve_spell(spell)?;
                Some((spell.to_string(), hit.map(|(id, _)| id), hit.and_then(|(_, r)| r)))
            }
            None => None,
        };
        let facts = self.item_facts(&display)?;
        let seen_made_by = self.observed_making(&display)?;
        let seen_used_in = self.observed_using(&display)?;

        const MAKES: &str = "r.product_base_key = ?1";
        const USES: &str = "r.id IN (SELECT recipe_id FROM recipe_components WHERE base_key = ?1)";

        let made_by = self.recipes_where(MAKES, &k)?;
        let used_in = self.recipes_where(USES, &k)?;

        // The same lookups against every *other* game.
        //
        // This is not pooling, and the distinction matters. Recipes come from
        // EQTraders, which documents classic EverQuest, so nearly the whole
        // book is tagged `everquest` while everything read out of a Legends
        // log is tagged `everquest-legends`. Keyed strictly, the two halves of
        // the site would never once refer to each other — every item would say
        // "no recipe on file" while the recipe sat one game away.
        //
        // So they are fetched separately, returned separately, and the page
        // renders them under their own heading saying which game they describe.
        // A reader can see that Legends may differ; what they cannot do is
        // mistake one game's recipe for the other's, which is the only thing
        // the separation was ever protecting.

        let is_tool: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM recipe_tools WHERE item_key = ?1",
            params![key(&display)],
            |r| r.get(0),
        )?;

        Ok(Some(ItemPage {
            name: display,
            sources,
            vendors,
            made_by,
            used_in,
            wanted_by,
            turnins,
            spells,
            teaches,
            item_ids,
            facts,
            seen_made_by,
            seen_used_in,
            is_tool: is_tool > 0,
        }))
    }


    /// Rebuild the precomputed item list.
    ///
    /// Called at the end of anything that changes what an item page could say:
    /// a bundle ingest, an item catalogue load. Also on open when the table is
    /// missing or obviously out of step, so a database from before this
    /// existed — or one whose ingest died half way — comes up right rather
    /// than serving a short list nobody would notice was short.
    ///
    /// Wholesale, not incremental. The five tables under it are replaced in
    /// bulk by an ingest, so there is no per-row change to follow, and 0.4s
    /// once is cheaper than five sets of triggers that have to agree.
    pub fn rebuild_item_index(&mut self) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM item_index;
             INSERT INTO item_index
                 (base_key, name, looted, creatures, vendors, recipes, stats, icon)
             
            WITH met(k) AS (
                SELECT DISTINCT base_key FROM drops
                UNION SELECT product_base_key FROM recipes
                UNION SELECT base_key FROM vendors
                UNION SELECT base_key FROM item_facts
            ),
            scored AS (
                SELECT k,
                    COALESCE(
                        (SELECT MIN(item) FROM drops d
                          WHERE d.base_key = k),
                        (SELECT MIN(product) FROM recipes r
                          WHERE r.product_base_key = k),
                        (SELECT MIN(item) FROM vendors v
                          WHERE v.base_key = k),
                        (SELECT MIN(item) FROM item_facts f
                          WHERE f.base_key = k),
                        (SELECT MIN(name) FROM item_catalogue c
                          WHERE c.base_key = k)
                    ) AS name,
                    COALESCE((SELECT SUM(looted) FROM drops d
                               WHERE d.base_key = k), 0) AS looted,
                    (SELECT COUNT(DISTINCT npc_key) FROM drops d
                      WHERE d.base_key = k) AS creatures,
                    (SELECT COUNT(DISTINCT merchant_key) FROM vendors v
                      WHERE v.base_key = k) AS vendors,
                    (SELECT COUNT(DISTINCT id) FROM recipes r
                      WHERE r.product_base_key = k) AS recipes,
                    (SELECT COUNT(*) FROM item_facts f
                      WHERE f.base_key = k)
                    + (SELECT COUNT(*) FROM item_catalogue c
                        WHERE c.base_key = k
                          AND c.stats <> \'{}\' AND c.stats <> \'\') AS stats,
                    -- The catalogue is the only thing that knows an icon, so
                    -- a met item takes one from there or goes without.
                    COALESCE((SELECT MIN(icon) FROM item_catalogue c
                               WHERE c.base_key = k), 0) AS icon
                FROM met WHERE k LIKE '%'
                UNION ALL
                SELECT c.base_key, MIN(c.name), 0, 0, 0, 0,
                       MAX(CASE WHEN c.stats <> \'{}\' AND c.stats <> \'\'
                                THEN 1 ELSE 0 END),
                       MIN(c.icon)
                  FROM item_catalogue c
                 WHERE c.base_key LIKE '%'
                   AND c.base_key NOT IN (SELECT k FROM met)
                 GROUP BY c.base_key
            )
             SELECT k, name, looted, creatures, vendors, recipes, stats, icon
               FROM scored;",
        )?;
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM item_index", [], |r| r.get(0))?;
        tx.commit()?;
        Ok(n.max(0) as usize)
    }

    /// How many keys the list *should* hold, cheaply.
    ///
    /// The same union `rebuild_item_index` draws from, without the scoring.
    /// Used to notice a stale index without paying to rebuild one.
    fn item_key_count(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM (
                SELECT base_key FROM drops
                UNION SELECT base_key FROM vendors
                UNION SELECT product_base_key FROM recipes
                UNION SELECT base_key FROM item_facts
                UNION SELECT base_key FROM item_catalogue)",
            [],
            |r| r.get(0),
        )?)
    }

    /// Rebuild only if the index does not match what it should hold.
    ///
    /// Counts rather than compares content: a row whose looted count moved is
    /// not caught here, which is why the loaders rebuild explicitly. This is
    /// the safety net for a database that predates the table, not the
    /// mechanism for keeping it level.
    fn refresh_item_index_if_stale(&mut self) -> Result<()> {
        let have: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM item_index", [], |r| r.get(0))?;
        if have != self.item_key_count()? {
            self.rebuild_item_index()?;
        }
        Ok(())
    }

    /// Recipes matching an arbitrary predicate over `recipes r`, deduplicated
    /// across contributors by recipe id.
    fn recipes_where(&self, pred: &str, arg: &str) -> Result<Vec<RecipeView>> {
        let sql = format!(
            "SELECT r.id, MIN(r.product), MIN(r.skill), MIN(r.yields), MIN(r.trivial),
                    MIN(r.containers), MIN(r.notes), MAX(r.has_components),
                    COUNT(DISTINCT r.contributor),
                    MIN(x.expansion), MIN(e.sort_order)
             FROM recipes r
             LEFT JOIN recipe_expansions x
                    ON x.product_key = r.product_key AND x.skill_key = r.skill_key
             LEFT JOIN expansions e ON e.name = x.expansion
             WHERE {pred}
             GROUP BY r.id
             ORDER BY MIN(r.skill), MIN(r.trivial), MIN(r.product)"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut out = stmt
            .query_map(params![arg], |r| {
                Ok(RecipeView {
                    id: r.get(0)?,
                    product: r.get(1)?,
                    skill: r.get(2)?,
                    yields: r.get(3)?,
                    trivial: r.get(4)?,
                    containers: split_zones(&r.get::<_, String>(5)?),
                    notes: r
                        .get::<_, String>(6)?
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect(),
                    has_components: r.get::<_, i64>(7)? != 0,
                    contributors: r.get::<_, i64>(8)? as u64,
                    components: Vec::new(),
                    expansion: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                    expansion_order: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // One query for every recipe on the page rather than one each.
        // Blacksmithing has 1,621 recipes and the per-recipe form prepared
        // and ran 1,621 statements to fill them, which took 24 seconds.
        self.fill_components(&mut out)?;
        Ok(out)
    }

    /// Fill in every recipe's components in one pass.
    ///
    /// The ids go in as a temporary table rather than as a placeholder list,
    /// because a skill page can carry more recipes than SQLite will take
    /// parameters for — the limit is 32,766 and Blacksmithing alone is 1,621
    /// today, which is comfortable now and is exactly the sort of margin that
    /// stops being comfortable quietly.
    fn fill_components(&self, out: &mut [RecipeView]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        self.conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS want_recipe (id TEXT PRIMARY KEY);
             DELETE FROM want_recipe;",
        )?;
        {
            let mut ins = self
                .conn
                .prepare("INSERT OR IGNORE INTO want_recipe (id) VALUES (?1)")?;
            for rv in out.iter() {
                ins.execute(params![rv.id])?;
            }
        }
        let mut by_id: std::collections::HashMap<String, Vec<Component>> =
            std::collections::HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT recipe_id, MIN(item), MAX(qty), MAX(vendor)
                 FROM recipe_components
                 WHERE recipe_id IN (SELECT id FROM want_recipe)
                 GROUP BY recipe_id, item_key
                 ORDER BY recipe_id, MIN(item)",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    Component {
                        item: r.get(1)?,
                        qty: r.get::<_, i64>(2)? as u32,
                        vendor: r.get::<_, i64>(3)? != 0,
                    },
                ))
            })?;
            for row in rows {
                let (id, c) = row?;
                by_id.entry(id).or_default().push(c);
            }
        }
        for rv in out.iter_mut() {
            rv.components = by_id.remove(&rv.id).unwrap_or_default();
        }
        Ok(())
    }

    fn components_of(&self, id: &str) -> Result<Vec<Component>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(item), MAX(qty), MAX(vendor) FROM recipe_components
             WHERE recipe_id = ?1 GROUP BY item_key ORDER BY MIN(item)",
        )?;
        let v = stmt
            .query_map(params![id], |r| {
                Ok(Component {
                    item: r.get(0)?,
                    qty: r.get::<_, i64>(1)? as u32,
                    vendor: r.get::<_, i64>(2)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn recipe(&self, id: &str) -> Result<Option<RecipeView>> {
        Ok(self.recipes_where("r.id = ?1", id)?.into_iter().next())
    }

    /// Everything looted from a chest -- anything whose name says it is a
    /// chest, coffer, cache or strongbox -- by chest, zone and item. Quest
    /// pages pick out the chests of their own mission or zone; the list is
    /// small, since only an event's reward chest is named so.
    pub fn chest_drops(&self) -> Result<Vec<ChestDrop>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(npc), npc_key, zones, MIN(item), SUM(looted)
             FROM drops
             WHERE npc_key LIKE '%chest%' OR npc_key LIKE '%coffer%'
                OR npc_key LIKE '%cache%' OR npc_key LIKE '%strongbox%'
             GROUP BY npc_key, zones, item_key
             ORDER BY 2, 3, 4",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(ChestDrop {
                    chest: r.get(0)?,
                    chest_key: r.get(1)?,
                    zone: r.get(2)?,
                    item: r.get(3)?,
                    looted: r.get::<_, i64>(4)?.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Every zone the expansion list names, with its expansion and that
    /// expansion's place in release order. A zone listed under two (rebuilt
    /// zones are) appears twice; callers take the earliest.
    pub fn zone_expansion_index(&self) -> Result<Vec<(String, String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT z.zone, z.expansion, e.sort_order
             FROM expansion_zones z JOIN expansions e ON e.name = z.expansion",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The newest items in the game: highest item id first, since the game
    /// numbers items as it adds them.
    pub fn newest_items(&self, n: usize) -> Result<Vec<String>> {
        // Most recently met by the collector first; with no first-seen
        // times loaded, the highest catalogue ids.
        let seen: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM first_seen WHERE kind = 'item'", [], |r| r.get(0))?;
        let mut stmt = self.conn.prepare(if seen > 0 {
            "SELECT i.name FROM first_seen f JOIN item_index i ON i.base_key = f.name_key
             WHERE f.kind = 'item' AND i.name <> ''
             ORDER BY f.first_seen DESC, i.name LIMIT ?1"
        } else {
            "SELECT name FROM item_catalogue
             WHERE name <> '' ORDER BY id DESC LIMIT ?1"
        })?;
        let v = stmt
            .query_map(params![n as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The newest recipes, by the item id of what they make. (id, product, skill)
    pub fn newest_recipes(&self, n: usize) -> Result<Vec<(String, String, String)>> {
        let seen: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM first_seen WHERE kind = 'recipe'", [], |r| r.get(0))?;
        let mut stmt = self.conn.prepare(if seen > 0 {
            // One line per product and skill: the same product from two
            // component sets is two ids and would read as a repeat.
            "SELECT MIN(r.id), MIN(r.product), MIN(r.skill)
             FROM first_seen f JOIN recipes r
               ON r.product_key = f.name_key AND r.skill_key = f.skill_key
             WHERE f.kind = 'recipe'
             GROUP BY r.product_key, r.skill_key
             ORDER BY MAX(f.first_seen) DESC, MIN(r.product) LIMIT ?1"
        } else {
            "SELECT r.id, MIN(r.product), MIN(r.skill)
             FROM recipes r JOIN item_catalogue c ON c.name_key = r.product_key
             GROUP BY r.id ORDER BY MAX(c.id) DESC, MIN(r.product) LIMIT ?1"
        })?;
        let v = stmt
            .query_map(params![n as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The spells the latest patches added, newest patch first.
    /// (spell id, name, patch date)
    pub fn newest_spells(&self, n: usize) -> Result<Vec<(u32, String, String)>> {
        let mut stmt = self.conn.prepare(
            // One line per name: a spell added at two ranks or for two
            // casters is two ids with one name, and would read as a repeat.
            "SELECT MIN(ps.spell_id), ps.name, MAX(p.date)
             FROM patch_spells ps JOIN patches p ON p.label = ps.label
             WHERE ps.kind = 'added' AND ps.name <> ''
             GROUP BY ps.name
             ORDER BY MAX(p.date) DESC, MIN(ps.seq) LIMIT ?1",
        )?;
        let v = stmt
            .query_map(params![n as i64], |r| {
                Ok((r.get::<_, i64>(0)? as u32, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Every NPC position on file, with the zone as a player names it: one row
    /// per spawn point. Pages match these against names they already show --
    /// a quest step, a giver, a merchant -- to say where to find them.
    pub fn npc_spots(&self) -> Result<Vec<NpcSpot>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(m.name), m.name_key, MIN(z.zone), m.x, m.y, MIN(m.z)
             FROM markers m
             JOIN zone_shortnames z ON z.zone_short = m.zone_short
             WHERE m.kind IN ('npc', '')
             GROUP BY m.zone_short, m.name_key, m.x, m.y",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(NpcSpot {
                    name: r.get(0)?,
                    name_key: r.get(1)?,
                    zone: r.get(2)?,
                    x: r.get(3)?,
                    y: r.get(4)?,
                    z: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn skill(&self, skill: &str) -> Result<Vec<RecipeView>> {
        self.recipes_where("r.skill_key = ?1", &key(skill))
    }

    pub fn skills(&self) -> Result<Vec<(String, i64)>> {
        // Skills are drawn from both books and combines: a skill nobody has
        // written a recipe for is still a skill somebody has practised.
        let mut stmt = self.conn.prepare(
            "SELECT MIN(skill), SUM(n) FROM (
                SELECT skill_key, MIN(skill) AS skill, COUNT(DISTINCT id) AS n
                  FROM recipes GROUP BY skill_key
                UNION ALL
                SELECT skill_key, MIN(skill), COUNT(DISTINCT product_key)
                  FROM observed_recipes WHERE skill_key <> ''
                 GROUP BY skill_key
             ) GROUP BY skill_key ORDER BY 1",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Everything known about one creature, across every place it was met.
    ///
    /// `difficulty` narrows the loot to one tier; `None` pools every tier,
    /// which is the default because most creatures only appear at one.
    pub fn creature(
        &self,
        name: &str,
        difficulty: Option<u8>,
        ruleset: Option<&str>,
    ) -> Result<Option<CreaturePage>> {
        let k = key(name);
        // ?1 is the creature; ?2 is the difficulty where the tier filter
        // asks for one, so the ruleset sits after whichever of those exist.
        let (rs, rs_bind) =
            ruleset_filter("d.", if difficulty.is_some() { 3 } else { 2 }, ruleset);
        let display: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM (
                    SELECT npc AS name FROM kills WHERE npc_key=?1
                    UNION ALL SELECT npc FROM drops WHERE npc_key=?1
                    UNION ALL SELECT name FROM creatures WHERE name_key=?1
                    -- Somebody you trade with rather than fight. Crusader
                    -- Iktra has never been killed and never will be, but the
                    -- page still has something to say about her: what she
                    -- takes and what it is worth. Leaving her out made every
                    -- quest page's link to its own giver a dead end.
                    UNION ALL SELECT npc FROM turnins WHERE npc_key=?1
                 ) LIMIT 1",
                params![k],
                |r| r.get(0),
            )
            .optional()?;
        let Some(display) = display else { return Ok(None) };

        let kills: u64 = self.conn.query_row(
            "SELECT COALESCE(SUM(kills), 0) FROM kills WHERE npc_key = ?1",
            params![k],
            |r| r.get::<_, i64>(0),
        )? as u64;

        // One row per place-and-difficulty, because a creature in a group
        // instance at tier 3 is not the same fight as the open-world one.
        let mut stmt = self.conn.prepare(
            "SELECT zone, mode, difficulty,
                    SUM(kills), SUM(deaths_to_it), SUM(health_samples),
                    MIN(health_min), MAX(health_max), MAX(max_hit),
                    MIN(first_seen), MAX(last_seen),
                    COUNT(DISTINCT contributor), MIN(health_median)
             FROM creatures WHERE name_key = ?1
             GROUP BY zone_key, mode, difficulty
             ORDER BY SUM(kills) DESC",
        )?;
        let places = stmt
            .query_map(params![k], |r| {
                let contributors = r.get::<_, i64>(11)? as u64;
                Ok(CreaturePlace {
                    zone: r.get(0)?,
                    mode: r.get(1)?,
                    difficulty: r.get(2)?,
                    kills: r.get::<_, i64>(3)? as u64,
                    deaths_to_it: r.get::<_, i64>(4)? as u64,
                    health_samples: r.get::<_, i64>(5)? as u64,
                    health_min: r.get::<_, i64>(6)? as u64,
                    health_max: r.get::<_, i64>(7)? as u64,
                    max_hit: r.get::<_, i64>(8)? as u64,
                    first_seen: r.get(9)?,
                    last_seen: r.get(10)?,
                    contributors,
                    // Medians do not merge. With one contributor the stored
                    // median is that contributor's own and can be shown; with
                    // several, the honest answer is the range and no middle.
                    health_median: if contributors == 1 {
                        Some(r.get::<_, i64>(12)? as u64)
                    } else {
                        None
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut stmt = self.conn.prepare(
            "SELECT character, level, stance, SUM(swings), SUM(hits), SUM(misses),
                    SUM(avoided), SUM(damage), MAX(max_hit)
             FROM creature_melee WHERE name_key = ?1
             GROUP BY character, level, stance
             ORDER BY level DESC, SUM(swings) DESC",
        )?;
        let melee = stmt
            .query_map(params![k], |r| {
                Ok(MeleeRow {
                    character: r.get(0)?,
                    level: r.get(1)?,
                    stance: r.get(2)?,
                    swings: r.get::<_, i64>(3)? as u64,
                    hits: r.get::<_, i64>(4)? as u64,
                    misses: r.get::<_, i64>(5)? as u64,
                    avoided: r.get::<_, i64>(6)? as u64,
                    damage: r.get::<_, i64>(7)? as u64,
                    max_hit: r.get::<_, i64>(8)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Grouped by base item, with the grades underneath. A creature that
        // drops five grades of one sword drops one sword, five ways; listing
        // them flat buries the other things it drops under a wall of the same
        // name.
        // Difficulty lives on drop_zones, so narrowing means requiring a
        // matching zone row rather than filtering the drop itself.
        let tier_filter = match difficulty {
            Some(_) => "AND EXISTS (SELECT 1 FROM drop_zones z
                          WHERE z.contributor = d.contributor
                            AND z.item_key = d.item_key AND z.npc_key = d.npc_key
                            AND z.difficulty = ?2)",
            None => "",
        };
        let sql = format!(
            "SELECT MIN(d.item), d.base_key, group_concat(d.zones, '|'), SUM(d.looted),
                    SUM(d.quantity), MIN(d.first_seen), MAX(d.last_seen),
                    COUNT(DISTINCT d.contributor)
             FROM drops d WHERE d.npc_key = ?1 {tier_filter}{rs}
             GROUP BY d.base_key ORDER BY SUM(d.looted) DESC, MIN(d.item) ASC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let tier = difficulty.unwrap_or(0);
        let mut bind: Vec<&dyn rusqlite::ToSql> = match difficulty {
            Some(_) => vec![&k, &tier],
            None => vec![&k],
        };
        if let Some(v) = &rs_bind {
            bind.push(v);
        }
        let drops = stmt
            .query_map(bind.as_slice(), |r| {
                let zones: Option<String> = r.get(2)?;
                Ok((
                    r.get::<_, String>(1)?,
                    CreatureDrop {
                        item: r.get::<_, String>(0)?,
                        zones: split_zones(zones.as_deref().unwrap_or_default()),
                        looted: r.get::<_, i64>(3)? as u64,
                        quantity: r.get::<_, i64>(4)? as u64,
                        first_seen: r.get(5)?,
                        last_seen: r.get(6)?,
                        contributors: r.get::<_, i64>(7)? as u64,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let drops: Vec<CreatureDrop> = drops.into_iter().map(|(_, d)| d).collect();

        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT z.difficulty FROM drop_zones z
             WHERE z.npc_key = ?1 ORDER BY z.difficulty",
        )?;
        let difficulties = stmt
            .query_map(params![&*k], |r| r.get::<_, u8>(0))?
            .collect::<rusqlite::Result<Vec<u8>>>()?;

        let faction = self.faction_for_creature(&display)?;
        let turnins = self.turnins_for_npc(&display)?;
        let considered = self
            .conn
            .query_row(
                "SELECT levels, rare, considers FROM considers
                 WHERE creature_key = ?1",
                params![key(&display)],
                |r| {
                    Ok(ConsiderView {
                        levels: serde_json::from_str(&r.get::<_, String>(0)?)
                            .unwrap_or_default(),
                        rare: r.get::<_, i64>(1)? != 0,
                        considers: r.get::<_, i64>(2)?.max(0) as u64,
                    })
                },
            )
            .optional()?;
        // Where somebody actually stood next to it. Joined through the zone
        // name table because a marker knows only the archive it belongs to,
        // and the page wants the zone as a player names it.
        //
        // Grouped by the marker rather than the name so the Plane of Hate
        // does not appear twice: its Solo and group forms share an archive,
        // so the join finds both display names for one position. MIN takes
        // the shorter, which is the base name in every case the suffix is a
        // qualifier.
        let mut stmt = self.conn.prepare(
            "SELECT MIN(z.zone), m.x, m.y, m.z
             FROM markers m
             JOIN zone_shortnames z
               ON z.zone_short = m.zone_short
             WHERE m.name_key = ?1
             GROUP BY m.zone_short, m.x, m.y
             ORDER BY 1",
        )?;
        let spots = stmt
            .query_map(params![k], |r| {
                Ok(CreatureSpot {
                    zone: r.get(0)?,
                    x: r.get(1)?,
                    y: r.get(2)?,
                    z: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        Ok(Some(CreaturePage {
            name: display,
            kills,
            spots,
            places,
            melee,
            drops,
            faction,
            turnins,
            considered,
            difficulties,
            difficulty,
        }))
    }

    pub fn zone(&self, name: &str) -> Result<Option<ZonePage>> {
        // Both the key as given and the key as stored. The expansion
        // catalogue writes "Steamfont Mountains" where a log writes "The
        // Steamfont Mountains", and `ZONE_FOLD` is already what reconciles
        // them when counting which of an expansion's zones are known -- so a
        // page linked from that list has to answer to the name the list used,
        // or the link is live in the count and dead in the browser.
        //
        // The stored key comes back with the display name and is what the
        // rest of this reads by, so only the front door is widened.
        let asked = key(name);
        let found: Option<(String, String)> = self
            .conn
            .query_row(
                &format!(
                    "SELECT zone, zone_key FROM (
                        SELECT zone, zone_key FROM creatures
                        UNION ALL
                        SELECT zone, zone_key FROM drop_zones
                        UNION ALL
                        SELECT zone, lower(zone) AS zone_key FROM vendors
                        UNION ALL
                        -- A zone whose connections the game sent has a page
                        -- for them, even with nothing else filed.
                        SELECT zone, zone_key FROM zone_shortnames
                         WHERE zone_short IN (SELECT zone_short FROM zone_points)
                     )
                     WHERE zone_key = ?1 OR {folded} = {asked_fold}
                     -- An exact match ahead of a folded one, so a zone that
                     -- really is called both keeps its own page.
                     ORDER BY zone_key <> ?1
                     LIMIT 1",
                    folded = zone_fold("zone_key"),
                    asked_fold = zone_fold("?1"),
                ),
                params![asked],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((display, k)) = found else { return Ok(None) };

        // One row per creature, not one per creature-and-tier. A zone played
        // at three difficulties otherwise lists the same ghoul knight three
        // times, and reading down the column you cannot tell how many
        // creatures the place actually has.
        let mut stmt = self.conn.prepare(
            "SELECT MIN(name), name_key, SUM(kills), SUM(deaths_to_it),
                    MIN(health_min), MAX(health_max), MAX(max_hit)
             FROM creatures WHERE zone_key = ?1
             GROUP BY name_key ORDER BY SUM(kills) DESC, MIN(name)",
        )?;
        let mut creatures = stmt
            .query_map(params![k], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    ZoneCreature {
                        name: r.get(0)?,
                        kills: r.get::<_, i64>(2)? as u64,
                        deaths_to_it: r.get::<_, i64>(3)? as u64,
                        health_min: r.get::<_, i64>(4)? as u64,
                        health_max: r.get::<_, i64>(5)? as u64,
                        max_hit: r.get::<_, i64>(6)? as u64,
                        tiers: Vec::new(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut stmt = self.conn.prepare(
            "SELECT name_key, mode, difficulty, SUM(kills), SUM(deaths_to_it),
                    MIN(health_min), MAX(health_max), MAX(max_hit)
             FROM creatures WHERE zone_key = ?1
             GROUP BY name_key, mode, difficulty ORDER BY mode, difficulty",
        )?;
        let mut by_name: std::collections::HashMap<String, Vec<ZoneCreatureTier>> =
            std::collections::HashMap::new();
        let rows = stmt.query_map(params![k], |r| {
            Ok((
                r.get::<_, String>(0)?,
                ZoneCreatureTier {
                    mode: r.get(1)?,
                    difficulty: r.get(2)?,
                    kills: r.get::<_, i64>(3)? as u64,
                    deaths_to_it: r.get::<_, i64>(4)? as u64,
                    health_min: r.get::<_, i64>(5)? as u64,
                    health_max: r.get::<_, i64>(6)? as u64,
                    max_hit: r.get::<_, i64>(7)? as u64,
                },
            ))
        })?;
        for row in rows {
            let (nk, tier) = row?;
            by_name.entry(nk).or_default().push(tier);
        }
        for (nk, c) in &mut creatures {
            c.tiers = by_name.remove(nk).unwrap_or_default();
        }
        let creatures: Vec<ZoneCreature> = creatures.into_iter().map(|(_, c)| c).collect();

        // Loot is grouped by item, with the creatures that dropped it hanging
        // underneath. The alternative — one row per item-and-creature — makes
        // a zone read as though it drops the same thing four times, when what
        // it really means is that four creatures there drop it.
        //
        // Two queries rather than one: the item totals decide which items make
        // the cut, and the per-creature rows are then attached in Rust. Doing
        // it in SQL would need the top-N items back inside the second query.
        let mut stmt = self.conn.prepare(
            "SELECT d.item, d.item_key, SUM(d.looted), SUM(d.quantity), MAX(d.last_seen)
             FROM drops d
             JOIN drop_zones z
               ON z.contributor = d.contributor
              AND z.item_key = d.item_key AND z.npc_key = d.npc_key
             WHERE z.zone_key = ?1
             GROUP BY d.item_key
             ORDER BY SUM(d.looted) DESC, MIN(d.item) ASC
             LIMIT 200",
        )?;
        let mut drops = stmt
            .query_map(params![k], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    ZoneLoot {
                        item: r.get(0)?,
                        looted: r.get::<_, i64>(2)? as u64,
                        quantity: r.get::<_, i64>(3)? as u64,
                        last_seen: r.get(4)?,
                        sources: Vec::new(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut stmt = self.conn.prepare(
            "SELECT d.item_key, d.npc, SUM(d.looted), SUM(d.quantity), MAX(d.last_seen)
             FROM drops d
             JOIN drop_zones z
               ON z.contributor = d.contributor
              AND z.item_key = d.item_key AND z.npc_key = d.npc_key
             WHERE z.zone_key = ?1
             GROUP BY d.item_key, d.npc_key
             ORDER BY SUM(d.looted) DESC, MIN(d.npc) ASC",
        )?;
        let mut by_item: std::collections::HashMap<String, Vec<ZoneLootSource>> =
            std::collections::HashMap::new();
        let rows = stmt.query_map(params![k], |r| {
            Ok((
                r.get::<_, String>(0)?,
                ZoneLootSource {
                    npc: r.get(1)?,
                    looted: r.get::<_, i64>(2)? as u64,
                    quantity: r.get::<_, i64>(3)? as u64,
                    last_seen: r.get(4)?,
                },
            ))
        })?;
        for row in rows {
            let (item_key, src) = row?;
            by_item.entry(item_key).or_default().push(src);
        }
        for (item_key, loot) in &mut drops {
            loot.sources = by_item.remove(item_key).unwrap_or_default();
        }
        let drops: Vec<ZoneLoot> = drops.into_iter().map(|(_, loot)| loot).collect();

        // Each merchant with what they were seen selling. One price per item:
        // contributors can disagree (faction moves it), and the lowest is what
        // the item page's own table leads with too.
        let mut stmt = self.conn.prepare(
            "SELECT merchant_key, MIN(merchant), MIN(item), MIN(unit_copper) FROM vendors
             WHERE lower(zone) = ?1 GROUP BY merchant_key, item_key
             ORDER BY merchant_key, lower(MIN(item))",
        )?;
        let rows = stmt
            .query_map(params![k], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut merchants: Vec<ZoneMerchant> = Vec::new();
        let mut last_key = None;
        for (key, merchant, item, copper) in rows {
            if last_key.as_ref() != Some(&key) {
                merchants.push(ZoneMerchant { name: merchant, items: Vec::new() });
                last_key = Some(key);
            }
            if let Some(m) = merchants.last_mut() {
                m.items.push(ZoneMerchantItem { item, unit_copper: copper });
            }
        }
        merchants.sort_by(|a, b| b.items.len().cmp(&a.items.len()).then(a.name.cmp(&b.name)));

        let quests = self.quests_in_zone(&display)?;

        // The map, if anybody has walked this zone and run /who in it. Two
        // lookups rather than a join: the display name gives the archive, and
        // the archive gives the markers. That direction is a function; the
        // other is not, since difficulty variants of a zone share one archive.
        let zone_short: Option<String> = self
            .conn
            .query_row(
                "SELECT zone_short FROM zone_shortnames
                 WHERE zone_key = ?1 LIMIT 1",
                params![k],
                |r| r.get(0),
            )
            .optional()?;
        let mut markers = Vec::new();
        if let Some(short) = &zone_short {
            let mut stmt = self.conn.prepare(
                "SELECT name, x, y, z, kind FROM markers
                 WHERE zone_short = ?1
                 ORDER BY kind, name",
            )?;
            markers = stmt
                .query_map(params![short], |r| {
                    Ok(ZoneMarkerView {
                        name: r.get(0)?,
                        x: r.get(1)?,
                        y: r.get(2)?,
                        z: r.get(3)?,
                        kind: r.get(4)?,
                        // Filled below: the name to link to, if the site
                        // has a page. A marker for a creature nobody has
                        // recorded still belongs on the map, just not as a
                        // link to a page that would be empty.
                        page: None,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut has = self.conn.prepare(
                "SELECT 1 FROM creatures WHERE name_key = ?1 LIMIT 1",
            )?;
            for m in &mut markers {
                // The article is the client's, not the creature's, so the
                // link drops it while the label on the map keeps what was
                // actually seen written above the thing's head.
                let canonical = norrlog_core::drops::canonical_npc(&m.name);
                if has.exists(params![key(canonical)])? {
                    m.page = Some(canonical.to_string());
                }
            }
        }

        let task_points: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM quest_locations WHERE zone_key = ?1",
            params![key(&display)], |r| r.get(0))?;
        Ok(Some(ZonePage {
            task_points: task_points as usize,
            name: display,
            creatures,
            drops,
            merchants,
            quests,
            zone_short,
            markers,
        }))
    }

    /// The servers a game has evidence for, with their rules.
    ///
    /// Ordered so the picker is stable: by display name. A game with one
    /// server needs no choice offered, which is what EverQuest Legends is.
    /// Servers for the picker: only the ones with evidence behind them.
    /// Every server, for the picker.
    ///
    /// It used to offer only the ones something had been observed on, which
    /// meant a reader could not say "show me Vaniki" until somebody had
    /// already played there — and the whole point of choosing a server is to
    /// ask what its ruleset does. All of them are offered; the ones with
    /// nothing behind them yet say so.
    pub fn servers(&self) -> Result<Vec<ServerView>> {
        self.servers_inner(true)
    }

    /// Every server the registry lists, for the servers page.
    pub fn servers_all(&self) -> Result<Vec<ServerView>> {
        self.servers_inner(true)
    }

    fn servers_inner(&self, all: bool) -> Result<Vec<ServerView>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.server, s.display, s.ruleset,
                    COALESCE(r.display, s.ruleset),
                    COALESCE(r.random_loot, 0),
                    s.client_ruleset, s.expansion, s.true_box, s.all_access,
                    s.free_trade, s.observed
             FROM servers s
             LEFT JOIN rulesets r ON r.id = s.ruleset
             WHERE (?1 OR s.observed = 1)
             ORDER BY s.display",
        )?;
        let rows = stmt
            .query_map(params![all as i64], |r| {
                Ok(ServerView {
                    on: false,
                    server: r.get(0)?,
                    display: r.get(1)?,
                    ruleset: r.get(2)?,
                    ruleset_display: r.get(3)?,
                    random_loot: r.get::<_, i64>(4)? != 0,
                    client_ruleset: r.get(5)?,
                    expansion: r.get(6)?,
                    true_box: r.get::<_, i64>(7)? != 0,
                    all_access: r.get::<_, i64>(8)? != 0,
                    free_trade: r.get::<_, i64>(9)? != 0,
                    observed: r.get::<_, i64>(10)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Which ruleset a server plays by, or `None` if it is not one we know.
    pub fn ruleset_of(&self, server: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT ruleset FROM servers WHERE server = ?1",
                params![server.trim().to_lowercase()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The expansions, in release order, with how many zones each names and
    /// how many of those this site has anything about.
    pub fn expansions(&self) -> Result<Vec<ExpansionView>> {
        let mut stmt = self.conn.prepare(
            &format!("SELECT e.name, e.sort_order,
                    (SELECT COUNT(*) FROM expansion_zones z
                      WHERE z.expansion = e.name),
                    (SELECT COUNT(*) FROM expansion_zones z
                      WHERE z.expansion = e.name
                        AND EXISTS (SELECT 1 FROM creatures c
                                     WHERE {cz} = {zz}))
             FROM expansions e
             ORDER BY e.sort_order, e.name",
                cz = zone_fold("c.zone_key"), zz = zone_fold("z.zone_key")),
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ExpansionView {
                    name: r.get(0)?,
                    sort_order: r.get(1)?,
                    zones: r.get::<_, i64>(2)? as u64,
                    zones_known: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// One expansion's zones, each saying whether the site knows anything.
    pub fn expansion(&self, name: &str) -> Result<Option<ExpansionPage>> {
        let display: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM expansions WHERE lower(name) = ?1",
                params![name.trim().to_lowercase()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(display) = display else { return Ok(None) };
        let mut stmt = self.conn.prepare(
            &format!("SELECT z.zone,
                    EXISTS (SELECT 1 FROM creatures c
                             WHERE {cz} = {zz})
             FROM expansion_zones z
             WHERE z.expansion = ?1
             ORDER BY z.zone",
                cz = zone_fold("c.zone_key"), zz = zone_fold("z.zone_key")),
        )?;
        let zones = stmt
            .query_map(params![&display], |r| {
                Ok(ExpansionZoneView {
                    zone: r.get(0)?,
                    known: r.get::<_, i64>(1)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(ExpansionPage { name: display, zones }))
    }

    /// Every zone with a page, from whichever evidence knows about it.
    ///
    /// Creature profiles are the richer source but the newer one. A zone that
    /// only ever appeared on a loot line still gets a row, with the creature
    /// and kill columns honestly at zero rather than the zone being missing.
    /// Recipes reconstructed from combines, matching a predicate.
    fn observed_where(&self, pred: &str, arg: &str) -> Result<Vec<ObservedView>> {
        let sql = format!(
            "SELECT MIN(o.product), o.product_key, MIN(o.skill), o.skill_key, MIN(o.basis),
                    SUM(o.combines), SUM(o.costed), SUM(o.successes), SUM(o.failures),
                    MIN(o.unpriced), COUNT(DISTINCT o.contributor)
             FROM observed_recipes o
             WHERE {pred}
             GROUP BY o.product_key, o.skill_key
             ORDER BY SUM(o.combines) DESC, MIN(o.product)"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut out = stmt
            .query_map(params![arg], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(3)?,
                    ObservedView {
                        product: r.get(0)?,
                        skill: r.get(2)?,
                        basis: r.get(4)?,
                        combines: r.get::<_, i64>(5)? as u64,
                        costed: r.get::<_, i64>(6)? as u64,
                        successes: r.get::<_, i64>(7)? as u64,
                        failures: r.get::<_, i64>(8)? as u64,
                        unpriced: split_zones(&r.get::<_, String>(9)?),
                        contributors: r.get::<_, i64>(10)? as u64,
                        components: Vec::new(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        for (pk, sk, view) in &mut out {
            let mut stmt = self.conn.prepare(
                "SELECT MIN(item), AVG(per_combine) FROM observed_components
                 WHERE product_key = ?1 AND skill_key = ?2
                 GROUP BY item_key ORDER BY AVG(per_combine) DESC, MIN(item)",
            )?;
            view.components = stmt
                .query_map(params![&*pk, &*sk], |r| {
                    Ok(ObservedComponentView { item: r.get(0)?, per_combine: r.get(1)? })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok(out.into_iter().map(|(_, _, v)| v).collect())
    }

    pub fn observed_making(&self, item: &str) -> Result<Vec<ObservedView>> {
        self.observed_where("o.base_key = ?1", &base_key(item))
    }

    pub fn observed_using(&self, item: &str) -> Result<Vec<ObservedView>> {
        self.observed_where(
            "EXISTS (SELECT 1 FROM observed_components c
                      WHERE c.product_key = o.product_key
                        AND c.skill_key = o.skill_key AND c.base_key = ?1)",
            &base_key(item),
        )
    }

    pub fn observed_for_skill(&self, skill: &str) -> Result<Vec<ObservedView>> {
        self.observed_where("o.skill_key = ?1", &key(skill))
    }

    /// The AA browser's list, optionally narrowed.
    ///
    /// Abilities the parses saw but the catalogue does not list are included
    /// too, with nothing but a name and what was observed. Dropping them would
    /// quietly assert the catalogue is complete, and it demonstrably is not.
    pub fn aa_list(
        &self,
        category: &str,
        q: &str,
        class: &str,
        expansion: &str,
    ) -> Result<Vec<AaSummary>> {
        let like = format!("%{}%", aa_key(q));
        let cat = category.trim();
        // The class column is '|'-joined, so a class is matched as a whole
        // element rather than as a substring: "Ranger" must not find
        // "Ranger|Rogue" by luck and must not be found inside another name.
        let class = class.trim();
        let expansion = expansion.trim();
        let mut stmt = self.conn.prepare(
            "SELECT name, name_key, category, expansion, class, ranks, costs, description,
                    (SELECT COUNT(*) FROM aa_observed o
                      WHERE o.name_key = a.name_key) AS seen
             FROM aa a
             WHERE (?1 = '' OR a.category = ?1) AND a.name_key LIKE ?2
               AND (?3 = '' OR instr('|' || a.class || '|', '|' || ?3 || '|') > 0)
               AND (?4 = '' OR a.expansion = ?4)
             UNION ALL
             SELECT MIN(o.ability), o.name_key, '', '', '', 0, '[]', '', COUNT(*)
             FROM aa_observed o
             WHERE ?1 IN ('', 'Uncatalogued') AND o.name_key LIKE ?2
               AND ?3 = '' AND ?4 = ''
               AND o.name_key NOT IN (SELECT name_key FROM aa)
             GROUP BY o.name_key
             ORDER BY 3, 5, 1",
        )?;
        let v = stmt
            .query_map(params![cat, like, class, expansion], |r| {
                let costs: Vec<Option<u32>> =
                    serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default();
                Ok(AaSummary {
                    name: r.get(0)?,
                    key: r.get(1)?,
                    category: r.get(2)?,
                    expansion: r.get(3)?,
                    classes: split_zones(&r.get::<_, String>(4)?),
                    ranks: r.get(5)?,
                    costs,
                    description: r.get(7)?,
                    observed_rows: r.get::<_, i64>(8)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Every class that can buy something, from the '|'-joined column.
    ///
    /// Split in Rust rather than in SQL. SQLite can be made to split a string
    /// with a recursive CTE, and the result is a query nobody can read for a
    /// list of sixteen short words computed once a page.
    /// The expansions that own a spell, in release order.
    ///
    /// Not alphabetically, which opens on Call of the Forsaken, and not by
    /// how many spells each holds, which is a fact about the file rather
    /// than about the game. A reader picking an expansion is thinking about
    /// when it came out.
    /// The client's own spell groupings, with how many spells each holds.
    ///
    /// Categories and subcategories in one list, because the filter matches
    /// either and a reader picking "Fire" should find it beside "Damage Over
    /// Time" rather than having to know which kind of name it is. Ordered by
    /// how many spells each holds, so the useful shelves are at the top --
    /// unlike expansions, where release order is what a reader is thinking in.
    pub fn spell_categories(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT c, COUNT(*) n FROM (
                 SELECT category AS c FROM spells WHERE category <> ''
                 UNION ALL
                 SELECT subcategory FROM spells
                  WHERE subcategory <> '' AND subcategory <> category
             ) GROUP BY c ORDER BY n DESC, c",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn spell_expansions(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT expansion, COUNT(*) FROM spells
              WHERE expansion <> ''
              GROUP BY expansion ORDER BY MIN(expansion_order), 1",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn aa_classes(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT class, COUNT(DISTINCT name_key) FROM aa
             WHERE class <> '' GROUP BY class",
        )?;
        let mut counts: std::collections::BTreeMap<String, i64> = Default::default();
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (joined, n) = row?;
            for c in split_zones(&joined) {
                *counts.entry(c).or_insert(0) += n;
            }
        }
        Ok(counts.into_iter().collect())
    }

    pub fn aa_expansions(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT expansion, COUNT(DISTINCT name_key) FROM aa
             WHERE expansion <> '' GROUP BY expansion ORDER BY 2 DESC, 1",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The AA window's tabs, in the order the window puts them.
    ///
    /// Alphabetical is the wrong order for something a reader already knows
    /// by sight: the client shows General, Archetype, Class, Special, Focus,
    /// Merc, left to right, and a page that reorders them makes somebody hunt
    /// for a tab they could have pointed at. Anything not on this list — the
    /// wiki catalogue's own names, or a tab added by a later expansion —
    /// follows, alphabetically, rather than being dropped.
    pub fn aa_categories(&self) -> Result<Vec<(String, i64)>> {
        const WINDOW_ORDER: [&str; 6] =
            ["General", "Archetype", "Class", "Special", "Focus", "Merc"];
        let rank = |name: &str| {
            WINDOW_ORDER
                .iter()
                .position(|w| w.eq_ignore_ascii_case(name))
                .unwrap_or(WINDOW_ORDER.len())
        };
        let mut stmt = self.conn.prepare(
            "SELECT category, COUNT(DISTINCT name_key) FROM aa
             WHERE category <> '' GROUP BY category ORDER BY 1",
        )?;
        let mut v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, i64)>>>()?;

        v.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then_with(|| a.0.cmp(&b.0)));

        let orphans: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (SELECT DISTINCT name_key FROM aa_observed o
              WHERE o.name_key NOT IN
                (SELECT name_key FROM aa))",
            [],
            |r| r.get(0),
        )?;
        if orphans > 0 {
            v.push(("Uncatalogued".to_string(), orphans));
        }
        Ok(v)
    }

    /// One ability, with the catalogue and the observations reconciled.
    /// The name of the ability the game calls by this id.
    ///
    /// The pages are addressed by name, because 85 of the 437 abilities have
    /// no id -- the wiki knows them and no client dump has reached them yet.
    /// The id is what a reader has to hand though, since it is the number in
    /// their own `/alt act` hotkey, so it is worth being able to start from.
    pub fn aa_named(&self, ability_id: u32) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT name FROM aa WHERE ability_id = ?1 LIMIT 1",
                params![ability_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn aa(&self, name: &str) -> Result<Option<AaPage>> {
        let k = aa_key(name);

        type Catalogue = (
            String,
            String,
            String,
            u32,
            Vec<Option<u32>>,
            String,
            String,
            Option<u32>,
            Vec<String>,
            String,
        );
        let catalogue: Option<Catalogue> = self
            .conn
            .query_row(
                "SELECT name, category, class, ranks, costs, description, requirements,
                        ability_id, rank_descriptions, expansion
                 FROM aa WHERE name_key = ?1",
                params![k],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                        r.get(5)?,
                        r.get(6)?,
                        r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u32),
                        serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
                        r.get(9)?,
                    ))
                },
            )
            .optional()?;

        let mut stmt = self.conn.prepare(
            "SELECT MIN(ability), rank, invested, SUM(observations)
             FROM aa_observed WHERE name_key = ?1
             GROUP BY rank, invested ORDER BY rank, invested",
        )?;
        let observed = stmt
            .query_map(params![k], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, i64>(3)? as u32,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        if catalogue.is_none() && observed.is_empty() {
            return Ok(None);
        }

        let triples: Vec<(u32, u32, u32)> =
            observed.iter().map(|(_, r, i, c)| (*r, *i, *c)).collect();

        let (
            name,
            category,
            class,
            ranks,
            costs,
            description,
            requirements,
            ability_id,
            rank_descriptions,
            expansion,
        ) = catalogue
            .unwrap_or_else(|| {
                // Known only from play. Its rank count is however far anybody
                // has been seen to take it, which is a floor, not the cap.
                let top = triples.iter().map(|(r, _, _)| *r).max().unwrap_or(0);
                (
                    observed
                        .first()
                        .map(|(n, _, _, _)| n.clone())
                        .unwrap_or_else(|| name.to_string()),
                    String::new(),
                    String::new(),
                    top,
                    Vec::new(),
                    String::new(),
                    String::new(),
                    None,
                    Vec::new(),
                    String::new(),
                )
            });

        let in_catalogue = !category.is_empty() || !costs.is_empty();
        let rows = crate::aa::reconcile(&costs, ranks, &triples);

        Ok(Some(AaPage {
            name,
            category,
            expansion,
            classes: split_zones(&class),
            ranks,
            description,
            requirements,
            rows,
            in_catalogue,
            ability_id,
            rank_descriptions,
        }))
    }

    /// The item browser: every item in a game, with what is known about each.
    ///
    /// "Every item" means every base name any source mentions — looted,
    /// bought, crafted, or photographed — so an item known only from a
    /// tooltip is listed beside one known only from a drop. The columns say
    /// which of those it is, because a name with a drop behind it and a name
    /// with only a screenshot behind it are very different kinds of entry.
    ///
    /// Paged rather than complete: EverQuest alone has 3,556 of them.
    pub fn items(
        &self,
        q: &str,
        having: &str,
        limit: i64,
        offset: i64,
    ) -> Result<ItemList> {
        // The predicate is built here rather than bound, from a closed set of
        // names, so there is nothing a caller could smuggle into it.
        let filter = match having {
            "stats" => "AND stats > 0",
            "drops" => "AND creatures > 0",
            "vendors" => "AND vendors > 0",
            "recipes" => "AND recipes > 0",
            _ => "",
        };
        // Tribute benefits are items only because the tribute window sends
        // them as items: listed on their own, and in a search by name, but
        // not among the rest when browsing.
        let tribute = crate::items::TRIBUTE_SQL;
        let filter = if having == "tribute" {
            format!("AND {tribute}")
        } else if q.trim().is_empty() {
            format!("{filter} AND NOT {tribute}")
        } else {
            filter.to_string()
        };
        let like = format!("%{}%", base_key(q));

        // Read, not computed. This used to build the whole list per request —
        // a CTE over five tables, six correlated subqueries a key, and a sort
        // of 139,442 rows to return a hundred, at 0.22s a page. See
        // `rebuild_item_index`, which is where that work happens now, once.
        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM item_index WHERE base_key LIKE ?1 {filter}"),
            params![&like],
            |r| r.get(0),
        )?;

        let mut stmt = self.conn.prepare(&format!(
            "SELECT name, looted, creatures, vendors, recipes, icon
               FROM item_index
              WHERE base_key LIKE ?1 {filter}
              ORDER BY looted DESC, creatures DESC, name ASC
              LIMIT ?2 OFFSET ?3"
        ))?;
        let rows = stmt
            .query_map(params![&like, limit, offset], |r| {
                Ok(ItemListRow {
                    // The stored spelling may carry a grade; the row is about
                    // the item, and its page is titled the same way.
                    name: r.get::<_, String>(0)?,
                    looted: r.get::<_, i64>(1)?.max(0) as u64,
                    creatures: r.get(2)?,
                    vendors: r.get(3)?,
                    recipes: r.get(4)?,
                    icon: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        Ok(ItemList { rows, total })
    }

    /// Tooltip readings for an item, one per grade, lowest grade first.
    pub fn item_facts(&self, item: &str) -> Result<Vec<ItemFactsView>> {
        let k = base_key(item);
        let mut stmt = self.conn.prepare(
            "SELECT item, source, evidence, flags, classes, races, slot, size,
                    weight, skill, base_dmg, delay, dmg_bon, ratio, effects, note,
                    lore, value_copper, contributor, unmodified, server, ruleset
             FROM item_facts WHERE base_key = ?1
             ORDER BY server",
        )?;
        let mut out = stmt
            .query_map(params![k], |r| {
                Ok(ItemFactsView {
                    item: r.get(0)?,
                    source: r.get(1)?,
                    evidence: r.get(2)?,
                    server: r.get(20)?,
                    ruleset: r.get(21)?,
                    flags: split_zones(&r.get::<_, String>(3)?),
                    classes: split_zones(&r.get::<_, String>(4)?),
                    races: split_zones(&r.get::<_, String>(5)?),
                    slot: r.get(6)?,
                    size: r.get(7)?,
                    weight: r.get(8)?,
                    skill: r.get(9)?,
                    base_dmg: r.get(10)?,
                    delay: r.get(11)?,
                    dmg_bon: r.get(12)?,
                    ratio: r.get(13)?,
                    effects: serde_json::from_str::<Vec<String>>(&r.get::<_, String>(14)?)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|text| EffectLine { text, from: None })
                        .collect(),
                    augments: Vec::new(),
                    note: r.get(15)?,
                    lore: r.get(16)?,
                    value_copper: r.get::<_, Option<i64>>(17)?.map(|v| v.max(0) as u64),
                    contributor: r.get(18)?,
                    unmodified: r.get(19)?,
                    stats: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        for f in &mut out {
            let mut stmt = self.conn.prepare(
                "SELECT name, value, heroic FROM item_facts_stats
                 WHERE base_key = ?1 ORDER BY name",
            )?;
            f.stats = stmt
                .query_map(params![&*k], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<(String, i64, Option<i64>)>>>()?;

            let mut stmt = self.conn.prepare(
                "SELECT slot, MIN(item), MIN(source_key) FROM item_augments
                 WHERE base_key = ?1
                 GROUP BY slot ORDER BY slot",
            )?;
            let slots = stmt
                .query_map(params![&*k], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            // An effect is attributed to a socket when the augment's own page
            // lists the same effect. Without that page nothing is claimed:
            // the effect stays the item's until something says otherwise.
            for (slot, item, source_key) in slots {
                let their: Vec<String> = self
                    .conn
                    .query_row(
                        "SELECT effects FROM item_facts
                         WHERE (base_key = ?1 OR base_key = ?2) LIMIT 1",
                        params![&source_key, key(&item)],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();

                for line in &mut f.effects {
                    if line.from.is_none() && their.iter().any(|t| t == &line.text) {
                        line.from = Some(item.clone());
                    }
                }

                let known: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM item_facts
                     WHERE (base_key = ?1 OR base_key = ?2)",
                    params![&source_key, key(&item)],
                    |r| r.get(0),
                )?;
                f.augments.push(AugmentView { slot, item, known: known > 0 });
            }
        }
        Ok(out)
    }

    /// Every faction anybody has been seen to move, and by how much.
    pub fn factions(&self) -> Result<Vec<FactionSummary>> {
        // Both halves, unioned. A faction nobody has killed for is still a
        // faction: New Sebilisian Expedition moves entirely on hand-ins, and
        // listing only what dies for it would leave it off the page whose
        // whole job is to enumerate them.
        let mut stmt = self.conn.prepare(
            "SELECT MIN(faction), faction_key,
                    COUNT(DISTINCT creature_key || '/' || zone_key), SUM(kills), 0
             FROM faction_hits GROUP BY faction_key
             UNION ALL
             SELECT MIN(faction), faction_key, 0, 0, COUNT(DISTINCT base_key)
             FROM turnins GROUP BY faction_key",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?.max(0) as u64,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut by_key: BTreeMap<String, FactionSummary> = BTreeMap::new();
        for (name, k, creatures, kills, items) in rows {
            let e = by_key.entry(k).or_insert_with(|| FactionSummary {
                name,
                id: 0,
                category: String::new(),
                floor: 0,
                ceiling: 0,
                affects: 0,
                in_catalogue: false,
                creatures: 0,
                kills: 0,
                items: 0,
                raises: 0,
                lowers: 0,
            });
            e.creatures += creatures;
            e.kills += kills;
            e.items += items;
        }
        // Now the client's own table, which is the list of what exists
        // rather than of what anybody has angered. Observations are folded
        // onto it where the names meet, and a faction nobody has touched
        // still appears — that is the point of having the catalogue.
        let mut stmt = self.conn.prepare(
            "SELECT f.id, f.name, f.name_key, f.floor, f.ceiling, f.category,
                    (SELECT COUNT(*) FROM faction_modifiers m
                      WHERE m.faction = f.id AND m.adjust <> 0)
             FROM factions f",
        )?;
        let catalogue = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Onto the observations by name where one matches, and as its own
        // row where none does. Keyed on the client's id and not on the name:
        // Citizens of Takish-Hiz and Deklean Korgad are each two factions
        // with one name between them, and keying on the name lost one of
        // each without saying so.
        let mut out: Vec<FactionSummary> = Vec::new();
        for (id, name, k, floor, ceiling, category, affects) in catalogue {
            let mut e = by_key.remove(&k).unwrap_or_else(|| FactionSummary {
                name: name.clone(),
                id: 0,
                category: String::new(),
                floor: 0,
                ceiling: 0,
                affects: 0,
                in_catalogue: false,
                creatures: 0,
                kills: 0,
                items: 0,
                raises: 0,
                lowers: 0,
            });
            e.name = name;
            e.id = id;
            e.floor = floor;
            e.ceiling = ceiling;
            e.category = category;
            e.affects = affects;
            e.in_catalogue = true;
            out.push(e);
        }
        // Whatever the catalogue did not claim: seen in a log, not listed.
        out.extend(by_key.into_values());

        // Whether something raises or lowers is a property of the amounts,
        // which are JSON, so it is counted here rather than in SQL.
        for f in &mut out {
            if f.creatures == 0 && f.items == 0 {
                continue;
            }
            let moves = self
                .faction(&f.name)?
                .into_iter()
                .map(|h| h.adjustments)
                .chain(
                    self.turnins_for_faction(&f.name)?
                        .into_iter()
                        .map(|t| t.adjustments),
                );
            for adjustments in moves {
                if adjustments.iter().any(|a| a.amount > 0) {
                    f.raises += 1;
                }
                if adjustments.iter().any(|a| a.amount < 0) {
                    f.lowers += 1;
                }
            }
        }
        // What has been seen first, then the rest of the catalogue by name.
        // A page that led with 624 untouched factions would bury the dozen
        // anybody has actually met.
        out.sort_by(|a, b| {
            (b.creatures + b.items)
                .cmp(&(a.creatures + a.items))
                .then(a.name.cmp(&b.name))
        });
        Ok(out)
    }

    /// Everything that moves one faction.
    /// What the client's table says about a faction, or None if it names no
    /// such faction.
    ///
    /// Separate from `faction`, which returns what a log saw move. A page
    /// wants both and neither implies the other: 619 of the 624 factions the
    /// client names have never been observed, and a handful have been
    /// observed under names the catalogue does not carry.
    pub fn faction_facts(&self, name: &str) -> Result<Option<FactionFacts>> {
        let Some((id, name, floor, ceiling, category)) = self
            .conn
            .query_row(
                // Lowest id wins, so the choice is at least stable. Two
                // names are shared by two factions each -- Citizens of
                // Takish-Hiz is 1085 and 1750, Deklean Korgad is 1569 and
                // 1578 -- and pages are addressed by name site-wide, so the
                // other of each pair has nowhere to live. Four rows out of
                // 624, and a URL scheme is not worth changing over it, but
                // the ordering means it is the same four every time.
                "SELECT id, name, floor, ceiling, category FROM factions
                  WHERE name_key = ?1 ORDER BY id",
                params![key(name)],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        // Worst first, then by name: a -1000 is what somebody came to find
        // out and a -50 is a footnote beside it.
        let mut stmt = self.conn.prepare(
            "SELECT who, who_name, kind, adjust FROM faction_modifiers
              WHERE faction = ?1 AND adjust <> 0
              ORDER BY adjust, who_name",
        )?;
        let all = stmt
            .query_map(params![id], |r| {
                Ok(FactionEdge {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    adjust: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let of = |k: &str| -> Vec<FactionEdge> {
            all.iter().filter(|e| e.kind == k).cloned().collect()
        };
        Ok(Some(FactionFacts {
            id,
            name,
            floor,
            ceiling,
            category,
            by_race: of("race"),
            by_class: of("class"),
            by_deity: of("deity"),
        }))
    }

    pub fn faction(&self, name: &str) -> Result<Vec<FactionRow>> {
        self.faction_where("faction_key = ?1", &key(name))
    }

    /// Everything one creature's death moves.
    pub fn faction_for_creature(&self, npc: &str) -> Result<Vec<FactionRow>> {
        self.faction_where("creature_key = ?1", &key(npc))
    }

    fn faction_where(&self, pred: &str, arg: &str) -> Result<Vec<FactionRow>> {
        let sql = format!(
            "SELECT MIN(creature), MIN(faction), MIN(adjustments), SUM(kills), MIN(zone)
             FROM faction_hits WHERE {pred}
             GROUP BY creature_key, zone_key, faction_key"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut v = stmt
            .query_map(params![arg], |r| {
                Ok(FactionRow {
                    creature: r.get(0)?,
                    faction: r.get(1)?,
                    adjustments: serde_json::from_str(&r.get::<_, String>(2)?)
                        .unwrap_or_default(),
                    kills: r.get::<_, i64>(3)?.max(0) as u64,
                    zone: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Grouped by place first, then biggest movers within it: a creature's
        // faction only means anything alongside where it was killed.
        v.sort_by(|a, b| {
            a.zone.cmp(&b.zone)
                .then(b.peak().abs().cmp(&a.peak().abs()))
                .then(b.peak().cmp(&a.peak()))
                .then(a.creature.cmp(&b.creature))
        });
        Ok(v)
    }

    /// Load the game's spell database, replacing whatever was there.
    ///
    /// Replace rather than merge, and per game rather than per contributor.
    /// This is not somebody's observation to be reconciled with somebody
    /// else's — it is a file that ships with the client, so the only
    /// meaningful question is which patch it came from, and the answer is
    /// always "the most recent one loaded".
    pub fn load_spells(&mut self, file: &SpellFile) -> Result<usize> {
        check_game_tag(&file.game, "spell file")?;

        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM spells", [])?;
        tx.execute("DELETE FROM spell_classes", [])?;

        for s in &file.spells {
            let min_level = s.classes.values().copied().min().unwrap_or(0);
            tx.execute(
                "INSERT OR REPLACE INTO spells
                 (id, name, name_key, loose_key, mana, range_, aoe_range,
                 cast_ms, recovery_ms, recast_ms, duration_formula,
                 duration_ticks, resist, target, skill, icon, gem_icon,
                 description, effects, reagents, messages, min_level,
                 class_count, line, expansion, expansion_order, upgrade_of,
                 recourse, hate, hit_number, max_targets, endurance, discipline,
                 bonus_hate, aoe_duration, category, subcategory, timer_id,
                 teleport_zone)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39)",
                params![s.id as i64, s.name, key(&s.name),
                    crate::spells::loose_key(&s.name), s.mana, s.range,
                    s.aoe_range, s.cast_ms, s.recovery_ms, s.recast_ms,
                    s.duration_formula, s.duration_ticks, s.resist, s.target,
                    s.skill, s.icon as i64, s.gem_icon as i64, s.description,
                    serde_json::to_string(&s.effects)?,
                    serde_json::to_string(&s.reagents)?,
                    serde_json::to_string(&s.messages)?,
                    min_level, s.classes.len() as i64, s.line, s.expansion,
                    s.expansion_order, s.upgrade_of,
                    s.recourse, s.hate, s.hit_number, s.max_targets,
                    s.endurance, s.discipline, s.bonus_hate, s.aoe_duration,
                    s.category, s.subcategory, s.timer_id, s.teleport_zone,
                ],
            )?;
            for (class, level) in &s.classes {
                tx.execute(
                    "INSERT OR REPLACE INTO spell_classes (id, class, level)
                     VALUES (?1,?2,?3)",
                    params![s.id as i64, class, level],
                )?;
            }
        }
        tx.commit()?;
        Ok(file.spells.len())
    }

    /// Spells matching a search, newest-style filters applied in SQL.
    ///
    /// `class` narrows to what one class can cast, which is the question the
    /// page is nearly always asked. `castable` drops the forty thousand rows
    /// no player class can reach — creature abilities, event scripts and the
    /// studio's own test spells — which are real entries and worth being able
    /// to see, but are noise for anyone browsing.
    pub fn spells(
        &self,
        needle: &str,
        class: Option<&str>,
        castable: bool,
        sort: SpellSort,
        expansion: &str,
        category: &str,
        level: Option<(i64, bool)>,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<SpellRow>, usize)> {
        // The SQL and its arguments are built together, one appending to the
        // other. rusqlite counts parameters by the highest index the query
        // mentions, so a bound argument the WHERE clause happens not to
        // reference is not ignored — it is an error, and building the two
        // halves separately is how you get one.
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        // Starts with a predicate that is always true rather than empty, so
        // the `WHERE {cond}` below stays well formed when no filter is asked
        // for. It used to start with the game, which was that predicate by
        // accident; saying so outright is what the game leaving cost here.
        let mut where_ = vec!["1 = 1".to_string()];
        let mut n = 0;

        let needle_key = key(needle);
        if !needle_key.is_empty() {
            n += 1;
            if needle_key.chars().count() >= TRIGRAM_MIN {
                // The trigram index, which is the only kind that can find a
                // substring. Quoted as an FTS5 string so a needle containing
                // its query syntax is a needle and not an expression; the
                // doubling is FTS5's own escape for a quote.
                //
                // A subquery rather than a join, and the difference is not
                // stylistic. Written as `JOIN spells_fts f ON f.rowid = s.rowid`
                // the planner takes spells_browse as the driving table — it
                // covers game and class_count, so it looks cheap — and then
                // re-runs the MATCH for each of the 34,000 rows it walks.
                // That measured 5.2 seconds a page. As a subquery the MATCH
                // is evaluated once into a list, and the same page is 4ms.
                //
                // The two indexes added here can defeat each other, in other
                // words, and this is the shape where they do not.
                where_.push(format!(
                    "s.rowid IN (SELECT rowid FROM spells_fts WHERE name_key MATCH ?{n})"
                ));
                args.push(Box::new(format!("\"{}\"", needle_key.replace('"', "\"\""))));
            } else {
                // Under three characters there are no trigrams to look up, so
                // this is the scan it always was. It is also the case where a
                // scan matters least: one or two letters match most of the
                // table, and nobody searching "ar" is looking for a spell.
                where_.push(format!("s.name_key LIKE ?{n}"));
                args.push(Box::new(format!("%{needle_key}%")));
            }
        }
        if castable {
            where_.push("s.class_count > 0".into());
        }
        if !expansion.trim().is_empty() {
            n += 1;
            where_.push(format!("s.expansion = ?{n}"));
            args.push(Box::new(expansion.trim().to_string()));
        }
        // The client's own grouping, matched on either level of it: picking
        // "Direct Damage" gets the category, picking "Fire" gets the
        // subcategory, and a reader browsing does not have to know which of
        // the two they are looking at.
        if !category.trim().is_empty() {
            n += 1;
            where_.push(format!("(s.category = ?{n} OR s.subcategory = ?{n})"));
            args.push(Box::new(category.trim().to_string()));
        }
        // At or above a level, or at or below it. Measured against the
        // earliest level any class reaches the spell — the same number the
        // list already shows — and never against the values that are not
        // levels, so "level 100 and below" does not sweep in the 254s.
        if let Some((at, at_or_above)) = level {
            n += 1;
            where_.push(format!(
                "(s.min_level > 0 AND s.min_level < {} AND s.min_level {} ?{n})",
                not_a_level!(),
                if at_or_above { ">=" } else { "<=" }
            ));
            args.push(Box::new(at));
        }
        let join = match class {
            Some(c) => {
                n += 1;
                where_.push(format!("c.class = ?{n}"));
                args.push(Box::new(c.to_string()));
                "JOIN spell_classes c ON c.id = s.id"
            }
            None => "",
        };
        let cond = where_.join(" AND ");

        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM spells s {join} WHERE {cond}"),
            rusqlite::params_from_iter(args.iter().map(|a| a.as_ref())),
            |r| r.get(0),
        )?;

        let sql = format!(
            "SELECT s.id, s.name, s.mana, s.icon, s.duration_formula,
                    s.duration_ticks, s.resist, s.target, s.skill,
                    s.min_level, s.class_count, s.description, s.effects
             FROM spells s {join} WHERE {cond}
             ORDER BY {order} LIMIT ?{} OFFSET ?{}",
            n + 1,
            n + 2,
            order = sort.sql(class.is_some()),
        );
        args.push(Box::new(limit as i64));
        args.push(Box::new(offset as i64));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(args.iter().map(|a| a.as_ref())),
                |r| {
                    Ok(SpellRow {
                        id: r.get::<_, i64>(0)? as u32,
                        name: r.get(1)?,
                        mana: r.get(2)?,
                        icon: r.get::<_, i64>(3)? as u32,
                        duration_formula: r.get(4)?,
                        duration_ticks: r.get(5)?,
                        resist: r.get(6)?,
                        target: r.get(7)?,
                        skill: r.get(8)?,
                        min_level: r.get(9)?,
                        class_count: r.get::<_, i64>(10)? as usize,
                        description: r.get(11)?,
                        effects: serde_json::from_str(&r.get::<_, String>(12)?)
                            .unwrap_or_default(),
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, total.max(0) as usize))
    }

    /// The ids of every spell in this game with exactly this name.
    ///
    /// Case and surrounding space are forgiven, because those are typing, not
    /// naming. Nothing else is: a guide that says "Boil Blood" and gets back
    /// something merely similar has published a wrong number as a fact, which
    /// is worse for the reader than getting nothing back.
    ///
    /// Several ids is the normal answer, not the exception — every rank of a
    /// spell carries the base name, and both games number their own copies.
    /// Ordered lowest level first so a caller taking the head of the list
    /// gets the earliest version rather than an arbitrary one.
    pub fn spell_ids_named(&self, name: &str, limit: i64) -> Result<Vec<u32>> {
        let key = name.trim().to_lowercase();
        if key.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id FROM spells
             WHERE name_key = ?1
             ORDER BY CASE WHEN min_level = 0 OR min_level >= 250 THEN 1 ELSE 0 END,
                      min_level, id
             LIMIT ?2",
        )?;
        let ids = stmt
            .query_map(params![key, limit], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(ids.into_iter().map(|i| i as u32).collect())
    }

    pub fn spell(&self, id: u32) -> Result<Option<SpellPage>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, name, mana, range_, aoe_range, cast_ms, recovery_ms,
                        recast_ms, duration_formula, duration_ticks, resist,
                        target, skill, icon, gem_icon, description, effects,
                        reagents, messages, line, expansion, upgrade_of,
                        recourse, hate, hit_number, max_targets,
                        endurance, discipline, bonus_hate, aoe_duration,
                        category, subcategory, timer_id, teleport_zone
                 FROM spells WHERE id = ?1",
                params![id as i64],
                |r| {
                    Ok(SpellPage {
                        id: r.get::<_, i64>(0)? as u32,
                        name: r.get(1)?,
                        line: r.get(19)?,
                        upgrade_of: r.get(21)?,
                        refs: Vec::new(),
                        named: Vec::new(),
                        recourse: r.get(22)?,
                        hate: r.get(23)?,
                        hit_number: r.get(24)?,
                        max_targets: r.get(25)?,
                        endurance: r.get(26)?,
                        discipline: r.get(27)?,
                        bonus_hate: r.get(28)?,
                        aoe_duration: r.get(29)?,
                        category: r.get(30)?,
                        subcategory: r.get(31)?,
                        timer_id: r.get(32)?,
                        teleport_zone: r.get(33)?,
                        expansion: r.get(20)?,
                        line_members: Vec::new(),
                        on_items: Vec::new(),
                        on_items_total: 0,
                        mana: r.get(2)?,
                        range: r.get(3)?,
                        aoe_range: r.get(4)?,
                        cast_ms: r.get(5)?,
                        recovery_ms: r.get(6)?,
                        recast_ms: r.get(7)?,
                        duration_formula: r.get(8)?,
                        duration_ticks: r.get(9)?,
                        resist: r.get(10)?,
                        target: r.get(11)?,
                        skill: r.get(12)?,
                        icon: r.get::<_, i64>(13)? as u32,
                        gem_icon: r.get::<_, i64>(14)? as u32,
                        description: r.get(15)?,
                        effects: serde_json::from_str(&r.get::<_, String>(16)?)
                            .unwrap_or_default(),
                        reagents: serde_json::from_str(&r.get::<_, String>(17)?)
                            .unwrap_or_default(),
                        messages: serde_json::from_str(&r.get::<_, String>(18)?)
                            .unwrap_or_default(),
                        classes: Vec::new(),
                        items: SpellItems::default(),
                        reagent_names: Vec::new(),
                    })
                },
            )
            .optional()?;
        let Some(mut page) = row else { return Ok(None) };

        let mut stmt = self.conn.prepare(
            "SELECT class, level FROM spell_classes
             WHERE id = ?1 ORDER BY level, class",
        )?;
        page.classes = stmt
            .query_map(params![id as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        page.items = self.spell_items(&page.name)?;

        // A reagent is an item id, and eqdb learns item ids from inventory
        // dumps. Where the two meet, the page can name the component and link
        // to it; where they do not, the number is shown as the number it is.
        for r in &page.reagents {
            let name: Option<String> = self
                .conn
                .query_row(
                    "SELECT MIN(item) FROM item_ids WHERE item_id = ?1",
                    params![r.item_id as i64],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            page.reagent_names.push(name);
        }

        // The rest of the ranks, in rank order, which is id order: Knee
        // Strike I is 16096 and XVII is 73800. Not by level and not by name.
        // Every rank of Knee Strike reads level 254, so a level sort left
        // them in name order, and roman numerals sort as text — I, II, III,
        // IV, IX, V. The client numbers the ranks; this follows it.
        //
        // A level at or past the sentinel is reported as none, because 254
        // is what the column holds for "no class learns this" and printing
        // it as a level says the spell needs a character 124 levels past the
        // cap.
        //
        // Grouped on the rank group and not on `line`. `line` reads like the
        // right column and is not: 398 of its values are small numbers that
        // group nothing, so Knee Strike II listed 2,083 spells as its
        // progression, Rampage and Shield of Songs among them.
        if page.upgrade_of != 0 {
            let mut stmt = self.conn.prepare(
                concat!(
                    "SELECT id, name,
                            CASE WHEN min_level >= ", not_a_level!(),
                           " THEN 0 ELSE min_level END
                     FROM spells
                     WHERE upgrade_of = ?1
                     ORDER BY id"
                ),
            )?;
            page.line_members = stmt
                .query_map(params![page.upgrade_of], |r| {
                    Ok((r.get::<_, i64>(0)? as u32, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }

        // How many to name before the list is a wall. Use Ability is on 40
        // items eqdb has met and thousands in the catalogue; a reader wants
        // to see that it is common and click one, not scroll past hundreds.
        page.refs = self.spell_refs(
            &[(page.description.as_str(), page.effects.as_slice())],
            &[page.recourse],
        )?;
        page.named =
            self.spell_named(&[(page.description.as_str(), page.effects.as_slice())])?;

        const MOST_ITEMS: usize = 40;
        let (on_items, on_items_total) = self.items_with_effect(id, MOST_ITEMS)?;
        page.on_items = on_items;
        page.on_items_total = on_items_total;

        Ok(Some(page))
    }

    /// The spell id a name refers to, if exactly one spell answers to it.
    ///
    /// Matching is exact first. Only when nothing matches exactly does the
    /// punctuation-insensitive key get a turn, and then only if it covers a
    /// single spell name — item names and spell names are transcribed by
    /// different hands and drift on apostrophes, but collapsing punctuation
    /// also merges Frost Bolt with Frostbolt, and a link to the wrong spell
    /// is worse than no link.
    ///
    /// A name shared by several spells returns the lowest id, which is the
    /// original of a line rather than one of its later ranks.
    pub fn spell_by_name(&self, name: &str) -> Result<Option<u32>> {
        Ok(self.resolve_spell(name)?.map(|(id, _)| id))
    }

    /// The spell a name refers to, and the upgrade rank the name carried.
    ///
    /// EverQuest Legends upgrades spells the way it upgrades gear, writing the
    /// rank into the name — and, as with an item's `+4`, the rank is not in
    /// the game's files. `Chords of Dissonance IV` therefore matches nothing
    /// exactly, and stripping the numeral is what lets it reach the spell it
    /// is a copy of.
    ///
    /// Stripping happens last, after both the exact and the
    /// punctuation-insensitive lookups have failed, so a spell whose real name
    /// ends in something numeral-shaped is found as itself first.
    pub fn resolve_spell(&self, name: &str) -> Result<Option<(u32, Option<u8>)>> {
        if let Some(id) = self.spell_exactly(name)? {
            return Ok(Some((id, None)));
        }
        let (base, rank) = crate::spells::split_rank(name);
        if rank.is_some() {
            if let Some(id) = self.spell_exactly(base)? {
                return Ok(Some((id, rank)));
            }
        }
        Ok(None)
    }

    fn spell_exactly(&self, name: &str) -> Result<Option<u32>> {
        let exact: Option<i64> = self
            .conn
            .query_row(
                "SELECT MIN(id) FROM spells WHERE name_key = ?1",
                params![key(name)],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if let Some(id) = exact {
            return Ok(Some(id.max(0) as u32));
        }
        let loose: Option<i64> = self
            .conn
            .query_row(
                "SELECT MIN(id) FROM spells WHERE loose_key = ?1
                 HAVING COUNT(DISTINCT name_key) = 1",
                params![crate::spells::loose_key(name)],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(loose.map(|id| id.max(0) as u32))
    }

    /// Everything on file that gives somebody this spell.
    ///
    /// Two routes, and they are different kinds of claim. A scroll is
    /// inferred from its name and nothing else — `Song: Cassindra's Chorus of
    /// Clarity` teaches the spell it is named after, which nothing in a log
    /// or a tooltip actually states. An item effect is read off a tooltip
    /// somebody transcribed. The page keeps them apart and says which is
    /// which.
    pub fn spell_items(&self, spell: &str) -> Result<SpellItems> {
        let k = key(spell);
        let mut stmt = self.conn.prepare(
            "SELECT MIN(item), MIN(kind), MIN(detail) FROM item_effects
             WHERE spell_key = ?1
             GROUP BY base_key ORDER BY 1",
        )?;
        let effects = stmt
            .query_map(params![&k], |r| {
                Ok(SpellItem {
                    item: r.get(0)?,
                    kind: r.get(1)?,
                    detail: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // A scroll's name is the spell's with a word in front, so the search
        // runs the other way: build the candidate names and look those up.
        // Cheaper than scanning every item, and it cannot half-match.
        let mut scrolls = Vec::new();
        for prefix in ["Spell", "Song", "Tome", "Scroll"] {
            let candidate = format!("{prefix}: {spell}");
            let bk = base_key(&candidate);
            let found: Option<String> = self
                .conn
                .query_row(
                    "SELECT item FROM (
                        SELECT item FROM drops WHERE base_key = ?1
                        UNION SELECT item FROM vendors WHERE base_key = ?1
                     ) LIMIT 1",
                    params![bk],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(item) = found {
                scrolls.push(item);
            }
        }
        Ok(SpellItems { scrolls, effects })
    }

    /// The spells an item's tooltip says it casts, resolved where possible.
    ///
    /// `spell` is always the tooltip's own wording. `spell_id` is filled only
    /// where that wording names a spell the database holds; where it does
    /// not, the effect is still shown, as text. A tooltip transcribed from a
    /// screenshot can misread a name, and an unlinked effect is the visible
    /// symptom of that rather than a silent omission.
    pub fn item_spells(&self, item: &str) -> Result<Vec<ItemSpell>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(kind), MIN(spell), MIN(detail) FROM item_effects
             WHERE base_key = ?1
             GROUP BY kind, spell_key ORDER BY MIN(spell)",
        )?;
        let rows = stmt
            .query_map(params![base_key(item)], |r| {
                Ok(ItemSpell {
                    kind: r.get(0)?,
                    spell: r.get(1)?,
                    detail: r.get(2)?,
                    spell_id: None,
                    rank: None,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|mut e| {
                if let Some((id, rank)) = self.resolve_spell(&e.spell)? {
                    e.spell_id = Some(id);
                    e.rank = rank;
                }
                Ok(e)
            })
            .collect()
    }

    /// How many spells are on file for a game, for the front page census.
    pub fn spell_count(&self) -> Result<u64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM spells",
            [],
            |r| r.get::<_, i64>(0),
        )? as u64)
    }

    /// What handing things to one NPC is worth.
    pub fn turnins_for_npc(&self, npc: &str) -> Result<Vec<TurnInRow>> {
        self.turnins_where("npc_key = ?1", &key(npc))
    }

    /// What handing one item anywhere is worth.
    pub fn turnins_for_item(&self, item: &str) -> Result<Vec<TurnInRow>> {
        self.turnins_where("base_key = ?1", &base_key(item))
    }

    /// Everything anybody has been seen to hand over for one faction.
    pub fn turnins_for_faction(&self, faction: &str) -> Result<Vec<TurnInRow>> {
        self.turnins_where("faction_key = ?1", &key(faction))
    }

    fn turnins_where(&self, pred: &str, arg: &str) -> Result<Vec<TurnInRow>> {
        let sql = format!(
            "SELECT MIN(npc), MIN(item), MIN(faction), MIN(adjustments),
                    SUM(offered), SUM(handins)
             FROM turnins WHERE {pred}
             GROUP BY npc_key, base_key, faction_key"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut v = stmt
            .query_map(params![arg], |r| {
                Ok(TurnInRow {
                    npc: r.get(0)?,
                    item: r.get(1)?,
                    faction: r.get(2)?,
                    adjustments: serde_json::from_str(&r.get::<_, String>(3)?)
                        .unwrap_or_default(),
                    offered: r.get::<_, i64>(4)?.max(0) as u64,
                    handins: r.get::<_, i64>(5)?.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Item first, then biggest mover: the comparison a reader came for is
        // between two items, so the items must not be interleaved.
        v.sort_by(|a, b| {
            a.item
                .cmp(&b.item)
                .then(b.peak().abs().cmp(&a.peak().abs()))
                .then(a.faction.cmp(&b.faction))
        });
        Ok(v)
    }

    /// Every achievement, from the client's table and from what was seen.
    ///
    /// The two sources answer different questions and are folded onto one
    /// list. The client's table says what exists — 6,574 of them, with
    /// points, a category path and the components each is made of. A log
    /// says which of them somebody announced completing, and occasionally
    /// names one the catalogue does not, which is kept rather than dropped:
    /// it means the catalogue is stale or the name differs, and both are
    /// worth seeing.
    /// The release order of every expansion, by name, for sorting things
    /// whose categories are expansion names — achievements and AA both.
    ///
    /// From the spells table, which carries the client's own numbering, so
    /// the order is the game's rather than a catalogue's guess. Names the
    /// client does not know sort last.
    pub fn expansion_order(&self) -> Result<BTreeMap<String, i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT expansion, MIN(expansion_order) FROM spells
              WHERE expansion <> '' AND expansion_order > 0
              GROUP BY expansion",
        )?;
        let mut out = BTreeMap::new();
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (name, order) = row?;
            out.insert(name, order);
        }
        Ok(out)
    }

    pub fn achievements(&self) -> Result<Vec<AchievementView>> {
        // The catalogue is keyed on its own id, not on the name. Sixteen
        // classes have an achievement called "Epic 1.0" and they are sixteen
        // achievements with sixteen sets of requirements; keying on the name
        // collapsed 209 of them into whichever was read last.
        let mut out: Vec<AchievementView> = Vec::new();

        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, a.name_key, a.description, a.points,
                    a.category, a.path,
                    (SELECT json_group_array(s.text) FROM (
                        SELECT text FROM achievement_steps
                         WHERE achievement = a.id
                         ORDER BY seq) s)
             FROM achievement_catalogue a",
        )?;
        for row in stmt.query_map([], |r| {
            Ok(AchievementView {
                id: r.get(0)?,
                name: r.get(1)?,
                category: r.get(5)?,
                description: r.get(3)?,
                points: r.get(4)?,
                path: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                requirements: serde_json::from_str(&r.get::<_, String>(7)?)
                    .unwrap_or_default(),
                in_catalogue: true,
            })
        })? {
            let a = row?;
            out.push(a);
        }

        // Achievements known only from an uploaded log are not listed. Every
        // one of them (133, all from one upload) was EverQuest Legends:
        // "Untapped Potential", its faction progression. The live client's
        // table is the whole of live's achievements.

        // Roots are expansion names, so they sort by release. Anything the
        // client has no expansion for — General, Slayer, The Hero's Journey
        // — follows, alphabetically.
        let order = self.expansion_order()?;
        let rank = |a: &AchievementView| {
            a.path
                .first()
                .and_then(|root| order.get(root))
                .copied()
                .unwrap_or(i64::MAX)
        };
        out.sort_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.path.first().cmp(&b.path.first()))
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// Serve unreleased things as well. The dev server only.
    pub fn show_unpublished(&mut self, yes: bool) {
        self.show_unpublished = yes;
    }

    /// The released-only condition on a quest, or nothing in dev mode.
    ///
    /// One string, used by every quest reader and by the counts, so a quest
    /// held back cannot come out through a zone page or a census total while
    /// its own page 404s. `q` is the quests table.
    fn published_only(&self) -> &'static str {
        if self.show_unpublished {
            ""
        } else {
            " AND EXISTS (SELECT 1 FROM published p
                          WHERE p.kind = 'quest'
                            AND p.key = q.name_key)"
        }
    }

    /// Release a quest, or take it back. Returns whether anything changed.
    pub fn publish_quest(&self, name: &str, yes: bool) -> Result<bool> {
        let n = if yes {
            self.conn.execute(
                "INSERT OR IGNORE INTO published (kind, key, marked)
                 VALUES ('quest', ?1, ?2)",
                params![key(name),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0)
                ],
            )?
        } else {
            self.conn.execute(
                "DELETE FROM published
                 WHERE kind = 'quest' AND key = ?1",
                params![key(name)],
            )?
        };
        Ok(n > 0)
    }

    /// Every quest in a game and whether it has been released, for a tool
    /// that has to show what is waiting.
    pub fn quest_release_list(&self) -> Result<Vec<(String, bool)>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(q.name), EXISTS (
                 SELECT 1 FROM published p
                 WHERE p.kind = 'quest' AND p.key = q.name_key)
             FROM quests q
             GROUP BY q.name_key ORDER BY MIN(q.name)",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? == 1)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Every zone whose shortname is known, as (game, display name,
    /// shortname).
    ///
    /// The shortname is what the client calls a zone in its own files —
    /// gukbottom for the Ruins of Old Guk — and it is learned from logs
    /// rather than shipped: nothing in the client states the pair. Only the
    /// zones somebody has actually stood in have one.
    pub fn zone_shortnames(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(zone), zone_short FROM zone_shortnames
             WHERE zone_short <> '' GROUP BY zone_key",
        )?;
        let v = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The zone a shortname refers to, or nothing.
    pub fn zone_by_short(&self, short: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT MIN(zone) FROM zone_shortnames
                 WHERE zone_short = ?1",
                params![short.trim().to_lowercase()],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Faction names that have a page, for finding them inside prose.
    ///
    /// Only the ones a log has actually seen move. The client's table names
    /// 624 factions and five of them have a page here, so linking from the
    /// catalogue pointed 617 achievement components at a 404 — the same
    /// mistake as linking an item nobody has met, made in a different place.
    ///
    /// A faction page is built from faction_hits, so that is what decides
    /// whether there is somewhere to link to.
    pub fn faction_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT faction FROM faction_hits
             WHERE faction <> ''",
        )?;
        let v = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Names of items eqdb has met, for the same purpose. Only met ones: an
    /// item page that would 404 is not worth linking to, and the catalogue's
    /// 144,000 names are not the site's to advertise.
    pub fn met_item_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT item FROM item_ids WHERE item <> ''",
        )?;
        let v = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// The spells a batch of descriptions refer to with `*<id>`.
    ///
    /// One query for a whole page rather than one per row: references are
    /// rare — thirteen in four thousand spells — but a search page renders a
    /// hundred descriptions and should not do a hundred lookups to find that
    /// out. Reads the ids straight out of the text, since that is where the
    /// client puts them.
    pub fn spell_refs(
        &self,
        rows: &[(&str, &[crate::spells::Effect])],
        extra: &[i64],
    ) -> Result<Vec<crate::spells::SpellRef>> {
        // The id is usually not written out: `*$3` points at the effect slot
        // holding it, which is where a trigger keeps it. Both forms are read
        // here so the lookup asks for the same spells the renderer will want.
        let mut want: Vec<u32> = Vec::new();
        for (d, effects) in rows {
            let mut rest = *d;
            while let Some(at) = rest.find('*') {
                rest = &rest[at + 1..];
                let mut it = rest.chars();
                let id = match it.next() {
                    Some(c) if c.is_ascii_digit() => rest
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<u32>()
                        .ok(),
                    Some(w @ ('#' | '$' | '@')) => {
                        let n: i64 = it
                            .take_while(|c| c.is_ascii_digit())
                            .collect::<String>()
                            .parse()
                            .unwrap_or(-1);
                        effects.iter().find(|e| e.slot == n).map(|e| match w {
                            '#' => e.base,
                            '@' => if e.max == 0 { e.base } else { e.max },
                            _ => e.base2,
                        } as u32)
                    }
                    _ => None,
                };
                if let Some(id) = id {
                    if id > 0 && !want.contains(&id) {
                        want.push(id);
                    }
                }
            }
        }
        for id in extra {
            if let Ok(id) = u32::try_from(*id) {
                if id > 0 && !want.contains(&id) { want.push(id); }
            }
        }
        if want.is_empty() {
            return Ok(Vec::new());
        }
        let holes = want.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT id, name, effects, duration_formula, duration_ticks, aoe_range
             FROM spells WHERE id IN ({holes})"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        for id in &want {
            args.push(Box::new(*id as i64));
        }
        let refs = stmt
            .query_map(rusqlite::params_from_iter(args.iter().map(|a| a.as_ref())), |r| {
                Ok(crate::spells::SpellRef {
                    id: r.get::<_, i64>(0)? as u32,
                    name: r.get(1)?,
                    effects: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                    duration_formula: r.get(3)?,
                    duration_ticks: r.get(4)?,
                    aoe_range: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(refs)
    }

    /// Put names to the ids a description tags, for the three tags there is
    /// a table to answer with.
    ///
    /// The same shape as `spell_refs`, and for the same reason: the id is
    /// usually not written out. `{45}#12` means "the faction whose id is in
    /// slot 12", so the slots have to be read here to know what to ask for.
    ///
    /// `{11}` is a race and `{39}` is undetermined; neither is looked up, and
    /// a description carrying them keeps its number.
    pub fn spell_named(
        &self,
        rows: &[(&str, &[crate::spells::Effect])],
    ) -> Result<Vec<crate::spells::Named>> {
        // tag -> the ids that tag was written with
        let mut want: std::collections::BTreeMap<u32, Vec<i64>> = Default::default();
        for (d, effects) in rows {
            let mut rest = *d;
            while let Some(at) = rest.find('{') {
                rest = &rest[at + 1..];
                let Some(close) = rest.find('}') else { break };
                let Ok(tag) = rest[..close].parse::<u32>() else { continue };
                if !matches!(tag, 27 | 44 | 45) {
                    continue;
                }
                let after = &rest[close + 1..];
                let mut it = after.chars();
                let id = match it.next() {
                    // Written out, as Axe of Derakor writes an item id.
                    Some(c) if c.is_ascii_digit() => after
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<i64>()
                        .ok(),
                    // Or held in a slot, which is the usual form.
                    Some(w @ ('#' | '$' | '@')) => {
                        let n: i64 = it
                            .take_while(|c| c.is_ascii_digit())
                            .collect::<String>()
                            .parse()
                            .unwrap_or(-1);
                        effects.iter().find(|e| e.slot == n).map(|e| match w {
                            '#' => e.base,
                            '@' => if e.max == 0 { e.base } else { e.max },
                            _ => e.base2,
                        })
                    }
                    _ => None,
                };
                if let Some(id) = id {
                    if id > 0 {
                        let seen = want.entry(tag).or_default();
                        if !seen.contains(&id) {
                            seen.push(id);
                        }
                    }
                }
            }
        }
        let mut out = Vec::new();
        for (tag, ids) in want {
            let holes = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            // A spell line is named by the spells in it rather than by a row
            // of its own, so the lowest id in the line supplies the name --
            // which is the unranked one, "Nurturing Growth" ahead of
            // "Nurturing Growth Rk. II".
            let sql = match tag {
                44 => format!("SELECT id, name FROM item_catalogue WHERE id IN ({holes})"),
                45 => format!("SELECT id, name FROM factions WHERE id IN ({holes})"),
                _ => format!(
                    // `line` is a text column holding a number, so it comes
                    // back cast rather than compared as text.
                    "SELECT CAST(line AS INTEGER), name FROM spells WHERE id IN
                     (SELECT MIN(id) FROM spells WHERE line IN ({holes}) GROUP BY line)"
                ),
            };
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                Ok(crate::spells::Named {
                    tag,
                    id: r.get::<_, i64>(0)?,
                    name: r.get(1)?,
                })
            })?;
            for n in rows {
                out.push(n?);
            }
        }
        Ok(out)
    }

    /// Every key the site routes a page on, and the kind of page it is.
    ///
    /// One list, because the slug index is built from it and so is the check
    /// that no two pages want the same address. Those two have to be asking
    /// about the same set, or the check proves nothing about what is served.
    ///
    /// Spells, recipes and patches are not here: they are addressed by a
    /// numeric id or a date, which needs no slug.
    pub fn page_keys(&self) -> Result<Vec<(&'static str, String)>> {
        // Each kind's own list of what has a page. Where a kind is reachable
        // from more than one table the arms are unioned, because a key that
        // is missing here is a link that falls back to its encoded name --
        // which works, and silently undoes the point of the exercise.
        const SETS: &[(&str, &str)] = &[
            // The materialised list of everything /items shows, which is
            // already the union of the catalogue and what has been met.
            ("item", "SELECT DISTINCT base_key FROM item_index WHERE base_key <> ''"),
            // Every table a creature page reads, not just the profile one.
            // A creature met only as something that dropped an item has a
            // page and would otherwise keep its encoded name.
            ("npc", "SELECT DISTINCT name_key FROM creatures WHERE name_key <> ''
                     UNION SELECT npc_key FROM kills      WHERE npc_key <> ''
                     UNION SELECT npc_key FROM drops      WHERE npc_key <> ''
                     UNION SELECT npc_key FROM turnins    WHERE npc_key <> ''
                     UNION SELECT npc_key FROM drop_zones WHERE npc_key <> ''
                     UNION SELECT merchant_key FROM vendors WHERE merchant_key <> ''
                     UNION SELECT npc_key FROM quest_kills WHERE npc_key <> ''
                     UNION SELECT npc_key FROM quest_npcs WHERE npc_key <> ''"),
            // A zone has a page if something was seen in it, and is addressed
            // by the client's shortname where one is known -- so both, since
            // a zone with a shortname is reachable at either.
            // The three `zone()` looks in, plus the shortnames, which are
            // what a zone is addressed by where one is known.
            ("zone", "SELECT DISTINCT zone_key FROM creatures WHERE zone_key <> ''
                      UNION SELECT zone_key FROM drop_zones WHERE zone_key <> ''
                      UNION SELECT lower(trim(zone)) FROM vendors WHERE zone <> ''
                      UNION SELECT zone_key FROM zone_shortnames WHERE zone_key <> ''
                      UNION SELECT lower(trim(zone_short)) FROM zone_shortnames
                       WHERE zone_short <> ''"),
            ("skill", "SELECT DISTINCT skill_key FROM recipes WHERE skill_key <> ''
                       UNION SELECT skill_key FROM observed_recipes WHERE skill_key <> ''"),
            ("aa", "SELECT DISTINCT name_key FROM aa WHERE name_key <> ''
                    UNION SELECT name_key FROM aa_observed WHERE name_key <> ''
                    UNION SELECT name_key FROM aa_abilities WHERE name_key <> ''"),
            // Both halves, as `factions()` unions them: the client's table is
            // the list of what exists, and a log can name one it does not.
            ("faction", "SELECT DISTINCT name_key FROM factions WHERE name_key <> ''
                         UNION SELECT faction_key FROM faction_hits WHERE faction_key <> ''
                         UNION SELECT faction_key FROM turnins WHERE faction_key <> ''"),
            ("quest", "SELECT DISTINCT name_key FROM quests WHERE name_key <> ''"),
            ("expansion", "SELECT DISTINCT lower(trim(name)) FROM expansions
                            WHERE name <> ''"),
        ];
        let mut out: Vec<(&'static str, String)> = Vec::new();
        for (kind, sql) in SETS {
            let mut stmt = self.conn.prepare(sql)?;
            for k in stmt.query_map([], |r| r.get::<_, String>(0))? {
                let k = k?;
                if !k.trim().is_empty() {
                    out.push((kind, k));
                }
            }
        }
        Ok(out)
    }

    /// Two pages of one kind that want the same address.
    ///
    /// A slug drops characters, so this is the question the strict character
    /// set has to survive, and it is asked rather than assumed because the
    /// answer depends on the names in the database rather than on anything in
    /// the code: one new item called `Backpack!` would change it.
    ///
    /// It is not empty here. Eighteen items collide, every one of them a pair
    /// the catalogue already holds twice under near-identical names --
    /// `djarn's amethyst ring` beside `djarns amethyst ring`, `chocolate
    /// cookie` beside `chocolate cookie?`. The loser of each pair keeps its
    /// encoded-name address, so nothing becomes unreachable; what it loses is
    /// the tidy one. Reported at startup so the number is visible rather than
    /// discovered.
    pub fn slug_clashes(&self) -> Result<Vec<(&'static str, String, Vec<String>)>> {
        let mut by: BTreeMap<(&'static str, String), Vec<String>> = BTreeMap::new();
        for (kind, key) in self.page_keys()? {
            by.entry((kind, crate::slug::slug(&key))).or_default().push(key);
        }
        Ok(by
            .into_iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|((kind, s), v)| (kind, s, v))
            .collect())
    }

    pub fn quests(&self) -> Result<Vec<QuestView>> {
        // Every predicate here has to bind `?2`, since the caller always
        // supplies one. No quest has an empty name, so this selects all of
        // them while keeping the parameter count honest.
        self.quests_where("q.name_key <> ?1", "")
    }

    pub fn quest(&self, name: &str) -> Result<Option<QuestView>> {
        Ok(self
            .quests_where("q.name_key = ?1", &key(name))?
            .into_iter()
            .next())
    }

    /// Quests that ask for a given item, keyed on the item's base name so a
    /// graded copy still answers "what wants this".
    pub fn quests_for_item(&self, item: &str) -> Result<Vec<QuestView>> {
        self.quests_where(
            "q.name_key IN (SELECT name_key FROM quest_items
                             WHERE base_key = ?1)",
            &base_key(item),
        )
    }

    pub fn quests_in_zone(&self, zone: &str) -> Result<Vec<QuestView>> {
        self.quests_where("q.zone_key = ?1", &key(zone))
    }

    fn quests_where(&self, pred: &str, arg: &str) -> Result<Vec<QuestView>> {
        let sql = format!(
            "SELECT MIN(name), MIN(giver), MIN(zone), MIN(classes), MIN(start),
                    MIN(steps), MIN(items), MIN(reward), MIN(notes), MIN(dialogue),
                    MIN(source), MAX(updated), COUNT(DISTINCT contributor),
                    MAX(task), MAX(weekly), MIN(achievement),
                    MIN(NULLIF(expansion, ''))
             FROM quests q WHERE {pred}{gate}
             GROUP BY q.name_key ORDER BY MIN(name)",
            gate = self.published_only()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut v = stmt
            .query_map(params![arg], |r| {
                let json = |s: String| -> Vec<String> {
                    serde_json::from_str(&s).unwrap_or_default()
                };
                Ok(QuestView {
                    name: r.get(0)?,
                    giver: r.get(1)?,
                    zone: r.get(2)?,
                    classes: split_zones(&r.get::<_, String>(3)?),
                    start: r.get(4)?,
                    steps: json(r.get(5)?),
                    items: json(r.get(6)?),
                    reward: r.get(7)?,
                    notes: r.get(8)?,
                    dialogue: serde_json::from_str(&r.get::<_, String>(9)?)
                        .unwrap_or_default(),
                    source: r.get(10)?,
                    updated: r.get(11)?,
                    contributors: r.get::<_, i64>(12)? as u64,
                    task: r.get::<_, i64>(13)? != 0,
                    weekly: r.get::<_, i64>(14)? != 0,
                    achievement: r.get::<_, Option<String>>(15)?.unwrap_or_default(),
                    achievement_points: 0,
                    expansion: r.get::<_, Option<String>>(16)?.unwrap_or_default(),
                    expansion_order: 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Each quest's expansion: the one it names, or else the earliest its
        // zone is listed under, which is where the zone was released. Release
        // order comes along so a page can sort newest first.
        for q in &mut v {
            let found: Option<(String, i64)> = if !q.expansion.is_empty() {
                self.conn
                    .query_row(
                        "SELECT name, sort_order FROM expansions WHERE name = ?1",
                        params![q.expansion],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
            } else if !q.zone.is_empty() {
                self.conn
                    .query_row(
                        "SELECT e.name, e.sort_order FROM expansion_zones z
                         JOIN expansions e ON e.name = z.expansion
                         WHERE z.zone_key = ?1 ORDER BY e.sort_order LIMIT 1",
                        params![key(&q.zone)],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
            } else {
                None
            };
            if let Some((name, order)) = found {
                q.expansion = name;
                q.expansion_order = order;
            }
        }

        // A claimed achievement is only shown when the client's own table has
        // exactly one by that name. A typo, or a name shared by two, reads as
        // no link rather than as a link to the wrong thing — the same rule the
        // spell and item lookups use, for the same reason.
        for q in &mut v {
            if q.achievement.is_empty() {
                continue;
            }
            let found: Option<(String, i64, i64)> = self
                .conn
                .query_row(
                    "SELECT MIN(name), MIN(points), COUNT(*)
                     FROM achievement_catalogue WHERE name = ?1",
                    params![q.achievement],
                    |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get(2)?)),
                )
                .optional()?;
            match found {
                Some((name, points, 1)) => {
                    q.achievement = name;
                    q.achievement_points = points;
                }
                _ => q.achievement.clear(),
            }
        }
        Ok(v)
    }

    pub fn zones(&self) -> Result<Vec<ZoneSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT MIN(zone), MAX(creatures), MAX(kills), MAX(items) FROM (
                SELECT zone_key, MIN(zone) AS zone, COUNT(DISTINCT name_key) AS creatures,
                       SUM(kills) AS kills, 0 AS items
                  FROM creatures GROUP BY zone_key
                UNION ALL
                SELECT zone_key, MIN(zone), 0, 0, COUNT(DISTINCT item_key)
                  FROM drop_zones GROUP BY zone_key
             )
             GROUP BY zone_key
             ORDER BY MAX(kills) DESC, MAX(items) DESC, MIN(zone) ASC",
        )?;
        let v = stmt
            .query_map([], |r| {
                Ok(ZoneSummary {
                    name: r.get(0)?,
                    creatures: r.get(1)?,
                    kills: r.get(2)?,
                    items: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
}

/// Whether a name the parser called a zone is actually one.
///
/// The client prints "You have entered <zone>." when you zone and "You have
/// entered an area where <rule> is allowed." when you cross an invisible
/// boundary inside one. Both begin the same way and the parser read the
/// second as a zone, so "an area where Bind Affinity is allowed" became a
/// place with 57 drops and ten creatures in it — all of them Commonlands
/// mobs, filed away from the zone they were actually killed in.
///
/// The notice is distinguishable three ways and this uses the plainest. It
/// comes as a matched pair, "entered" and then "exited the area where", which
/// no zone does. It is not capitalised, and zone names are. And eqstr_us.txt
/// keeps the two apart by message: 12357 is "You have entered %1." with the
/// zone substituted, while the fixed notices — 6372 for levitation, 12009 for
/// an Arena — carry no substitution at all and are their own strings.
///
/// Rejected here rather than in the parser because a bad zone name should not
/// reach the database whatever sent it. The parser should stop emitting it
/// too; that is a separate fix in a separate repository.
pub fn not_a_zone(name: &str) -> bool {
    let n = name.trim();
    n.is_empty()
        || n.starts_with("an area where")
        || n.starts_with("an Arena")
        || n.starts_with("the area where")
}

fn split_zones(joined: &str) -> Vec<String> {
    let mut v: Vec<String> = joined
        .split('|')
        .map(str::trim)
        .filter(|z| !z.is_empty())
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

// --------------------------------------------------------------------- views

#[derive(Debug, Default, Clone, Serialize)]
pub struct IngestStats {
    /// Rows removed to make room for this contributor's new statement.
    pub replaced: usize,
    pub logs: usize,
    pub drops: usize,
    pub kills: usize,
    pub vendors: usize,
    pub creatures: usize,
    pub recipes: usize,
    pub quests: usize,
    pub aa: usize,
    pub observed_recipes: usize,
    pub achievements: usize,
    pub item_facts: usize,
    pub faction_hits: usize,
    pub turnins: usize,
    pub considers: usize,
    pub item_ids: usize,
    pub markers: usize,
}

/// What the site has *observed*, which is not what it lists.
///
/// Every field here counts something somebody's parses saw: an item that has
/// been looted, bought or crafted, a creature that has been killed, a zone
/// somebody stood in. That was the same thing as "what the site lists" until
/// the item catalogue was published, and then it stopped being: `/items`
/// offers 139,442 pages and this says 3,577, because the other 135,865
/// describe an item nobody here has met.
///
/// Both numbers are true and they answer different questions, so the type
/// carries both rather than picking. `items` stays what it has always been —
/// renaming it would break every reader of `/api/census` to fix a caption —
/// and `items_listed` is beside it saying what the site will actually show
/// you. See `Sections`, which is where the page counts come from.
#[derive(Debug, Clone, Serialize)]
pub struct Census {
    /// Items somebody here has met. See the type's own note.
    pub items: i64,
    /// Items the site will show a page for, catalogue included.
    pub items_listed: i64,
    pub creatures: i64,
    pub zones: i64,
    pub recipes: i64,
    pub drop_sightings: i64,
    pub kills: i64,
    pub quests: i64,
    pub contributors: i64,
    pub logs: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleRecord {
    pub id: String,
    pub contributor: String,
    pub generator: String,
    pub generated_at: i64,
    pub ingested_at: i64,
    pub note: String,
}

/// One person who has contributed, and what their contribution amounts to.
#[derive(Debug, Clone, Serialize)]
pub struct ContributorRecord {
    pub contributor: String,
    /// How many times they have uploaded. Only the last one is live — see
    /// [`Store::contributors`].
    pub updates: i64,
    pub first_at: i64,
    pub last_at: i64,
    /// The note and generator of their most recent upload, which is the one
    /// the site is actually serving.
    pub note: String,
    pub generator: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub kind: String,
    pub name: String,
    pub weight: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemPage {
    pub name: String,
    pub sources: Vec<DropSource>,
    pub vendors: Vec<VendorPrice>,
    pub made_by: Vec<RecipeView>,
    pub used_in: Vec<RecipeView>,
    /// Quests that ask for this item.
    pub wanted_by: Vec<QuestView>,
    /// Spells the item's tooltip says it casts, resolved to spell pages
    /// where the name matches one.
    pub spells: Vec<ItemSpell>,
    /// The spell this item scribes, if its name says it is a scroll: the
    /// name as written, the spell it resolves to, and any rank the name
    /// carried.
    pub teaches: Option<(String, Option<u32>, Option<u8>)>,
    /// Who takes it as a hand-in, and what that is worth. An item's value to
    /// a faction is a fact about the item, so it belongs here as much as on
    /// the quest that happens to ask for it.
    pub turnins: Vec<TurnInRow>,
    /// Tooltip readings, one per grade observed.
    pub facts: Vec<ItemFactsView>,
    /// The game's own id(s). More than one means two items share a name.
    pub item_ids: Vec<u32>,
    /// Recipes reconstructed from watching this item being made, and being
    /// used. Kept apart from `made_by`/`used_in`, which come from the book.
    pub seen_made_by: Vec<ObservedView>,
    pub seen_used_in: Vec<ObservedView>,
    /// A combine hands its tools back rather than consuming them, so a tool
    /// appearing in a component list means something different.
    pub is_tool: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DropSource {
    pub npc: String,
    pub zones: Vec<String>,
    pub looted: u64,
    pub quantity: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub contributors: u64,
    /// Kills of this creature on file. Not a denominator anybody verified
    /// against the looting: corpses go unlooted, so `looted / kills` is a
    /// floor on the drop rate and nothing stronger.
    pub kills: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VendorPrice {
    pub merchant: String,
    pub zone: String,
    pub unit_copper: u64,
    /// Bought at this price.
    pub bought: u64,
    /// Quoted at this price without a sale.
    pub quoted: u64,
    pub last_bought: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecipeView {
    pub id: String,
    pub product: String,
    pub skill: String,
    pub yields: Option<u32>,
    pub trivial: Option<u32>,
    pub containers: Vec<String>,
    pub notes: Vec<String>,
    pub components: Vec<Component>,
    /// False means the inputs were never recorded — which is not the same as
    /// a recipe that takes nothing.
    pub has_components: bool,
    pub contributors: u64,
    /// The expansion it arrived in, from `recipe_expansions`; empty when no
    /// expansion list names it.
    pub expansion: String,
    /// That expansion's place in release order, 0 when there is none.
    pub expansion_order: i64,
}

/// One item looted from one chest in one zone.
#[derive(Debug, Clone, Serialize)]
pub struct ChestDrop {
    pub chest: String,
    pub chest_key: String,
    pub zone: String,
    pub item: String,
    pub looted: u64,
}

/// One NPC at one spawn point. `x`/`y` are map coordinates, as markers are;
/// `loc()` gives the /loc a player types.
#[derive(Debug, Clone, Serialize)]
pub struct NpcSpot {
    pub name: String,
    pub name_key: String,
    pub zone: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// The short name players use for an expansion ("Favors of Fortune" is
/// `fof`), for addresses. Anything not listed takes its initials.
pub fn expansion_code(name: &str) -> String {
    let code = match name {
        "EverQuest" => "classic",
        "Ruins of Kunark" => "rok",
        "Scars of Velious" => "sov",
        "Shadows of Luclin" => "sol",
        "Planes of Power" => "pop",
        "Legacy of Ykesha" => "loy",
        "Lost Dungeons of Norrath" => "ldon",
        "Gates of Discord" => "god",
        "Omens of War" => "oow",
        "Dragons of Norrath" => "don",
        "Depths of Darkhollow" => "dodh",
        "Prophecy of Ro" => "por",
        "The Serpent's Spine" => "tss",
        "The Buried Sea" => "tbs",
        "Secrets of Faydwer" => "sof",
        "Seeds of Destruction" => "sod",
        "Underfoot" => "uf",
        "House of Thule" => "hot",
        "Veil of Alaris" => "voa",
        "Rain of Fear" => "rof",
        "Call of the Forsaken" => "cotf",
        "The Darkened Sea" => "tds",
        "The Broken Mirror" => "tbm",
        "Empires of Kunark" => "eok",
        "Ring of Scale" => "ros",
        "The Burning Lands" => "tbl",
        "Torment of Velious" => "tov",
        "Claws of Veeshan" => "cov",
        "Terror of Luclin" => "tol",
        "Night of Shadows" => "nos",
        "Laurion's Song" => "ls",
        "The Outer Brood" => "tob",
        "Shattering of Ro" => "sor",
        "Favors of Fortune" => "fof",
        _ => "",
    };
    if !code.is_empty() {
        return code.to_string();
    }
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A map position as /loc prints it. Map files store (-x, -y) of the
/// world's axes in the other order, so /loc is (-map y, -map x, z).
pub fn loc_text(x: f64, y: f64, z: f64) -> String {
    format!("{:.0}, {:.0}, {:.0}", -y, -x, z)
}

/// `collected-aa.json`, from tools/import-aa-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AaCollectedFile {
    #[serde(default)]
    pub aas: Vec<AaAbility>,
}

/// One AA as the game defines it, with the ranks seen so far.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AaAbility {
    pub id: i64,
    pub name: String,
    /// Bit n set for class n (1 warrior .. 16 berserker).
    pub classes: i64,
    pub max_rank: i64,
    #[serde(default)]
    pub r#type: i64,
    #[serde(default)]
    pub timer: i64,
    #[serde(default)]
    pub order: i64,
    #[serde(default)]
    pub activated: bool,
    #[serde(default)]
    pub ranks: Vec<AaRank>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AaRank {
    pub rank: i64,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub level: i64,
    #[serde(default)]
    pub cost: i64,
    #[serde(default)]
    pub total_cost: i64,
    /// Seconds; 0 for a passive.
    #[serde(default)]
    pub recast: i64,
    #[serde(default)]
    pub spell: i64,
    #[serde(default)]
    pub timer: i64,
    /// [[aa id, rank], ...]
    #[serde(default)]
    pub requires: Vec<Vec<i64>>,
    #[serde(default)]
    pub effects: Vec<serde_json::Value>,
    #[serde(default)]
    pub description: String,
    /// The rank's own name where it differs from the ability's: the "Item:"
    /// AAs come from the game one ability per rank, "Item: Form of Endurance
    /// III", and are merged into one; each rank keeps the name it had.
    #[serde(default)]
    pub name: String,
    /// Not sent by the game yet: filled in from the spell of the same name,
    /// for an "Item:" rank no character has reached.
    #[serde(default)]
    pub inferred: bool,
}

/// `collected-taskkills.json`, from tools/import-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskKillFile {
    #[serde(default)]
    pub kills: Vec<TaskKill>,
    #[serde(default)]
    pub spots: Vec<NpcSpawnSpot>,
    #[serde(default)]
    pub targets: Vec<StepNpc>,
    #[serde(default)]
    pub levels: Vec<NpcLevel>,
}

/// A level a creature was seen spawning at in one zone, and how often.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NpcLevel {
    pub npc: String,
    pub zone_short: String,
    pub level: i64,
    #[serde(default)]
    pub seen: u32,
    /// The zone's name as a player knows it, when the site has it; filled
    /// on read, not carried in the file.
    #[serde(default, skip_serializing)]
    pub zone: String,
}

/// "127–128", or "127" for one level: the range a creature's levels span.
pub fn level_range(levels: &[NpcLevel]) -> Option<String> {
    let lo = levels.iter().map(|l| l.level).min()?;
    let hi = levels.iter().map(|l| l.level).max()?;
    Some(if lo == hi { lo.to_string() } else { format!("{lo}\u{2013}{hi}") })
}

/// `collected-firstseen.json`, from tools/import-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirstSeenFile {
    #[serde(default)]
    pub items: Vec<FirstSeen>,
    #[serde(default)]
    pub recipes: Vec<FirstSeen>,
    #[serde(default)]
    pub quests: Vec<FirstSeen>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirstSeen {
    pub name: String,
    #[serde(default)]
    pub skill: String,
    pub first_seen: i64,
}

/// `collected-zonelinks.json`, from tools/import-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneLinkFile {
    #[serde(default)]
    pub points: Vec<ZonePoint>,
    #[serde(default)]
    pub doors: Vec<ZoneDoor>,
    #[serde(default)]
    pub teleports: Vec<ZoneTeleport>,
}

/// An NPC that sends you to another zone when asked, and the phrase it offers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneTeleport {
    pub zone_short: String,
    pub npc: String,
    pub to_zone: String,
    #[serde(default)]
    pub to_zone_short: String,
    #[serde(default)]
    pub phrase: String,
}

/// Where one of a zone's numbered zone points leads. `x, y, z` is where you
/// arrive in `to_zone`, in /loc order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZonePoint {
    pub zone_short: String,
    pub index: i64,
    pub to_zone: String,
    #[serde(default)]
    pub to_zone_short: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
}

/// A door, stone or switch that sends you through one of its zone's points.
/// Map coordinates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneDoor {
    pub zone_short: String,
    pub model: String,
    pub point: i64,
    pub to_zone: String,
    #[serde(default)]
    pub to_zone_short: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
}

/// An achievement an item counts toward, with all its steps.
#[derive(Debug, Clone, Serialize)]
pub struct ItemAchievement {
    pub name: String,
    pub description: String,
    pub points: i64,
    /// Its category path, e.g. ["Favors of Fortune", "Collections"].
    pub path: Vec<String>,
    pub steps: Vec<String>,
}

/// The NPC one quest step names.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StepNpc {
    pub quest: String,
    pub step: u32,
    pub npc: String,
}

/// A quest step a creature or NPC takes part in, for its own page.
#[derive(Debug, Clone, Serialize)]
pub struct NpcQuestStep {
    pub quest: String,
    pub step: u32,
    /// "kill": its kills count for the step; "named": the step names it.
    pub role: String,
    pub kills: u32,
}

/// One creature killed for one quest kill step, where it died (map coords).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskKill {
    pub quest: String,
    pub step: u32,
    #[serde(default)]
    pub target: String,
    pub npc: String,
    pub zone: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
    #[serde(default)]
    pub seen: u32,
}

/// Where a creature was seen standing (`seen`) or seen to spawn (`pop`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NpcSpawnSpot {
    pub npc: String,
    pub zone_short: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub seen: u32,
}

/// `collected-tasklocs.json`, from tools/import-collected.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskLocationFile {
    #[serde(default)]
    pub points: Vec<TaskLocation>,
}

/// One place one task step was done. `x`/`y` are map coordinates, as
/// markers are; `loc_text` gives the /loc a player types.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskLocation {
    pub quest: String,
    pub step: u32,
    #[serde(default)]
    pub text: String,
    pub zone: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
    /// `box`: where the character stood; `npc`: where the step's NPC stood.
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub seen: u32,
}

/// `assets/recipe-expansions.json`, from tools/import-recipe-expansions.py.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipeExpansionFile {
    #[serde(default)]
    pub recipes: Vec<RecipeExpansionRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipeExpansionRow {
    pub product: String,
    #[serde(default)]
    pub skill: String,
    pub expansion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreaturePage {
    pub name: String,
    pub kills: u64,
    /// Positions somebody walked to and wrote down, one per spawn point.
    pub spots: Vec<CreatureSpot>,
    pub places: Vec<CreaturePlace>,
    pub melee: Vec<MeleeRow>,
    pub drops: Vec<CreatureDrop>,
    /// What killing it does to standing, where the log could attribute it.
    pub faction: Vec<FactionRow>,
    /// What handing things to this creature is worth.
    pub turnins: Vec<TurnInRow>,
    /// Level and rarity, where somebody has considered it.
    pub considered: Option<ConsiderView>,
    /// Every difficulty tier this creature has been looted at.
    pub difficulties: Vec<u8>,
    /// Which tier the loot below is narrowed to, if any.
    pub difficulty: Option<u8>,
}

/// One place a creature was seen standing, in EQ map coordinates.
///
/// One row per spawn point, not per sighting: a zone holds several spawns
/// sharing a name, and they are separate positions rather than repeat
/// readings of one.
#[derive(Debug, Clone, Serialize)]
pub struct CreatureSpot {
    pub zone: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConsiderView {
    pub levels: Vec<crate::bundle::ConsiderLevel>,
    pub rare: bool,
    pub considers: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreaturePlace {
    pub zone: String,
    pub mode: String,
    pub difficulty: u8,
    pub kills: u64,
    pub deaths_to_it: u64,
    pub health_samples: u64,
    pub health_min: u64,
    pub health_max: u64,
    /// Present only when a single contributor supplied the samples.
    pub health_median: Option<u64>,
    pub max_hit: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub contributors: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MeleeRow {
    pub character: String,
    pub level: u32,
    pub stance: String,
    pub swings: u64,
    pub hits: u64,
    pub misses: u64,
    pub avoided: u64,
    pub damage: u64,
    pub max_hit: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatureDrop {
    /// The base item. Grades of it are in `grades`.
    pub item: String,
    pub zones: Vec<String>,
    pub looted: u64,
    pub quantity: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub contributors: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sections {
    pub servers: i64,
    pub expansions: i64,
    pub items: i64,
    pub creatures: i64,
    pub zones: i64,
    pub recipes: i64,
    pub quests: i64,
    pub aa: i64,
    pub achievements: i64,
    pub factions: i64,
    pub spells: i64,
    /// Patches compared. Not bundle data and not a catalogue: a patch is
    /// something the game did, established by diffing two copies of the
    /// client's own files.
    pub patches: i64,
    /// Event calendar entries.
    pub events: i64,
}

/// Every section key the site gates on, which is every key
/// `hide_unreleased` asks about. Kept beside it so the two are read together;
/// a key here that is not there gates nothing, and one there that is not here
/// is missing from the startup summary.
pub const SECTION_KEYS: [&str; 12] = [
    "achievements", "aa", "events", "expansions", "factions", "items", "patches",
    "quests", "servers", "skills", "spells", "zones",
];

impl Sections {
    /// Zero the count of any section the caller says is not released.
    ///
    /// Done by emptying the count rather than by a second flag, so everything
    /// downstream keeps asking the one question it already asks — "has this
    /// section anything in it" — and a locked section is indistinguishable
    /// from an empty one. There is no second code path to forget.
    pub fn hide_unreleased(&mut self, open: impl Fn(&str) -> bool) {
        for (key, count) in [
            ("servers", &mut self.servers),
            ("expansions", &mut self.expansions),
            ("items", &mut self.items),
            ("zones", &mut self.zones),
            // Creatures have no section of their own — a creature page is
            // reached through a zone and is gated on "zones" — but the count
            // is displayed, so leaving it out of this list let it through on
            // the front page and the game page while every link it described
            // was a 404.
            ("zones", &mut self.creatures),
            ("skills", &mut self.recipes),
            ("quests", &mut self.quests),
            ("spells", &mut self.spells),
            ("aa", &mut self.aa),
            ("achievements", &mut self.achievements),
            ("factions", &mut self.factions),
            ("patches", &mut self.patches),
            ("events", &mut self.events),
        ] {
            if !open(key) {
                *count = 0;
            }
        }
    }

    /// Whether the search box has anything to search.
    ///
    /// Search reads items, creatures and zones and nothing else — not spells.
    /// With all three held back it returns pages of names that every link
    /// leads off a cliff, so the box is not offered.
    pub fn searchable(&self) -> bool {
        self.items > 0 || self.creatures > 0 || self.zones > 0
    }

    /// Whether a section, named by its URL segment, has anything in it.
    ///
    /// `""` is the game's own front page, which always exists.
    pub fn has(&self, section: &str) -> bool {
        match section {
            "" => true,
            // Only where there is a choice to explain. EverQuest Legends has
            // one server, and a page listing it would say nothing.
            "servers" => self.servers > 1,
            "expansions" => self.expansions > 0,
            "zones" => self.zones > 0,
            "skills" => self.recipes > 0,
            "quests" => self.quests > 0,
            "aa" => self.aa > 0,
            "achievements" => self.achievements > 0,
            "factions" => self.factions > 0,
            "spells" => self.spells > 0,
            "patches" => self.patches > 0,
            "events" => self.events > 0,
            "items" => self.items > 0,
            // Creatures have detail pages but no list of their own; they are
            // reached from a zone, or by search, which is always available.
            "search" => true,
            _ => false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items == 0
            && self.creatures == 0
            && self.zones == 0
            && self.recipes == 0
            && self.quests == 0
            && self.aa == 0
            && self.achievements == 0
            && self.factions == 0
            // Spells were left out while every game had some and the answer
            // could not turn on them. Holding everything else back made a
            // game of 71,000 spells report itself as empty.
            && self.spells == 0
    }
}


/// A recipe reconstructed from combines, as the site shows it.
#[derive(Debug, Clone, Serialize)]
pub struct ObservedView {
    pub product: String,
    pub skill: String,
    /// "observed" if the components were seen in the log, "recipe" if the
    /// figure came from the book because the log never revealed any.
    pub basis: String,
    pub combines: u64,
    /// How many of those combines revealed their inputs — the denominator
    /// behind every per-combine figure, and the honest measure of how much
    /// this recipe rests on.
    pub costed: u64,
    pub successes: u64,
    pub failures: u64,
    pub components: Vec<ObservedComponentView>,
    pub unpriced: Vec<String>,
    pub contributors: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObservedComponentView {
    pub item: String,
    pub per_combine: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AaSummary {
    pub name: String,
    pub key: String,
    pub category: String,
    /// The expansion it arrived in, where the AA window said so.
    pub expansion: String,
    /// Every class that can buy it; empty for General, Archetype and Special.
    pub classes: Vec<String>,
    pub ranks: u32,
    pub costs: Vec<Option<u32>>,
    pub description: String,
    /// How many observation rows back this ability. Zero means the catalogue
    /// lists it and nobody on file has bought it.
    pub observed_rows: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AaPage {
    pub name: String,
    pub category: String,
    pub expansion: String,
    pub classes: Vec<String>,
    pub ranks: u32,
    pub description: String,
    pub requirements: String,
    pub rows: Vec<crate::aa::RankRow>,
    /// False for an ability seen in play that the catalogue does not list.
    pub in_catalogue: bool,
    /// The game's own id, where a client dump supplied one.
    pub ability_id: Option<u32>,
    /// What each rank does, in the client's words, in rank order.
    pub rank_descriptions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemList {
    pub rows: Vec<ItemListRow>,
    /// Matching items before paging, so the page can say what it is showing
    /// a slice of.
    pub total: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemListRow {
    pub name: String,
    pub looted: u64,
    /// Distinct creatures seen dropping it.
    pub creatures: i64,
    pub vendors: i64,
    pub recipes: i64,
    /// The catalogue's icon number, or zero where it knows none.
    pub icon: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FactionSummary {
    pub name: String,
    /// From the client's table. Zero for a faction known only from a log.
    #[serde(default)]
    pub id: i64,
    /// Which expansion's faction window it sits in.
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub floor: i64,
    #[serde(default)]
    pub ceiling: i64,
    /// How many races, classes and deities start with standing already
    /// adjusted, from the client's own table.
    #[serde(default)]
    pub affects: i64,
    /// Whether the client's own table lists it. False for one seen in a log
    /// and absent from the catalogue, which is worth showing rather than
    /// hiding: it means the catalogue is incomplete or the name differs.
    #[serde(default)]
    pub in_catalogue: bool,
    pub creatures: i64,
    pub kills: u64,
    /// Distinct items handed over for it. A faction can have these and no
    /// creatures at all — some are moved only by trading.
    pub items: i64,
    /// Creatures whose death raises it, and whose lowers it. A creature can
    /// be in neither if every amount recorded was zero, and in principle in
    /// both if the amount varies in sign.
    pub raises: i64,
    pub lowers: i64,
}

/// What the client's own table says about a faction, which is true whether
/// or not anybody has played.
///
/// The observed half -- which creatures move it, which turn-ins raise it --
/// is gathered separately and is often empty. That asymmetry is the point of
/// this type existing: 619 of the 624 factions the client names have never
/// been seen to move, and they still have a floor, a ceiling, a window to sit
/// in and a starting standing for every race, class and deity.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FactionFacts {
    pub id: i64,
    pub name: String,
    /// How low and how high standing with it can go.
    pub floor: i64,
    pub ceiling: i64,
    /// Which expansion's faction window it sits in.
    pub category: String,
    /// Where standing starts, for whoever it starts differently for. Split
    /// three ways because a reader is one race, one class and one deity, and
    /// wants to find each without reading the other two.
    ///
    /// A modifier of zero is left out of all three: "your standing is not
    /// adjusted" is the default and listing it for every race that does not
    /// care would bury the ones that do.
    pub by_race: Vec<FactionEdge>,
    pub by_class: Vec<FactionEdge>,
    pub by_deity: Vec<FactionEdge>,
}

/// One race, class or deity, and what it does to a starting standing.
#[derive(Debug, Clone, Serialize)]
pub struct FactionEdge {
    /// The client's id for the race, class or deity.
    pub id: i64,
    /// Empty only if the client's string table names an id it does not carry.
    pub name: String,
    /// "race", "class", "deity", or empty for an id in none of the three
    /// ranges -- which no shipped row currently is.
    pub kind: String,
    pub adjust: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FactionRow {
    pub creature: String,
    /// Where these kills happened.
    pub zone: String,
    pub faction: String,
    pub adjustments: Vec<crate::bundle::FactionAmount>,
    /// Attributed kills. A floor: bursts the log could not tie to a death
    /// were dropped rather than guessed at.
    pub kills: u64,
}

impl FactionRow {
    /// The largest adjustment by magnitude, for sorting and for the one-line
    /// summary. Where a hit varies, the page shows every value.
    pub fn peak(&self) -> i64 {
        self.adjustments
            .iter()
            .map(|a| a.amount)
            .max_by_key(|a| a.abs())
            .unwrap_or(0)
    }

    pub fn varies(&self) -> bool {
        self.adjustments.len() > 1
    }
}

/// How a spell list is ordered.
///
/// Level is the one people actually want — "what can my Druid learn next" is
/// a question about level, not about the alphabet — but it needs care. A
/// spell has a level *per class*, so ordering by level only means one thing
/// once a class is chosen. Without one, the earliest level any class can cast
/// it is the closest honest answer, and the page says which it is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpellSort {
    Name,
    /// Reverse alphabetical. Not the same thing as high level first, which is
    /// what somebody reaching for it usually wants: Z-A opens on Zuriki at 67
    /// and Zumaik at 55, because it is sorting the alphabet, not the game.
    NameDesc,
    Level,
    /// Highest first, which is where the current content is.
    #[default]
    LevelDesc,
    Mana,
    /// Longest first: the answer to "what is worth recasting".
    Duration,
    /// Slowest first, which is the interesting end.
    CastTime,
}

/// Shorter than this and the trigram index has nothing to look up.
///
/// FTS5's trigram tokenizer indexes three-character runs, so a one or two
/// character needle cannot be answered from it at all — not slowly, but
/// wrongly, returning nothing. Those fall back to the scan.
const TRIGRAM_MIN: usize = 3;

/// The lowest value in the class-level column that is not a real level.
///
/// Player levels stop at 130 and the data then jumps straight to 250 and 254 —
/// 630 rows at 250, all "Dichotomic Shielding Trigger" and its like, and
/// 25,554 at 254, the abilities a class has without ever learning them at a
/// level: AA-granted spells, disciplines, the NPC-only copies. 255 never
/// arrives, being dropped at import as "this class cannot cast it".
///
/// They are levels the way 0 is a level, so highest-first treats them the way
/// lowest-first already treats 0, and sorts them last. Without this, "highest
/// level first" opens on 10,216 spells nobody reaches before the first real
/// level-130 line.

impl SpellSort {
    /// Read a sort back from a query string, falling back to the default
    /// rather than erroring — a bad `sort=` in a URL should give a page.
    pub fn parse(s: &str) -> SpellSort {
        match s {
            "name" => SpellSort::Name,
            "name-desc" => SpellSort::NameDesc,
            "level" => SpellSort::Level,
            "mana" => SpellSort::Mana,
            "duration" => SpellSort::Duration,
            "cast" => SpellSort::CastTime,
            _ => SpellSort::LevelDesc,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SpellSort::Name => "name",
            SpellSort::NameDesc => "name-desc",
            SpellSort::Level => "level",
            SpellSort::LevelDesc => "level-desc",
            SpellSort::Mana => "mana",
            SpellSort::Duration => "duration",
            SpellSort::CastTime => "cast",
        }
    }

    /// The ORDER BY, always ending in the name so that ties are stable and
    /// paging cannot show the same spell twice.
    ///
    /// `by_class` says whether the query joined `spell_classes`, in which case
    /// that class's own level is available and is the right one to sort on.
    fn sql(self, by_class: bool) -> &'static str {
        match self {
            SpellSort::Name => "s.name, s.id",
            SpellSort::NameDesc => "s.name DESC, s.id",
            SpellSort::Level if by_class => "c.level, s.name, s.id",
            SpellSort::LevelDesc if by_class => concat!(
                "CASE WHEN c.level = 0 OR c.level >= ", not_a_level!(),
                " THEN 1 ELSE 0 END, c.level DESC, s.name, s.id"
            ),
            SpellSort::LevelDesc => concat!(
                "CASE WHEN s.min_level = 0 OR s.min_level >= ", not_a_level!(),
                " THEN 1 ELSE 0 END, s.min_level DESC, s.name, s.id"
            ),
            // Without a class, `min_level` is the earliest anybody can cast
            // it. Spells nobody can cast have 0 and would otherwise lead the
            // page, so they sort last.
            SpellSort::Level => {
                "CASE WHEN s.min_level = 0 THEN 1 ELSE 0 END, s.min_level, s.name, s.id"
            }
            SpellSort::Mana => "s.mana, s.name, s.id",
            SpellSort::Duration => "s.duration_ticks DESC, s.name, s.id",
            SpellSort::CastTime => "s.cast_ms DESC, s.name, s.id",
        }
    }
}

/// The file `tools/import-spells.py` writes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpellFile {
    /// Which game the file describes. Checked against this site's own on
    /// load and never stored: there is one game here, so all this can do is
    /// say whether the file belongs. See `check_game_tag`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub spells: Vec<SpellRecord>,
}

/// One spell as the game's own file records it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpellRecord {
    pub id: u32,
    pub name: String,
    /// Which progression it belongs to, or empty. The client numbers these
    /// the same across both games.
    ///
    /// Not what the site groups ranks by; see `upgrade_of`. 398 of this
    /// column's values are small numbers that group nothing — line 83 holds
    /// 2,083 spells including Knee Strike, Rampage and Shield of Songs.
    #[serde(default)]
    pub line: String,
    /// The group of ranks this belongs to: Knee Strike I through XVII share
    /// one. A group id and not a spell id, though 1,085 of the 8,352 groups
    /// are led by a number that is also their first rank's — group 9519 is
    /// the ranks of Pyre of the Forsaken while spell 9519 is Pelzia's Gift.
    #[serde(default)]
    pub upgrade_of: i64,
    /// The spell cast back on the caster, or zero. `*%R` in a description.
    #[serde(default)]
    pub recourse: i64,
    /// Hate the spell adds, which a sentence quotes as `%H`.
    #[serde(default)]
    pub hate: i64,
    /// How many hits it lasts, quoted as `%L`.
    #[serde(default)]
    pub hit_number: i64,
    /// How many it can strike, quoted as `%T`.
    #[serde(default)]
    pub max_targets: i64,
    /// Endurance it costs. A discipline spends this instead of mana.
    #[serde(default)]
    pub endurance: i64,
    /// 1 for a discipline, 2 for the activated abilities beside them, 0 for
    /// a spell. The client's number: what separates 1 from 2 is unestablished.
    #[serde(default)]
    pub discipline: i64,
    /// A second hate number, quoted as `%M`.
    #[serde(default)]
    pub bonus_hate: i64,
    /// How long an area effect has to find targets, in milliseconds.
    #[serde(default)]
    pub aoe_duration: i64,
    /// The expansion that owns it, by name, or empty.
    #[serde(default)]
    pub expansion: String,
    /// That expansion's place in the release order, or zero.
    #[serde(default)]
    pub expansion_order: i64,
    /// How the client's own spell browser groups it -- "Direct Damage",
    /// "Heals", "Transport" -- and the finer group under that: "Magic",
    /// "Armor Class", "Odus". Names by the time they arrive; the file holds
    /// numbers into dbstr_us.txt type 5 and the importer resolves them.
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub subcategory: String,
    /// Which shared reuse timer it is on, or 0. Groups rather than
    /// identifies: 8,393 spells sit on 24 timers, and timer 7 is the rains.
    #[serde(default)]
    pub timer_id: i64,
    /// Where it sends you, as the client's shortname for the zone, or empty.
    /// Only ever set for a spell the client files under Transport, because
    /// the column holds a pet's name for a pet spell -- see
    /// `teleport_zone_of` in tools/import-spells.py.
    #[serde(default)]
    pub teleport_zone: String,
    /// Class to the level it becomes available. A class that cannot cast the
    /// spell is absent rather than present with a sentinel.
    #[serde(default)]
    pub classes: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub mana: i64,
    #[serde(default)]
    pub range: i64,
    #[serde(default)]
    pub aoe_range: i64,
    #[serde(default)]
    pub cast_ms: i64,
    #[serde(default)]
    pub recovery_ms: i64,
    #[serde(default)]
    pub recast_ms: i64,
    #[serde(default)]
    pub duration_formula: i64,
    #[serde(default)]
    pub duration_ticks: i64,
    #[serde(default)]
    pub resist: i64,
    #[serde(default)]
    pub target: i64,
    #[serde(default)]
    pub skill: i64,
    #[serde(default)]
    pub icon: u32,
    #[serde(default)]
    pub gem_icon: u32,
    #[serde(default)]
    pub effects: Vec<crate::spells::Effect>,
    #[serde(default)]
    pub reagents: Vec<Reagent>,
    #[serde(default)]
    pub description: String,
    /// What the client prints when it is cast, lands and fades. The only
    /// part of a spell record a log ever shows.
    #[serde(default)]
    pub messages: std::collections::BTreeMap<String, String>,
}

/// An item a cast needs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reagent {
    pub item_id: u32,
    #[serde(default = "one")]
    pub count: u32,
    /// Whether casting uses it up. A focus item is required but handed back,
    /// the same distinction a tradeskill tool has.
    #[serde(default)]
    pub consumed: bool,
}

fn one() -> u32 {
    1
}

/// A spell in a list.
#[derive(Debug, Clone, Serialize)]
pub struct SpellRow {
    pub id: u32,
    pub name: String,
    pub mana: i64,
    pub icon: u32,
    pub duration_formula: i64,
    pub duration_ticks: i64,
    pub resist: i64,
    pub target: i64,
    pub skill: i64,
    /// The earliest level anybody can cast it, 0 if nobody can.
    pub min_level: i64,
    pub class_count: usize,
    pub description: String,
    pub effects: Vec<crate::spells::Effect>,
}

/// The numbers a spell page's sentences quote, gathered from the row.
pub fn quoted(p: &SpellPage) -> crate::spells::Quoted {
    crate::spells::Quoted {
        recourse: p.recourse,
        hate: p.hate,
        bonus_hate: p.bonus_hate,
        aoe_duration: p.aoe_duration,
        hit_number: p.hit_number,
        max_targets: p.max_targets,
        skill: p.skill,
        aoe_range: p.aoe_range,
    }
}

/// Everything about one spell.
#[derive(Debug, Clone, Serialize)]
pub struct SpellPage {
    pub id: u32,
    pub name: String,
    /// The progression this belongs to, and its members in level order.
    /// Empty for a spell the client puts in no line.
    ///
    /// Carried but not used to group: see `upgrade_of`, which is what the
    /// spell line on the page is built from.
    #[serde(default)]
    pub line: String,
    /// The rank group. Zero for a spell in none.
    #[serde(default)]
    pub upgrade_of: i64,
    /// Spells this one's description names with `*<id>` or `*%R`.
    #[serde(skip)]
    pub refs: Vec<crate::spells::SpellRef>,
    /// Items, factions and spell lines the description names with `{tag}id`.
    #[serde(skip)]
    pub named: Vec<crate::spells::Named>,
    /// The spell cast back on the caster, or zero. `*%R` in a description.
    #[serde(default)]
    pub recourse: i64,
    /// Hate the spell adds, which a sentence quotes as `%H`.
    #[serde(default)]
    pub hate: i64,
    /// How many hits it lasts, quoted as `%L`.
    #[serde(default)]
    pub hit_number: i64,
    /// How many it can strike, quoted as `%T`.
    #[serde(default)]
    pub max_targets: i64,
    /// Endurance it costs. A discipline spends this instead of mana.
    #[serde(default)]
    pub endurance: i64,
    /// 1 for a discipline, 2 for the activated abilities beside them, 0 for
    /// a spell. The client's number: what separates 1 from 2 is unestablished.
    #[serde(default)]
    pub discipline: i64,
    /// A second hate number, quoted as `%M`.
    #[serde(default)]
    pub bonus_hate: i64,
    /// How long an area effect has to find targets, in milliseconds.
    #[serde(default)]
    pub aoe_duration: i64,

    #[serde(default)]
    pub expansion: String,
    #[serde(default)]
    pub line_members: Vec<(u32, String, i64)>,
    /// Items carrying this spell as an effect, and how — worn, click, proc.
    /// Only ones eqdb has met; see `items_with_effect`.
    #[serde(default)]
    pub on_items: Vec<(String, String)>,
    /// How many there are in all, which can exceed what is listed.
    #[serde(default)]
    pub on_items_total: i64,
    pub mana: i64,
    pub range: i64,
    pub aoe_range: i64,
    /// How the client's own browser groups it, and the finer group under
    /// that: "Direct Damage" / "Magic", "Transport" / "Odus".
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub subcategory: String,
    /// Which shared reuse timer it is on, or 0. Groups rather than
    /// identifies: 8,393 spells sit on 24 of them.
    #[serde(default)]
    pub timer_id: i64,
    /// Where it sends you, as the client's shortname for the zone. Empty
    /// unless the client files it under Transport, because the column holds
    /// a pet's name for a pet spell.
    #[serde(default)]
    pub teleport_zone: String,
    pub cast_ms: i64,
    pub recovery_ms: i64,
    pub recast_ms: i64,
    pub duration_formula: i64,
    pub duration_ticks: i64,
    pub resist: i64,
    pub target: i64,
    pub skill: i64,
    pub icon: u32,
    pub gem_icon: u32,
    pub description: String,
    pub effects: Vec<crate::spells::Effect>,
    pub reagents: Vec<Reagent>,
    pub messages: std::collections::BTreeMap<String, String>,
    pub classes: Vec<(String, i64)>,
    /// Items that grant the spell: scrolls that scribe it, gear that casts it.
    pub items: SpellItems,
    /// Item names for `reagents`, where an inventory dump has taught eqdb the
    /// id. `None` where it has not, and the page shows the bare number.
    pub reagent_names: Vec<Option<String>>,
}

/// Everything on file that grants one spell.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SpellItems {
    /// Items whose name is the spell's with a word in front. Inferred from
    /// the name and nothing else.
    pub scrolls: Vec<String>,
    /// Items whose tooltip names the spell as an effect.
    pub effects: Vec<SpellItem>,
}

impl SpellItems {
    pub fn is_empty(&self) -> bool {
        self.scrolls.is_empty() && self.effects.is_empty()
    }
}

/// An item that casts a spell, seen from the spell's side.
#[derive(Debug, Clone, Serialize)]
pub struct SpellItem {
    pub item: String,
    /// proc, click, charge, worn or focus.
    pub kind: String,
    pub detail: String,
}

/// A spell an item casts, seen from the item's side.
#[derive(Debug, Clone, Serialize)]
pub struct ItemSpell {
    pub kind: String,
    /// The tooltip's own wording.
    pub spell: String,
    pub detail: String,
    /// Set only where that wording names a spell the database holds.
    pub spell_id: Option<u32>,
    /// The upgrade rank the tooltip's wording carried, where it carried one.
    /// The spell it links to is the base; this says which copy was seen.
    pub rank: Option<u8>,
}

/// One achievement, with whatever is known about it.
#[derive(Debug, Clone, Serialize)]
pub struct AchievementView {
    pub name: String,
    /// Empty for one known only from the log line that announced it.
    pub category: String,
    pub requirements: Vec<String>,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub points: i64,
    /// The category and everything above it, outermost first.
    #[serde(default)]
    pub path: Vec<String>,
    /// True where the client's own table lists it.
    #[serde(default)]
    pub in_catalogue: bool,
}

/// What one item handed to one NPC does to one faction.
#[derive(Debug, Clone, Serialize)]
pub struct TurnInRow {
    pub npc: String,
    pub item: String,
    pub faction: String,
    pub adjustments: Vec<crate::bundle::FactionAmount>,
    /// How many of the item crossed, over how many gestures.
    pub offered: u64,
    pub handins: u64,
}

impl TurnInRow {
    /// The largest adjustment by magnitude. **This is the answer to "what is
    /// this item worth"** — unlike the totals below it, it does not depend on
    /// how much anybody happened to hand in.
    pub fn peak(&self) -> i64 {
        self.adjustments
            .iter()
            .map(|a| a.amount)
            .max_by_key(|a| a.abs())
            .unwrap_or(0)
    }

    pub fn varies(&self) -> bool {
        self.adjustments.len() > 1
    }

    /// How many adjustments were seen at all.
    ///
    /// A floor, and often well short of the number of items: the client
    /// collapses repeated acknowledgements, so four hundred Metal Bits
    /// produced sixty of these. Shown as evidence of how well attested the
    /// amount is, never divided into `offered` to make a per-item rate — that
    /// quotient would be a statement about the client's message throttling.
    pub fn times(&self) -> u64 {
        self.adjustments.iter().map(|a| a.times).sum()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EffectLine {
    pub text: String,
    /// The slotted augment this effect came from, when one of them lists the
    /// same effect on its own page. `None` means it is the item's own, or
    /// that nothing on file can say otherwise.
    pub from: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AugmentView {
    pub slot: String,
    pub item: String,
    /// Whether the item the augment is made from has a page here.
    pub known: bool,
}

/// One tooltip reading, as the site shows it.
#[derive(Debug, Clone, Serialize)]
pub struct ItemFactsView {
    pub item: String,
    pub source: String,
    pub evidence: String,
    /// Where the tooltip was read. Shown because an item's flags are not
    /// universal — the same weapon is No Trade on a standard server and
    /// tradeable on Firiona Vie — so a reading without its server is a claim
    /// about the game that the game does not make.
    pub server: String,
    pub ruleset: String,
    pub flags: Vec<String>,
    pub classes: Vec<String>,
    pub races: Vec<String>,
    pub slot: String,
    pub size: String,
    pub weight: Option<f64>,
    pub skill: String,
    pub base_dmg: Option<u32>,
    pub delay: Option<u32>,
    pub dmg_bon: Option<u32>,
    pub ratio: Option<f64>,
    pub stats: Vec<(String, i64, Option<i64>)>,
    /// Each effect with, where it can be established, the augment that grants
    /// it rather than the item itself.
    pub effects: Vec<EffectLine>,
    pub augments: Vec<AugmentView>,
    pub note: String,
    pub lore: String,
    pub value_copper: Option<u64>,
    pub contributor: String,
    /// Whether the client's "Unmodified" box was ticked for this reading.
    /// `None` where nobody recorded it, which is not the same as `false`.
    pub unmodified: Option<bool>,
}

/// A quest as the site shows it.
///
/// Deliberately without the parser's `status`: whether a given player has
/// finished a quest is their progress, not a fact about the game.
#[derive(Debug, Clone, Serialize)]
pub struct QuestView {
    pub name: String,
    pub giver: String,
    pub zone: String,
    pub classes: Vec<String>,
    pub start: String,
    pub steps: Vec<String>,
    pub items: Vec<String>,
    pub reward: String,
    pub notes: String,
    pub dialogue: Vec<crate::bundle::QuestLine>,
    /// "manual", "task" or "sky" — a hand-written walkthrough is a different
    /// kind of claim from one the client announced, and the page says which.
    pub source: String,
    /// The achievement this completes, as claimed, and only when the client's
    /// own table actually has one by that name. An unmatched claim is carried
    /// as empty rather than shown, so a typo reads as no link instead of a
    /// link to nothing.
    pub achievement: String,
    /// What that achievement is worth, where it was matched.
    pub achievement_points: i64,
    pub updated: i64,
    pub contributors: u64,
    /// Whether the game tracks this as a task.
    pub task: bool,
    pub weekly: bool,
    /// Which expansion it belongs to: named by the quest where its source
    /// knew, otherwise the earliest its zone is listed under. Empty when
    /// neither says.
    pub expansion: String,
    /// That expansion's place in release order, 0 when there is none.
    pub expansion_order: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneSummary {
    pub name: String,
    /// Zero means no creature profile mentions this zone, not that it is
    /// empty — see [`Store::zones`].
    pub creatures: i64,
    pub kills: i64,
    pub items: i64,
}

/// A merchant in a zone and everything somebody has seen them sell there.
#[derive(Debug, Clone, Serialize)]
pub struct ZoneMerchant {
    pub name: String,
    pub items: Vec<ZoneMerchantItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneMerchantItem {
    pub item: String,
    /// The lowest price on file, in copper.
    pub unit_copper: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZonePage {
    pub name: String,
    pub creatures: Vec<ZoneCreature>,
    pub drops: Vec<ZoneLoot>,
    pub merchants: Vec<ZoneMerchant>,
    /// Quests whose giver stands in this zone.
    pub quests: Vec<QuestView>,
    /// The archive this zone's map is drawn from, when somebody has walked it.
    pub zone_short: Option<String>,
    /// Things somebody stood next to and wrote down the position of.
    pub markers: Vec<ZoneMarkerView>,
    /// How many task step locations were recorded here.
    pub task_points: usize,
}

/// An expansion in a list.
#[derive(Debug, Clone, Serialize)]
pub struct ExpansionView {
    pub name: String,
    pub sort_order: i64,
    pub zones: u64,
    /// How many of those zones anything here has been seen in. The gap is the
    /// point: a catalogue of 63 Classic zones next to the handful somebody has
    /// actually played says plainly how much of the game is still unwritten.
    pub zones_known: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExpansionPage {
    pub name: String,
    pub zones: Vec<ExpansionZoneView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExpansionZoneView {
    pub zone: String,
    /// Whether eqdb has a zone page worth linking to.
    pub known: bool,
}

/// A server as the picker needs it.
#[derive(Debug, Clone, Serialize)]
pub struct ServerView {
    pub server: String,
    pub display: String,
    pub ruleset: String,
    pub ruleset_display: String,
    /// The client's own label for the server's rules.
    #[serde(default)]
    pub client_ruleset: String,
    #[serde(default)]
    pub expansion: String,
    #[serde(default)]
    pub true_box: bool,
    #[serde(default)]
    pub all_access: bool,
    #[serde(default)]
    pub free_trade: bool,
    /// Whether anything has actually been observed here.
    #[serde(default)]
    pub observed: bool,
    /// Whether this ruleset shuffles loot tables. The site says so out loud:
    /// a drop recorded here is evidence about these rules and nowhere else.
    pub random_loot: bool,
    /// Whether this is the server the reader currently has chosen. Set by the
    /// web layer rather than the query, because it is a fact about the request
    /// and not about the database.
    #[serde(default)]
    pub on: bool,
}

/// One marker as a page wants it: where it is, and whether it goes anywhere.
#[derive(Debug, Clone, Serialize)]
pub struct ZoneMarkerView {
    pub name: String,
    /// EQ map coordinates, which is also what the exported SVG's viewBox is
    /// in — so drawing this needs no projection, only `cy = -y`.
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub kind: String,
    /// The name to link to, when eqdb holds a creature page for it.
    pub page: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneCreature {
    pub name: String,
    /// Summed over every difficulty the creature was met at here.
    pub kills: u64,
    pub deaths_to_it: u64,
    pub health_min: u64,
    pub health_max: u64,
    pub max_hit: u64,
    /// The same creature per mode and tier. More than one entry means the
    /// zone is played at several difficulties, not that there are several
    /// creatures.
    pub tiers: Vec<ZoneCreatureTier>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneCreatureTier {
    pub mode: String,
    pub difficulty: u8,
    pub kills: u64,
    pub deaths_to_it: u64,
    pub health_min: u64,
    pub health_max: u64,
    pub max_hit: u64,
}

/// One item looted in a zone, with every creature there seen to drop it.
///
/// The totals are the sum over `sources`, so the summary and the detail can
/// never disagree.
#[derive(Debug, Clone, Serialize)]
pub struct ZoneLoot {
    pub item: String,
    pub looted: u64,
    pub quantity: u64,
    pub last_seen: i64,
    pub sources: Vec<ZoneLootSource>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneLootSource {
    pub npc: String,
    pub looted: u64,
    pub quantity: u64,
    pub last_seen: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{DropRow, KillRow};

    fn bundle_with(contributor: &str, looted: u64, kills: u64) -> Bundle {
        let mut b = Bundle::new(contributor, 1_000);
        b.drops.push(DropRow {
            server: "freeport".into(),
            ruleset: "legends".into(),
            item: "Rusty Dagger".into(),
            npc: "a decaying skeleton".into(),
            zones: vec!["Befallen".into()],
            looted,
            quantity: looted,
            first_seen: 1,
            last_seen: 2,
        });
        b.kills.push(KillRow {
            npc: "a decaying skeleton".into(),
            kills,
        });
        b
    }

    #[test]
    fn reingest_replaces_rather_than_doubles() {
        let mut s = Store::in_memory().unwrap();
        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();
        s.ingest(&bundle_with("hammackj", 5, 60), "b2", 20).unwrap();

        let page = s.item("rusty dagger", None).unwrap().unwrap();
        assert_eq!(page.sources.len(), 1);
        // The second bundle supersedes the first; 3 + 5 would be the bug.
        assert_eq!(page.sources[0].looted, 5);
        assert_eq!(page.sources[0].kills, 60);
    }

    /// Forgetting a contributor leaves nothing of theirs behind -- not the
    /// rows, and not the ledger entry saying the rows were ever here.
    ///
    /// The other contributor is the point: `forget` takes a name, not a
    /// database, and a bug that cleared the tables outright would pass a
    /// test with only one contributor in it.
    #[test]
    fn forgetting_a_contributor_leaves_nothing_of_theirs() {
        let mut s = Store::in_memory().unwrap();
        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();
        s.ingest(&bundle_with("sk-prototype", 5, 60), "b2", 20).unwrap();
        let before = s.item("rusty dagger", None).unwrap().unwrap();
        assert_eq!(before.sources[0].contributors, 2);
        assert_eq!(before.sources[0].looted, 8, "3 + 5 while both are here");
        assert_eq!(s.contributors().unwrap().len(), 2);

        let gone = s.forget("sk-prototype").unwrap();
        assert!(gone > 0, "should have removed something");

        let page = s.item("rusty dagger", None).unwrap().unwrap();
        assert_eq!(page.sources[0].contributors, 1, "only the other one is left");
        assert_eq!(page.sources[0].looted, 3, "and their 5 went with them");
        let who = s.contributors().unwrap();
        assert_eq!(who.len(), 1, "and the ledger no longer names them either");
        assert_eq!(who[0].contributor, "hammackj");

        // The item is still listed, because someone still asserts it -- and
        // the card still agrees with the page.
        let list = s.items("", "", 100, 0).unwrap();
        assert_eq!(list.total, 1);
        assert_eq!(list.rows[0].looted, 3);
        assert_eq!(s.sections().unwrap().items, list.total);
    }

    /// Forgetting a name nobody uses is an error rather than a quiet no-op.
    /// The only reason to run this is to remove something, so "removed 0
    /// rows" is a typo being reported as success.
    #[test]
    fn forgetting_requires_a_name() {
        let mut s = Store::in_memory().unwrap();
        assert!(s.forget("   ").is_err());
    }

    #[test]
    fn separate_contributors_add_up() {
        let mut s = Store::in_memory().unwrap();
        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();
        s.ingest(&bundle_with("someone-else", 5, 60), "b2", 20).unwrap();

        let page = s.item("Rusty Dagger", None).unwrap().unwrap();
        assert_eq!(page.sources[0].looted, 8);
        assert_eq!(page.sources[0].kills, 100);
        assert_eq!(page.sources[0].contributors, 2);
    }

    /// The item key folds case and whitespace and nothing else.
    ///
    /// It used to strip a trailing grade too — this test was
    /// `grades_split_off_the_base_item` and pinned that `Fine Steel Dagger +2`
    /// keyed to the same item as `Fine Steel Dagger`. EverQuest has no grades,
    /// so a `+2` in a name is part of the name, and what is left is the
    /// normalisation that made two spellings of one item agree.
    #[test]
    fn the_item_key_folds_case_and_space_only() {
        assert_eq!(base_key("Fine Steel Dagger"), "fine steel dagger");
        assert_eq!(base_key("  FINE Steel Dagger  "), "fine steel dagger");
        // No longer folded together, and correctly so: nothing in this game
        // makes these one item.
        assert_ne!(base_key("Fine Steel Dagger +2"), base_key("Fine Steel Dagger"));
        // And a name that merely contains a plus is untouched either way.
        assert_eq!(base_key("Mystery Box +11"), "mystery box +11");
    }

    #[test]
    fn an_unknown_component_list_is_not_an_empty_one() {
        use norrlog_core::game::Game;
        let mut unknown = Recipe {
            product: "Bandage".into(),
            skill: "Tailoring".into(),
            game: Game::EverQuest,
            yields: None,
            trivial: None,
            containers: vec![],
            components: None,
            notes: vec![],
        };
        let empty = Recipe { components: Some(vec![]), ..unknown.clone() };
        assert_ne!(recipe_id(&unknown), recipe_id(&empty));

        // And the same recipe hashes the same however its inputs are ordered.
        unknown.components = Some(vec![
            Component { item: "Silk".into(), qty: 1, vendor: false },
            Component { item: "Water Flask".into(), qty: 2, vendor: true },
        ]);
        let reordered = Recipe {
            components: Some(vec![
                Component { item: "water flask".into(), qty: 2, vendor: true },
                Component { item: "silk".into(), qty: 1, vendor: false },
            ]),
            ..unknown.clone()
        };
        assert_eq!(recipe_id(&unknown), recipe_id(&reordered));
    }

    /// The item list is a derived table now, so the thing that can go wrong
    /// is it falling out of step with what it is derived from. An ingest
    /// rebuilds it; this checks that it actually does, because a stale index
    /// serves a short list and nothing about a short list looks wrong.
    #[test]
    fn ingesting_keeps_the_item_list_level() {
        let mut s = Store::in_memory().unwrap();
        assert_eq!(s.items("", "", 100, 0).unwrap().total, 0);

        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();
        let after = s.items("", "", 100, 0).unwrap();
        assert_eq!(after.total, 1, "the drop's item should be listed");
        assert_eq!(after.rows[0].name, "Rusty Dagger");
        assert_eq!(after.rows[0].looted, 3);

        // And the card the front page shows is the same number as the page.
        assert_eq!(s.sections().unwrap().items, after.total);
    }

    /// A name can stand for several items, and the page gets all of them.
    ///
    /// This is not a duplicate import. The game reissues an item at a higher
    /// tier and keeps the name -- 3,516 catalogue names belong to two or more
    /// items and 5,519 items sit behind one. Returning the lowest id alone
    /// showed the oldest one's stats as the answer.
    #[test]
    fn a_name_can_stand_for_more_than_one_item() {
        let mut s = Store::in_memory().unwrap();
        s.load_item_catalogue(&ItemCatalogueFile {
            game: "everquest".into(),
            source: "a catalogue".into(),
            items: vec![
                // Djarn's ring, as the catalogue really holds it: the classic
                // one and the reissue, same name, different everything else.
                CatalogueItem { id: 50906, name: "Djarn's Amethyst Ring".into(),
                                req_level: 80, ..Default::default() },
                CatalogueItem { id: 10366, name: "Djarn's Amethyst Ring".into(),
                                req_level: 0, ..Default::default() },
                CatalogueItem { id: 1001, name: "Cloth Cap".into(),
                                ..Default::default() },
            ],
        })
        .unwrap();

        let both = s.catalogue_entries("Djarn's Amethyst Ring").unwrap();
        assert_eq!(both.len(), 2, "both items, not the first one twice");
        // Lowest id first, so the order does not depend on insertion.
        assert_eq!(both[0].id, 10366);
        assert_eq!(both[1].id, 50906);
        assert_eq!(both[1].req_level, 80);

        // The single-entry accessor still answers, for the hover card and the
        // JSON payload, which can only carry one.
        assert_eq!(s.catalogue_entry("Djarn's Amethyst Ring").unwrap().unwrap().id, 10366);

        // An ordinary item is unaffected.
        assert_eq!(s.catalogue_entries("Cloth Cap").unwrap().len(), 1);
        assert!(s.catalogue_entries("nothing by that name").unwrap().is_empty());
    }

    /// A catalogue load is the other thing that changes the list.
    #[test]
    fn loading_the_catalogue_keeps_the_item_list_level() {
        let mut s = Store::in_memory().unwrap();
        s.load_item_catalogue(&ItemCatalogueFile {
            game: "everquest".into(),
            source: "a catalogue".into(),
            items: vec![
                CatalogueItem { id: 1, name: "Cloth Cap".into(), ..Default::default() },
                CatalogueItem { id: 2, name: "Rusty Dagger".into(), ..Default::default() },
            ],
        })
        .unwrap();
        let list = s.items("", "", 100, 0).unwrap();
        assert_eq!(list.total, 2, "both catalogue items should be listed");
        assert_eq!(s.sections().unwrap().items, 2);

        // And a search narrows against the same table.
        assert_eq!(s.items("cloth", "", 100, 0).unwrap().total, 1);
    }

    /// The catalogue is published, so a spell names every item carrying it
    /// rather than only the ones this site has independently met.
    ///
    /// This replaces a test that asserted the opposite. The gate it checked
    /// was a deliberate policy — the catalogue explained an item already
    /// known to exist and never introduced one — and lifting it was a
    /// deliberate reversal, so the test is rewritten rather than deleted:
    /// what it pins is that the decision is in one place and takes effect.
    #[test]
    fn a_spell_lists_every_catalogue_item_carrying_it() {
        let dir = std::env::temp_dir().join(format!(
            "eqdb-gate-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(&dir.join("t.sqlite")).unwrap();

        let carrying = |id: i64, name: &str| CatalogueItem {
            id,
            name: name.into(),
            effects: [("worn".to_string(), 42i64)].into_iter().collect(),
            ..Default::default()
        };
        store
            .load_item_catalogue(&ItemCatalogueFile {
                game: "everquest".into(),
                source: "a catalogue".into(),
                items: vec![carrying(1, "Seen Helm"), carrying(2, "Unseen Helm")],
            })
            .unwrap();

        // Both, without anything having been seen.
        let (rows, total) = store.items_with_effect(42, 40).unwrap();
        assert_eq!(total, 2);
        assert_eq!(
            rows,
            vec![
                ("Seen Helm".to_string(), "worn".to_string()),
                ("Unseen Helm".to_string(), "worn".to_string()),
            ]
        );

        // And each has a page, which is what makes listing them honest.
        assert!(store.item("Unseen Helm", None).unwrap().is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A quest stays released when its bundle is sent again.
    ///
    /// This is the whole reason the mark is not a column on the quest. Ingest
    /// deletes everything a contributor previously asserted and reinserts it,
    /// so a flag living on the row would come back as unpublished every time
    /// somebody corrected a typo — quietly pulling a released quest off the
    /// site. Publishing is a decision about a quest, not a fact the
    /// contributor reported.
    #[test]
    fn re_sending_a_bundle_does_not_unpublish_its_quest() {
        let dir = std::env::temp_dir()
            .join(format!("eqdb-pub-{}-{}", std::process::id(), line!()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(&dir.join("t.sqlite")).unwrap();

        let bundle = || {
            let mut b = Bundle::new("a contributor", 1_000);
            b.quests.push(crate::bundle::Quest {
                name: "Test of Brass".into(),
                ..Default::default()
            });
            b
        };
        store.ingest(&bundle(), "one", 1).unwrap();

        // Held back until somebody says otherwise, so a quest that lands
        // while nobody is looking does not publish itself.
        assert!(store.quest("Test of Brass").unwrap().is_none());

        assert!(store.publish_quest("Test of Brass", true).unwrap());
        assert!(store.quest("Test of Brass").unwrap().is_some());

        // The same contributor sends it again, as they would after a fix.
        store.ingest(&bundle(), "two", 2).unwrap();
        assert!(
            store.quest("Test of Brass").unwrap().is_some(),
            "re-sending the bundle pulled the quest off the site"
        );

        // And taking it back works.
        assert!(store.publish_quest("Test of Brass", false).unwrap());
        assert!(store.quest("Test of Brass").unwrap().is_none());

        // Dev mode sees it either way.
        store.show_unpublished(true);
        assert!(store.quest("Test of Brass").unwrap().is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A boundary notice is not a place.
    ///
    /// "You have entered an area where Bind Affinity is allowed" reads like
    /// "You have entered The Ruins of Old Guk" and is not: it announces an
    /// invisible boundary inside a zone. Read as a zone it collected 57 drops
    /// and 29 creatures, all Commonlands mobs filed away from where they were
    /// actually killed.
    #[test]
    fn a_boundary_notice_is_not_a_zone() {
        for notice in [
            "an area where Bind Affinity is allowed",
            "an area where levitation effects do not function",
            "the area where Bind Affinity is allowed",
            "an Arena (PvP) area",
            "  ",
        ] {
            assert!(not_a_zone(notice), "{notice:?} was accepted as a zone");
        }
        // And real zones still are, including the ones whose names start
        // with a lowercase word and the instanced Legends variants.
        for zone in [
            "The Ruins of Old Guk",
            "East Commonlands",
            "Befallen 1 (Awakened)",
            "an area of the Plane of Sky",
        ] {
            assert!(!not_a_zone(zone), "{zone:?} was rejected");
        }
    }

    fn hit(creature: &str, zone: &str, faction: &str, amount: i64, kills: u64) -> FactionHit {
        FactionHit {
            creature: creature.into(),
            zone: zone.into(),
            faction: faction.into(),
            adjustments: vec![crate::bundle::FactionAmount { amount, times: kills }],
            kills,
        }
    }

    #[test]
    fn difficulty_tiers_are_one_place() {
        // The same dungeon at three difficulties is one faction table.
        let merged = merge_faction(&[
            hit("Gynok Moltor", "Befallen", "Bloodsabers", -30, 2),
            hit("Gynok Moltor", "Befallen 1 (Awakened)", "Bloodsabers", -30, 3),
            hit("Gynok Moltor", "Befallen 4 (Refined)", "Bloodsabers", -30, 1),
        ]);
        assert_eq!(merged.len(), 1, "one creature, one place, one faction");
        let row = merged.values().next().unwrap();
        assert_eq!(row.zone, "Befallen");
        assert_eq!(row.kills, 6, "kills add rather than the last write winning");
        assert_eq!(row.adjustments.len(), 1);
        assert_eq!(row.adjustments[0].times, 6);
    }

    #[test]
    fn solo_and_group_instances_fold_into_the_place() {
        let merged = merge_faction(&[
            hit("fire giant warrior", "Nagafen's Lair", "Ogre", -5, 1),
            hit("fire giant warrior", "Nagafen's Lair - Solo 3 (Fused)", "Ogre", -5, 1),
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged.values().next().unwrap().zone, "Nagafen's Lair");
    }

    #[test]
    fn two_places_sharing_a_name_stay_apart() {
        // The case this key exists for: nothing in common but the creature.
        let merged = merge_faction(&[
            hit("orc centurion", "Clan Crushbone", "Crushbone Orcs", -3, 4),
            hit("orc centurion", "West Commonlands", "Knights of Truth", 5, 7),
        ]);
        assert_eq!(merged.len(), 2, "Crushbone and Commonlands are not one orc");
        let zones: Vec<_> = merged.values().map(|h| h.zone.as_str()).collect();
        assert!(zones.contains(&"Clan Crushbone") && zones.contains(&"West Commonlands"));
    }

    #[test]
    fn differing_amounts_are_kept_not_averaged() {
        let merged = merge_faction(&[
            hit("ice giant", "Permafrost Keep", "Vox", -19, 1),
            hit("ice giant", "Permafrost Keep 2 (Adaptive)", "Vox", -16, 2),
        ]);
        let row = merged.values().next().unwrap();
        let amounts: Vec<i64> = row.adjustments.iter().map(|a| a.amount).collect();
        assert_eq!(amounts, vec![-19, -16], "both awards survive, sorted");
        assert_eq!(row.kills, 3);
    }

    #[test]
    fn an_unplaced_kill_keeps_its_blank_zone() {
        // Attributed before any zone line was seen. Not guessed at.
        let merged = merge_faction(&[hit("orc pawn", "", "Death Fist Orcs", -1, 1)]);
        assert_eq!(merged.values().next().unwrap().zone, "");
    }

    /// The tag arrives as free text from a config file or a flag, and this
    /// game answers to several names. Resolving it through `Game::parse`
    /// rather than comparing strings is what makes "eq" and "classic" work.
    #[test]
    fn a_games_nicknames_all_name_the_same_game() {
        for nickname in ["everquest", "eq", "classic", "  EverQuest  "] {
            let mut b = Bundle::new("test", 0);
            b.game = nickname.into();
            assert!(b.check_game().is_ok(), "{nickname:?} is this site's game");
        }
    }

    /// The failure this prevents is silent and permanent: the two games share
    /// a client and a log format, so a Legends bundle would insert cleanly
    /// and be wrong, with nothing left in the data to tell it apart.
    #[test]
    fn a_bundle_from_the_other_game_is_refused() {
        let mut b = Bundle::new("test", 0);
        b.game = "everquest-legends".into();
        let err = b.check_game().unwrap_err().to_string();
        assert!(err.contains("EverQuest Legends"), "names what arrived: {err}");
    }

    #[test]
    fn an_unrecognised_game_is_refused_not_invented() {
        // Silently accepting it would file its rows as this game's own.
        let mut b = Bundle::new("test", 0);
        b.game = "everquest 2".into();
        let err = b.check_game().unwrap_err().to_string();
        assert!(err.contains("everquest 2"), "the bad tag is named: {err}");
    }

    /// A version 1 bundle tagged its rows and not its document, so it arrives
    /// with nothing in `game`. Refused rather than assumed: guessing is the
    /// whole failure the field exists to prevent.
    #[test]
    fn a_bundle_that_names_no_game_is_refused() {
        let mut b = Bundle::new("test", 0);
        b.game = String::new();
        let err = b.check_game().unwrap_err().to_string();
        assert!(err.contains("does not say"), "says what is missing: {err}");
    }

    /// Ingest checks the game *before* it deletes anything. Getting this
    /// backwards would cost a contributor everything they had asserted on the
    /// way to refusing the bundle that was never going to be stored.
    #[test]
    fn a_refused_bundle_costs_the_contributor_nothing() {
        let mut s = Store::in_memory().unwrap();
        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();

        let mut wrong = bundle_with("hammackj", 99, 99);
        wrong.game = "everquest-legends".into();
        assert!(s.ingest(&wrong, "b2", 20).is_err());

        // Still there, and still saying what it said.
        let page = s.item("rusty dagger", None).unwrap().unwrap();
        assert_eq!(page.sources[0].looted, 3);
        assert_eq!(page.sources[0].kills, 40);
    }

    fn spell_named(id: u32, name: &str) -> SpellRecord {
        SpellRecord {
            id,
            name: name.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn an_upgraded_spell_finds_the_spell_it_is_a_copy_of() {
        let mut s = Store::in_memory().unwrap();
        s.load_spells(&SpellFile {
            game: "everquest".into(),
            spells: vec![
                spell_named(1, "Chords of Dissonance"),
                // Classic EverQuest's own rank system, a real name in the
                // file. Its numeral must survive.
                spell_named(2, "Cure Corruption Rk. II"),
                spell_named(3, "Frost Bolt"),
            ],
            ..Default::default()
        })
        .unwrap();
        let g = "everquest-legends";

        // The base resolves as itself, with no rank.
        assert_eq!(s.resolve_spell("Chords of Dissonance").unwrap(), Some((1, None)));
        // A copy the game upgraded reaches the same spell, and says which copy.
        assert_eq!(
            s.resolve_spell("Chords of Dissonance IV").unwrap(),
            Some((1, Some(4)))
        );
        // An exact name is never second-guessed: this one keeps its numeral
        // because the file really holds it.
        assert_eq!(s.resolve_spell("Cure Corruption Rk. II").unwrap(), Some((2, None)));
        // Punctuation still forgiven, and still without inventing a rank.
        assert_eq!(s.resolve_spell("Frostbolt").unwrap(), Some((3, None)));
        // A name nothing answers to stays unresolved rather than being
        // stripped until something matches.
        assert_eq!(s.resolve_spell("Chords of Nothing IV").unwrap(), None);
    }

    /// Two servers under different rules are two answers, not one bigger
    /// sample. Mischief shuffles its loot tables, so summing a sighting there
    /// with a standard server's would state a drop rate for a table that
    /// exists nowhere — and it would look like better evidence, not worse.
    #[test]
    fn rulesets_do_not_pool_with_each_other() {
        use crate::bundle::{DropRow, ServerRules};

        let mut b = Bundle::new("hammackj", 1_000);
        for (server, ruleset, looted) in
            [("blue", "standard", 3u64), ("mischief", "random-freetrade", 40)]
        {
            b.servers.push(ServerRules {
                server: server.into(),
                display: server.into(),
                ruleset: ruleset.into(),
                observed: true,
                ..Default::default()
            });
            b.drops.push(DropRow {
                server: server.into(),
                ruleset: ruleset.into(),
                item: "Fungi Tunic".into(),
                npc: "a fungus king".into(),
                zones: vec!["Rathe Mountains".into()],
                looted,
                quantity: looted,
                first_seen: 1,
                last_seen: 2,
            });
        }

        let mut s = Store::in_memory().unwrap();
        s.ingest(&b, "b1", 10).unwrap();

        // Both servers survive ingest: the key includes the server, so the
        // second does not overwrite the first.
        let all = s.item("Fungi Tunic", None).unwrap().unwrap();
        assert_eq!(all.sources.iter().map(|x| x.looted).sum::<u64>(), 43);

        // Asked under one ruleset, only that ruleset answers.
        let std_only = s.item("Fungi Tunic", Some("standard")).unwrap().unwrap();
        assert_eq!(std_only.sources.len(), 1);
        assert_eq!(std_only.sources[0].looted, 3);

        let rand_only = s
            .item("Fungi Tunic", Some("random-freetrade"))
            .unwrap()
            .unwrap();
        assert_eq!(rand_only.sources.len(), 1);
        assert_eq!(rand_only.sources[0].looted, 40);

        // And the picker sees both, with the shuffled one marked.
        let servers = s.servers().unwrap();
        assert_eq!(servers.len(), 2);
    }

    /// A marker records the name as it was hailed, article and all. A creature
    /// is filed without one, because the article is the client's rather than
    /// the creature's. If the two are not reconciled the map draws a marker
    /// over every generic spawn and none of them go anywhere — which is what
    /// happened the first time this was wired up.
    #[test]
    fn a_marker_with_an_article_still_finds_its_creature() {
        use crate::bundle::{ZoneMarker, ZoneShortname};
        use norrlog_core::bestiary::NpcProfile;
        use norrlog_core::game::Game;

        let mut b = Bundle::new("hammackj", 1_000);
        b.creatures.push(NpcProfile {
            name: "shadowknight".into(),
            key: "shadowknight".into(),
            zone: "Befallen".into(),
            mode: Default::default(),
            difficulty: 0,
            game: Game::EverQuestLegends,
            kills: 1,
            deaths_to_it: 0,
            health_samples: 0,
            health_min: 0,
            health_median: 0,
            health_max: 0,
            max_hit: 0,
            melee: Vec::new(),
            casts: Vec::new(),
            considered: Vec::new(),
            rare: false,
            first_seen: 1,
            last_seen: 2,
            kind: None,
        });
        b.zone_shortnames.push(ZoneShortname {
            zone: "Befallen".into(),
            zone_short: "befallen".into(),
        });
        // Two spawns of the one name, plus something nobody has a page for.
        for (x, y) in [(-181.98, 333.3), (-153.6, 841.25)] {
            b.markers.push(ZoneMarker {
                name: "a shadowknight".into(),
                zone_short: "befallen".into(),
                x,
                y,
                z: 0.0,
                kind: "npc".into(),
            });
        }
        b.markers.push(ZoneMarker {
            name: "Brewing Station".into(),
            zone_short: "befallen".into(),
            x: 10.0,
            y: 20.0,
            z: 0.0,
            kind: "craft".into(),
        });

        let mut s = Store::in_memory().unwrap();
        s.ingest(&b, "b1", 10).unwrap();
        let page = s.zone("Befallen").unwrap().unwrap();

        assert_eq!(page.zone_short.as_deref(), Some("befallen"));
        // Both spawns survive: position is part of the key, so the second
        // does not overwrite the first.
        let sks: Vec<_> = page.markers.iter().filter(|m| m.name == "a shadowknight").collect();
        assert_eq!(sks.len(), 2);
        // ...and each links to the creature as the parser filed it.
        for m in &sks {
            assert_eq!(m.page.as_deref(), Some("shadowknight"));
        }
        // A crafting station is not a creature and links nowhere, but is
        // still on the map.
        let craft = page.markers.iter().find(|m| m.kind == "craft").unwrap();
        assert_eq!(craft.page, None);

        // The creature page finds its way back to both positions.
        let c = s.creature("shadowknight", None, None).unwrap().unwrap();
        assert_eq!(c.spots.len(), 2);
        assert!(c.spots.iter().all(|sp| sp.zone == "Befallen"));
    }

    /// The boundary reaches the query through the macro, so this checks the
    /// behaviour rather than the spelling: the non-levels sort last and the
    /// sort actually descends.
    #[test]
    fn highest_level_first_puts_the_non_levels_last() {
        let bound = not_a_level!();
        for by_class in [true, false] {
            let sql = SpellSort::LevelDesc.sql(by_class);
            assert!(
                sql.contains(bound),
                "LevelDesc(by_class={by_class}) does not mention {bound}: {sql}"
            );
            assert!(sql.contains("DESC"), "LevelDesc must actually descend: {sql}");
        }
        // And the ascending sort needs no such help: 0 is already handled and
        // 250 upward sort to the end on their own.
        assert!(!SpellSort::Level.sql(true).contains("DESC"));
    }

    fn patch_file(label: &str, date: &str, mana: &str) -> PatchFile {
        PatchFile {
            game: "everquest".into(),
            note: String::new(),
            patches: vec![PatchRow {
                label: label.into(),
                date: date.into(),
                previous: "before".into(),
                files_changed: 3,
                spells_changed: vec![PatchSpellChange {
                    id: 278,
                    name: "Spirit of Wolf".into(),
                    changes: vec![PatchChange { field: "mana".into(), said: mana.into() }],
                }],
                ..Default::default()
            }],
        }
    }

    /// A patch that happened stays happened. Every other loader here replaces
    /// its game wholesale; this one must not, because the snapshots that
    /// established an older row are pruned once it is written down and
    /// nothing left on disk could re-derive it.
    #[test]
    fn a_second_patch_does_not_clear_the_first() {
        let mut s = Store::in_memory().unwrap();
        s.ingest_patches(&patch_file("2026-08-01-p", "2026-08-01", "40 -> 30")).unwrap();
        s.ingest_patches(&patch_file("2026-09-01-p", "2026-09-01", "30 -> 25")).unwrap();

        let all = s.patches().unwrap();
        assert_eq!(all.len(), 2);
        // Newest first, which is how a list page reads.
        assert_eq!(all[0].date, "2026-09-01");
        // And the spell carries both, which is the whole point of writing
        // patches down rather than recomputing them.
        let history = s.spell_history(278).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].said, "30 -> 25");
        assert_eq!(history[1].said, "40 -> 30");
    }

    /// Re-reading the asset corrects a patch rather than adding to it. A
    /// change taken back out of the file has to leave the database too, or
    /// the record would only ever be able to grow more wrong.
    /// A page's key reaches it, and so does the slug built from that key.
    ///
    /// The two have to be asking about the same thing: `page_keys` is what
    /// fills the router's index, so a kind missing from it is a whole class
    /// of page quietly keeping its encoded name.
    #[test]
    fn every_page_kind_offers_its_keys_for_slugging() {
        let mut s = Store::in_memory().unwrap();
        s.ingest(&bundle_with("hammackj", 3, 40), "b1", 10).unwrap();
        s.load_factions(&FactionFile {
            game: "everquest".into(),
            factions: vec![FactionRecord {
                id: 65,
                name: "Brownies of Faydwer".into(),
                ..Default::default()
            }],
        })
        .unwrap();

        let keys = s.page_keys().unwrap();
        let has = |kind: &str, key: &str| {
            keys.iter().any(|(k, v)| *k == kind && v == key)
        };
        // The drop's item and creature, the zone it happened in, and the
        // faction just loaded.
        assert!(has("item", "rusty dagger"), "{keys:?}");
        assert!(has("npc", "a decaying skeleton"));
        assert!(has("zone", "befallen"));
        assert!(has("faction", "brownies of faydwer"));

        // And each key's slug is the address, with nothing to escape.
        for (_, key) in &keys {
            let slug = crate::slug::slug(key);
            assert!(!slug.is_empty(), "{key:?} has no address");
            assert!(
                slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "{key:?} -> {slug:?}"
            );
        }

        // Nothing here collides. The real database has eighteen, all of them
        // items the catalogue holds twice under near-identical names.
        assert!(s.slug_clashes().unwrap().is_empty());
    }

    /// Two names that slug alike are reported rather than silently merged.
    #[test]
    fn a_slug_clash_is_reported() {
        let mut s = Store::in_memory().unwrap();
        let mut b = bundle_with("hammackj", 1, 1);
        // What the catalogue actually does: the same ring twice, once with
        // the apostrophe and once without.
        b.drops[0].item = "Djarn's Amethyst Ring".into();
        s.ingest(&b, "b1", 10).unwrap();
        let mut b2 = bundle_with("someone", 1, 1);
        b2.drops[0].item = "Djarns Amethyst Ring".into();
        s.ingest(&b2, "b2", 20).unwrap();

        let clashes = s.slug_clashes().unwrap();
        let ring = clashes
            .iter()
            .find(|(kind, slug, _)| *kind == "item" && slug == "djarns_amethyst_ring")
            .expect("the two rings want one address");
        assert_eq!(ring.2.len(), 2, "and it says which two: {:?}", ring.2);
    }

    #[test]
    fn reimporting_one_patch_replaces_only_that_patch() {
        let mut s = Store::in_memory().unwrap();
        s.ingest_patches(&patch_file("2026-08-01-p", "2026-08-01", "40 -> 30")).unwrap();
        s.ingest_patches(&patch_file("2026-09-01-p", "2026-09-01", "30 -> 25")).unwrap();

        let mut corrected = patch_file("2026-09-01-p", "2026-09-01", "30 -> 20");
        corrected.patches[0].spells_removed = vec![PatchSpell { id: 279, name: "Spirit of Bear".into() }];
        s.ingest_patches(&corrected).unwrap();

        let p = s.patch("2026-09-01").unwrap().unwrap();
        assert_eq!(p.changed.len(), 1);
        assert_eq!(p.changed[0].2, vec![("mana".to_string(), "30 -> 20".to_string())]);
        assert_eq!(p.removed, vec![(279, "Spirit of Bear".to_string())]);
        assert!(!p.is_quiet());
        assert_eq!(p.spells_touched(), 2);

        // The August patch is untouched by September being rewritten.
        let aug = s.patch("2026-08-01").unwrap().unwrap();
        assert_eq!(aug.changed[0].2[0].1, "40 -> 30");
    }

    /// One field moving in several ways at once is the common case, not the
    /// odd one: `effects` is a list of slots, and a rebalance says "slot 1:
    /// base 7454 → 3314" and eleven more like it. Keyed on the field alone
    /// those twelve collapsed to one row and the last written won — 297 of a
    /// real patch's 380 changes were dropped in silence.
    /// A faction's associations are starting standings, not a ripple.
    ///
    /// `65^51^-600` was read for a long time as "hitting faction 65 also
    /// moves faction 51", because the ids resolve against dbstr type 45 and
    /// so do faction names. 51 is Race: Human.
    #[test]
    fn an_association_says_where_standing_starts() {
        let mut s = Store::in_memory().unwrap();
        s.load_factions(&FactionFile {
            game: "everquest".into(),
            factions: vec![FactionRecord {
                id: 65,
                name: "Brownies of Faydwer".into(),
                floor: -2000,
                ceiling: 2000,
                category: "EverQuest".into(),
                affects: vec![
                    FactionModifier { who: 178, name: "Race: Iksar".into(), adjust: -1000 },
                    FactionModifier { who: 5, name: "ShadowKnight".into(), adjust: -100 },
                    FactionModifier { who: 206, name: "Innoruuk".into(), adjust: -200 },
                    // Zero is the default and is not worth a row on a page.
                    FactionModifier { who: 51, name: "Race: Human".into(), adjust: 0 },
                ],
            }],
        })
        .unwrap();

        let f = s.faction_facts("brownies of faydwer").unwrap().unwrap();
        assert_eq!(f.floor, -2000);
        assert_eq!(f.ceiling, 2000);

        // Split three ways, by what the client's own text and id ranges say.
        assert_eq!(f.by_race.len(), 1, "Human is zero and left out");
        assert_eq!(f.by_race[0].name, "Iksar", "the \"Race: \" marker is the kind");
        assert_eq!(f.by_race[0].adjust, -1000);
        assert_eq!(f.by_class.len(), 1);
        assert_eq!(f.by_class[0].name, "ShadowKnight");
        assert_eq!(f.by_deity.len(), 1);
        assert_eq!(f.by_deity[0].name, "Innoruuk");

        // And a faction the client does not name has no page to give.
        assert!(s.faction_facts("nobody").unwrap().is_none());
    }

    /// The three id ranges, against the client's own type-45 listing.
    #[test]
    fn a_modifier_knows_what_it_is_for() {
        assert_eq!(modifier_kind(1, "Warrior"), "class");
        assert_eq!(modifier_kind(16, "Berserker"), "class");
        assert_eq!(modifier_kind(201, "Bertoxxulous"), "deity");
        assert_eq!(modifier_kind(216, "Veeshan"), "deity");
        assert_eq!(modifier_kind(396, "Agnostic"), "deity", "Agnostic sits alone");
        // A race is told by the client's own marker rather than by its id,
        // because the race ids are three disjoint runs and a single one.
        for (id, name) in [(51, "Race: Human"), (178, "Race: Iksar"), (1106, "Race: Drakkin")] {
            assert_eq!(modifier_kind(id, name), "race", "{name}");
        }
        // Nothing shipped lands here, and if something starts to, it shows
        // as its number rather than as a confident wrong label.
        assert_eq!(modifier_kind(9999, "whatever"), "");
    }

    #[test]
    fn every_change_to_one_field_is_kept() {
        let mut s = Store::in_memory().unwrap();
        let slots: Vec<PatchChange> = (1..=12)
            .map(|n| PatchChange {
                field: "effects".into(),
                said: format!("slot {n}: base {} → {}", 7000 + n, 3000 + n),
            })
            .collect();
        let mut changes = vec![PatchChange {
            field: "description".into(),
            said: "was → is".into(),
        }];
        changes.extend(slots);

        s.ingest_patches(&PatchFile {
            game: "everquest".into(),
            patches: vec![PatchRow {
                label: "2026-08-20-p".into(),
                date: "2026-08-20".into(),
                spells_changed: vec![PatchSpellChange {
                    id: 25357,
                    name: "Penitence".into(),
                    changes,
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();

        let p = s.patch("2026-08-20").unwrap().unwrap();
        assert_eq!(p.changed.len(), 1, "one spell moved");
        let said = &p.changed[0].2;
        assert_eq!(said.len(), 13, "13 changes went in, {} came back", said.len());

        // Grouped by field, and in the diff's order within each — so the
        // slots read 1..12 rather than in whatever order the key sorted them.
        let effects: Vec<&str> = said
            .iter()
            .filter(|(f, _)| f == "effects")
            .map(|(_, t)| t.as_str())
            .collect();
        assert_eq!(effects.len(), 12);
        assert!(effects[0].starts_with("slot 1:"), "got {:?}", effects[0]);
        assert!(effects[11].starts_with("slot 12:"), "got {:?}", effects[11]);

        // And the spell's own history says all thirteen too.
        assert_eq!(s.spell_history(25357).unwrap().len(), 13);
    }

    /// A patch history from the other game is refused rather than filed.
    /// The two clients patch on their own days and a spell id means a
    /// different spell in each, so loading one here would attribute Legends'
    /// changes to EverQuest spells that merely share a number.
    #[test]
    fn a_patch_history_from_the_other_game_is_refused() {
        let mut s = Store::in_memory().unwrap();
        let mut legends = patch_file("2026-08-01-p", "2026-08-01", "9 -> 11");
        legends.game = "everquest-legends".into();
        let err = s.ingest_patches(&legends).unwrap_err().to_string();
        assert!(err.contains("EverQuest Legends"), "names what arrived: {err}");
        assert!(s.patches().unwrap().is_empty(), "and nothing was written");
    }

    /// A patch can move files and touch nothing the parser reads. That is a
    /// real answer and the pages say so in those words, so the store has to
    /// be able to tell it from a patch with no row at all.
    #[test]
    fn a_patch_that_changed_nothing_eqdb_reads_still_has_a_page() {
        let mut s = Store::in_memory().unwrap();
        s.ingest_patches(&PatchFile {
            game: "everquest".into(),
            patches: vec![PatchRow {
                label: "2026-08-01-p".into(),
                date: "2026-08-01".into(),
                files_changed: 2_667,
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();

        let p = s.patch("2026-08-01").unwrap().unwrap();
        assert!(p.is_quiet());
        assert_eq!(p.spells_touched(), 0);
        assert_eq!(p.files_changed, 2_667);
        // Findable by its snapshot label too, which is how the asset names it.
        assert!(s.patch("2026-08-01-p").unwrap().is_some());
        assert!(s.patch("2026-08-02").unwrap().is_none());
    }
}

/// The file `tools/import-faction-client.py` writes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactionFile {
    /// Which game the file describes. Checked against this site's own on
    /// load and never stored: there is one game here, so all this can do is
    /// say whether the file belongs. See `check_game_tag`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub factions: Vec<FactionRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactionRecord {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub floor: i64,
    #[serde(default)]
    pub ceiling: i64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub affects: Vec<FactionModifier>,
}

/// How much a faction's standing starts adjusted for one race, class or
/// deity.
///
/// `FactionAssociations.txt` is `65^51^-600`, and the middle number is not a
/// faction. Its 49 distinct values are exactly the client's classes (1-16),
/// races (51-62, 178, 180, 661, 1106) and deities (201-216, plus 396 for
/// Agnostic), all named in `dbstr_us.txt` under type 45 -- the same type the
/// faction names themselves come from, which is why this was read as a
/// faction-to-faction graph for as long as it was.
///
/// The data says otherwise plainly once looked at. Brownies of Faydwer start
/// -600 for most races, -700 for Dark Elf, -750 for Troll and Ogre and -1000
/// for Iksar, which is a description of who the brownies dislike and not of
/// any ripple.
///
/// The JSON keeps `faction` as the key because that is what
/// `tools/import-faction-client.py` has always written; the field is named
/// for what it holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactionModifier {
    #[serde(rename = "faction")]
    pub who: i64,
    /// As the client's string table names it -- "Race: Iksar", "Warrior",
    /// "Bertoxxulous". Was being dropped on load, which is why the pages had
    /// only numbers to show.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub adjust: i64,
}

/// Which of the three a modifier is for.
///
/// From the client's own text where it says so: every race is written
/// "Race: Iksar" and nothing else is. Classes and deities are bare names, so
/// they are told apart by id, against the complete type-45 listing.
pub fn modifier_kind(who: i64, name: &str) -> &'static str {
    if name.starts_with("Race: ") {
        "race"
    } else if (1..=16).contains(&who) {
        "class"
    } else if (201..=216).contains(&who) || who == 396 {
        "deity"
    } else {
        ""
    }
}

/// The file `tools/import-achievements-client.py` writes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AchievementFile {
    /// Which game the file describes. Checked against this site's own on
    /// load and never stored: there is one game here, so all this can do is
    /// say whether the file belongs. See `check_game_tag`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub achievements: Vec<AchievementRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AchievementRecord {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub points: i64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub path: Vec<String>,
    #[serde(default)]
    pub components: Vec<AchievementStep>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AchievementStep {
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub value: i64,
    #[serde(default)]
    pub text: String,
}

impl Store {
    /// Replace one game's faction catalogue.
    ///
    /// Per game and never across: EverQuest and EverQuest Legends ship
    /// different factions, and the two share neither ids nor names reliably.
    /// The file says which game it is and only that game's rows are touched,
    /// so loading one cannot disturb the other.
    pub fn load_factions(&mut self, file: &FactionFile) -> Result<usize> {
        check_game_tag(&file.game, "faction catalogue")?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM factions", [])?;
        tx.execute("DELETE FROM faction_modifiers", [])?;

        for f in &file.factions {
            tx.execute(
                "INSERT OR REPLACE INTO factions
                 (id, name, name_key, floor, ceiling, category)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![f.id, f.name, key(&f.name), f.floor, f.ceiling, f.category],
            )?;
            for e in &f.affects {
                tx.execute(
                    "INSERT OR REPLACE INTO faction_modifiers
                     (faction, who, who_name, kind, adjust)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![
                        f.id,
                        e.who,
                        // The client's own label, minus the marker that says
                        // which kind it is -- that is what `kind` carries.
                        e.name.strip_prefix("Race: ").unwrap_or(&e.name),
                        modifier_kind(e.who, &e.name),
                        e.adjust
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(file.factions.len())
    }

    /// Replace one game's achievement catalogue. Per game, as above.
    pub fn load_achievements(&mut self, file: &AchievementFile) -> Result<usize> {
        check_game_tag(&file.game, "achievement catalogue")?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM achievement_catalogue", [])?;
        tx.execute("DELETE FROM achievement_steps", [])?;

        for a in &file.achievements {
            tx.execute(
                "INSERT OR REPLACE INTO achievement_catalogue
                 (id, name, name_key, description, points, category, path)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![a.id, a.name, key(&a.name), a.description,
                    a.points, a.category, serde_json::to_string(&a.path)?
                ],
            )?;
            for (seq, s) in a.components.iter().enumerate() {
                tx.execute(
                    "INSERT OR REPLACE INTO achievement_steps
                     (achievement, seq, idx, kind, value, text)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![a.id, seq as i64, s.index, s.kind, s.value, s.text],
                )?;
            }
        }
        tx.commit()?;
        Ok(file.achievements.len())
    }
}

/// Refuse a catalogue file that describes a game this site does not hold.
///
/// The same boundary check [`Bundle::check_game`](crate::bundle::Bundle::check_game)
/// makes for contributions, made here for the client's own tables. The tag no
/// longer decides where a row is filed — there is one place — so all it can do
/// now is say whether the file belongs here at all, which is the question it
/// was always really answering.
///
/// Resolved through `Game::parse` rather than compared as a string, because
/// "eq", "classic" and "everquest" are one game to whoever typed the flag.
fn check_game_tag(raw: &str, what: &str) -> Result<()> {
    let g = norrlog_core::game::Game::parse(raw.trim()).with_context(|| {
        format!("{what} is tagged game {raw:?}, which is not a game this knows")
    })?;
    anyhow::ensure!(
        g == crate::bundle::SITE_GAME,
        "{what} describes {g}, but this site holds {}. Loading it would file \
         {g}'s rows as {}'s own with nothing left to tell them apart",
        crate::bundle::SITE_GAME.label(),
        crate::bundle::SITE_GAME.label(),
    );
    Ok(())
}

/// The file `tools/import-item-catalogue.py` writes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemCatalogueFile {
    /// Which game the file describes. Checked against this site's own on
    /// load and never stored: there is one game here, so all this can do is
    /// say whether the file belongs. See `check_game_tag`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub items: Vec<CatalogueItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogueItem {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub lore: String,
    #[serde(default)]
    pub icon: i64,
    #[serde(default)]
    pub itemtype: i64,
    #[serde(default)]
    pub slots: i64,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub weight: i64,
    #[serde(default)]
    pub req_level: i64,
    #[serde(default)]
    pub rec_level: i64,
    #[serde(default)]
    pub classes: i64,
    #[serde(default)]
    pub races: i64,
    #[serde(default)]
    pub stack_size: i64,
    #[serde(default)]
    pub no_drop: bool,
    #[serde(default)]
    pub no_drop_fv: bool,
    #[serde(default)]
    pub no_rent: bool,
    #[serde(default)]
    pub magic: bool,
    #[serde(default)]
    pub attunable: bool,
    #[serde(default)]
    pub prestige: bool,
    #[serde(default)]
    pub heirloom: bool,
    #[serde(default)]
    pub tradeskills: bool,
    #[serde(default)]
    pub stats: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub effects: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub augslots: Vec<i64>,
    #[serde(default)]
    pub submitter: String,
    #[serde(default)]
    pub verified: String,
    #[serde(default)]
    pub verified_by: String,
    #[serde(default)]
    pub collected: String,
    /// Where this one row came from, when that is not the file's `source`:
    /// an item the game sent the collector, added to a community catalogue
    /// that has never heard of it, is not that catalogue's work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// What a catalogue row says about an item eqdb has met.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogueEntry {
    pub id: i64,
    pub name: String,
    pub lore: String,
    pub icon: i64,
    pub weight: i64,
    pub req_level: i64,
    pub rec_level: i64,
    pub stack_size: i64,
    pub no_drop: bool,
    pub no_drop_fv: bool,
    pub no_rent: bool,
    pub magic: bool,
    pub attunable: bool,
    pub prestige: bool,
    pub heirloom: bool,
    pub tradeskills: bool,
    pub stats: std::collections::BTreeMap<String, i64>,
    /// Effect name to the spell it is, resolved against the spell table.
    pub effects: Vec<(String, i64, String)>,
    pub augslots: Vec<i64>,
    pub submitter: String,
    pub verified: String,
    pub verified_by: String,
    pub source: String,
}

impl Store {
    /// Replace one game's item catalogue.
    pub fn load_item_catalogue(&mut self, file: &ItemCatalogueFile) -> Result<usize> {
        check_game_tag(&file.game, "item catalogue")?;
        anyhow::ensure!(
            !file.source.trim().is_empty(),
            "an item catalogue must say where it came from; nothing from it \
             is shown without a source beside it"
        );
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM item_catalogue", [])?;
        tx.execute(
            "DELETE FROM item_catalogue_effects",
            [],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO item_catalogue
                 (id, name, name_key, base_key, lore, icon, itemtype, slots,
                 size, weight, req_level, rec_level, classes, races, stack_size,
                 no_drop, no_drop_fv, no_rent, magic, attunable, prestige,
                 heirloom, tradeskills, stats, effects, augslots, submitter,
                 verified, verified_by, collected, source)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)",
            )?;
            for i in &file.items {
                stmt.execute(params![i.id, i.name, key(&i.name), base_key(&i.name), i.lore,
                    i.icon, i.itemtype, i.slots, i.size, i.weight, i.req_level,
                    i.rec_level, i.classes, i.races, i.stack_size,
                    i.no_drop as i64, i.no_drop_fv as i64, i.no_rent as i64,
                    i.magic as i64, i.attunable as i64, i.prestige as i64,
                    i.heirloom as i64, i.tradeskills as i64,
                    serde_json::to_string(&i.stats)?,
                    serde_json::to_string(&i.effects)?,
                    serde_json::to_string(&i.augslots)?,
                    i.submitter, i.verified, i.verified_by, i.collected,
                    i.source.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(&file.source),
                ])?;
            }

            // The same effects, one row each, so a spell can be asked about
            // from the other end. Rebuilt here and nowhere else.
            let mut fx = tx.prepare(
                "INSERT INTO item_catalogue_effects
                 (spell_id, base_key, name, kind)
                 VALUES (?1,?2,?3,?4)",
            )?;
            for i in &file.items {
                for (kind, spell_id) in &i.effects {
                    if *spell_id > 0 {
                        fx.execute(params![spell_id, base_key(&i.name), i.name, kind
                        ])?;
                    }
                }
            }
        }
        tx.commit()?;
        // The list is derived from what just changed.
        self.rebuild_item_index()?;
        Ok(file.items.len())
    }

    /// The catalogue's entry for an item, but only for one eqdb has met.
    ///
    /// This is the whole gate, and it is one function so there is one place
    /// to read and one place to change. An item is met when something eqdb
    /// collected itself mentions it: an inventory dump gave its id, a tooltip
    /// was transcribed, a log saw it drop, a merchant sold it, or a recipe
    /// makes it. The catalogue is then allowed to say what it is.
    ///
    /// Without a match it returns nothing, and the 144,000 rows behind it
    /// stay where they are — a reference eqdb can consult, not a claim it
    /// publishes.
    /// Every catalogue row a name stands for, lowest id first.
    ///
    /// A name is not an item. 3,516 names in the catalogue belong to two or
    /// more items and 5,519 items sit behind one, which is not a duplicate
    /// import -- it is how the game reissues an item at a higher tier and
    /// keeps the name. `Djarn's Amethyst Ring` is id 10366 with two stats and
    /// no level requirement, and id 50906 with twenty-nine and a requirement
    /// of 80.
    ///
    /// This used to be `ORDER BY id LIMIT 1`, so a page showed the oldest of
    /// them and said nothing about the rest -- a reader looking up the modern
    /// ring got the classic one's two stats presented as the answer.
    pub fn catalogue_entries(&self, name: &str) -> Result<Vec<CatalogueEntry>> {
        let k = base_key(name);
        let mut stmt = self.conn.prepare(
            "SELECT id, name, lore, icon, weight, req_level, rec_level,
                    stack_size, no_drop, no_drop_fv, no_rent, magic,
                    attunable, prestige, heirloom, tradeskills,
                    stats, effects, augslots, submitter, verified,
                    verified_by, source
             FROM item_catalogue WHERE base_key = ?1
             ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![k], Self::catalogue_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for mut entry in rows {
            self.name_the_effects(&mut entry)?;
            out.push(entry);
        }
        Ok(out)
    }

    /// Name each effect's spell, so a page can link it rather than printing
    /// an id. The spell tables are eqdb's own, from the client.
    fn name_the_effects(&self, entry: &mut CatalogueEntry) -> Result<()> {
        for (_, id, spell) in &mut entry.effects {
            if let Some(n) = self
                .conn
                .query_row("SELECT name FROM spells WHERE id = ?1", params![*id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
            {
                *spell = n;
            }
        }
        Ok(())
    }

    fn catalogue_row(r: &rusqlite::Row) -> rusqlite::Result<CatalogueEntry> {
        let effects: std::collections::BTreeMap<String, i64> =
            serde_json::from_str(&r.get::<_, String>(17)?).unwrap_or_default();
        Ok(CatalogueEntry {
            id: r.get(0)?,
            name: r.get(1)?,
            lore: r.get(2)?,
            icon: r.get(3)?,
            weight: r.get(4)?,
            req_level: r.get(5)?,
            rec_level: r.get(6)?,
            stack_size: r.get(7)?,
            no_drop: r.get::<_, i64>(8)? != 0,
            no_drop_fv: r.get::<_, i64>(9)? != 0,
            no_rent: r.get::<_, i64>(10)? != 0,
            magic: r.get::<_, i64>(11)? != 0,
            attunable: r.get::<_, i64>(12)? != 0,
            prestige: r.get::<_, i64>(13)? != 0,
            heirloom: r.get::<_, i64>(14)? != 0,
            tradeskills: r.get::<_, i64>(15)? != 0,
            stats: serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default(),
            effects: effects.into_iter().map(|(k, v)| (k, v, String::new())).collect(),
            augslots: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
            submitter: r.get(19)?,
            verified: r.get(20)?,
            verified_by: r.get(21)?,
            source: r.get(22)?,
        })
    }

    /// The first of them, for the places that can only show one -- a hover
    /// card, a JSON payload with one `stats` object. Those say how many there
    /// are rather than pretending there is one.
    pub fn catalogue_entry(&self, name: &str) -> Result<Option<CatalogueEntry>> {
        Ok(self.catalogue_entries(name)?.into_iter().next())
    }


    /// Items that carry this spell as an effect.
    ///
    /// Behind the same gate as everything else the catalogue holds: an item
    /// this site has not met does not appear, so a spell page cannot be used
    /// to enumerate items the item pages will not show. Faerune is on 2,412
    /// catalogue rows and on 14 that somebody here has actually seen.
    ///
    /// Distinct on name and kind, because the catalogue holds the same item
    /// name many times over and a reader wants the list of things rather than
    /// the list of rows.
    pub fn items_with_effect(
        &self,
        spell_id: u32,
        limit: usize,
    ) -> Result<(Vec<(String, String)>, i64)> {
        let matched = "FROM item_catalogue_effects f WHERE f.spell_id = ?1".to_string();
        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM (SELECT DISTINCT f.name, f.kind {matched})"),
            params![spell_id as i64],
            |r| r.get(0),
        )?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT DISTINCT f.name, f.kind {matched} ORDER BY f.kind, f.name LIMIT ?2"
        ))?;
        let rows = stmt
            .query_map(params![spell_id as i64, limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, total))
    }

    /// How much of the catalogue is visible, and how much is waiting.
    ///
    /// Takes an alias or a slug. The loader is handed "eq" from a file and
    /// the rest of the store speaks slugs, and asking with the wrong one
    /// answered "0 of 0" for a catalogue of 144,615 — a reading that looks
    /// like a broken gate rather than a mismatched name.
    pub fn catalogue_census(&self) -> Result<(i64, i64)> {
        let total: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM item_catalogue",
            [],
            |r| r.get(0),
        )?;
        // Everything the catalogue holds is published now, so "shown" is the
        // whole of it. Kept as a pair rather than collapsed to one number
        // because the loader's line reads the same either way, and the day
        // something is held back again this is where it goes.
        Ok((total, total))
    }
}

/// What a patch changed, as `assets/patches.json` records it.
///
/// A separate file rather than part of the bundle: a patch is something the
/// *game* did, not something a contributor observed, so it does not belong to
/// anybody and an ingest must not clear it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchFile {
    /// Which game the file describes. Checked against this site's own on
    /// load and never stored: there is one game here, so all this can do is
    /// say whether the file belongs. See `check_game_tag`.
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub patches: Vec<PatchRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchRow {
    pub label: String,
    pub date: String,
    #[serde(default)]
    pub previous: String,
    #[serde(default)]
    pub files_changed: u32,
    #[serde(default)]
    pub files_added: u32,
    #[serde(default)]
    pub files_removed: u32,
    #[serde(default)]
    pub spells_added: Vec<PatchSpell>,
    #[serde(default)]
    pub spells_removed: Vec<PatchSpell>,
    #[serde(default)]
    pub spells_changed: Vec<PatchSpellChange>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchSpell {
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchSpellChange {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub changes: Vec<PatchChange>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchChange {
    pub field: String,
    /// The change already rendered into a sentence — "Shadowknight 8 → 5".
    /// Done at import while both sides are in hand; see the tool's header.
    pub said: String,
}

/// One spell a patch changed: its id, its name, and every field of it that
/// moved as a `(field, what it said)` pair.
///
/// The pairs are rendered into sentences at import, while both sides of the
/// diff are still in hand — see `tools/import-patches.py` for why. Nothing
/// here re-derives "40 → 30" from two values, because by the time a page
/// reads this the older value no longer exists anywhere.
pub type ChangedSpell = (i64, String, Vec<(String, String)>);

/// One patch as a page wants it.
#[derive(Debug, Clone, Default)]
pub struct PatchView {
    pub label: String,
    pub date: String,
    pub previous: String,
    pub files_changed: u32,
    pub files_added: u32,
    pub files_removed: u32,
    pub added: Vec<(i64, String)>,
    pub removed: Vec<(i64, String)>,
    pub changed: Vec<ChangedSpell>,
}

impl PatchView {
    /// Whether anything the site reads moved. A patch can change the client's
    /// files and nothing here — the manifest still counted the files, and
    /// saying so is the honest answer rather than showing a blank page.
    pub fn is_quiet(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    /// Spells touched, however they were touched. What a list page counts.
    pub fn spells_touched(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }
}

/// One line of a spell's own history.
#[derive(Debug, Clone, Default)]
pub struct SpellChange {
    pub date: String,
    pub label: String,
    /// `added`, `removed`, or the field that moved.
    pub field: String,
    pub said: String,
}

impl Store {
    /// Record what a patch changed.
    ///
    /// Additive, unlike every other loader here: a patch that happened stays
    /// happened, and re-reading the asset replaces only the patches it names.
    /// The other catalogues replace their game wholesale because the client
    /// file they come from is a complete statement of the present; this one
    /// is a growing record of the past, and clearing it would throw away
    /// history no snapshot on disk is still around to re-derive.
    /// Replace the recipe-expansion reference with `file`'s. Returns the rows
    /// written.
    /// Replace the collected AA catalogue with the file's.
    pub fn load_aa_collected(&mut self, file: &AaCollectedFile) -> Result<(usize, usize)> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM aa_abilities", [])?;
        tx.execute("DELETE FROM aa_ranks", [])?;
        let (mut a, mut r) = (0, 0);
        for x in &file.aas {
            if x.name.trim().is_empty() {
                continue;
            }
            a += tx.execute(
                "INSERT OR REPLACE INTO aa_abilities
                 (id, name, name_key, classes, max_rank, type, timer, ord, activated)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![x.id, x.name.trim(), key(&x.name), x.classes, x.max_rank, x.r#type,
                        x.timer, x.order, x.activated],
            )?;
            for k in &x.ranks {
                r += tx.execute(
                    "INSERT OR REPLACE INTO aa_ranks
                     (aa, rank, rank_id, level, cost, total_cost, recast, spell, timer,
                      requires, effects, description)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    params![x.id, k.rank, k.id, k.level, k.cost, k.total_cost, k.recast,
                            k.spell, k.timer, serde_json::to_string(&k.requires)?,
                            serde_json::to_string(&k.effects)?, k.description],
                )?;
            }
        }
        tx.commit()?;
        Ok((a, r))
    }

    /// Items whose effect is the spell of this name, with the effect's kind
    /// (click, worn, ...). For the "Item: ..." AAs, which an item's clicky
    /// grants: the AA is named for the spell.
    pub fn items_with_effect_named(&self, spell: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT e.name, e.kind FROM item_catalogue_effects e
             JOIN spells s ON s.id = e.spell_id
             WHERE s.name = ?1 ORDER BY e.kind, e.name COLLATE NOCASE",
        )?;
        let v = stmt
            .query_map(params![spell], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Spell names for a set of ids, for linking what an AA casts.
    pub fn spell_names_by_id(&self, ids: &[i64]) -> Result<std::collections::HashMap<i64, String>> {
        let mut out = std::collections::HashMap::new();
        let mut stmt = self.conn.prepare("SELECT name FROM spells WHERE id = ?1")?;
        for id in ids {
            if let Some(n) = stmt.query_row(params![id], |r| r.get::<_, String>(0)).optional()? {
                out.insert(*id, n);
            }
        }
        Ok(out)
    }

    /// Every collected AA, ranks included, in the game's own order.
    pub fn aa_collected(&self) -> Result<Vec<AaAbility>> {
        let mut out: Vec<AaAbility> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT id, name, classes, max_rank, type, timer, ord, activated
               FROM aa_abilities ORDER BY ord, name")?;
        for row in stmt.query_map([], |r| {
            Ok(AaAbility {
                id: r.get(0)?, name: r.get(1)?, classes: r.get(2)?, max_rank: r.get(3)?,
                r#type: r.get(4)?, timer: r.get(5)?, order: r.get(6)?, activated: r.get(7)?,
                ranks: Vec::new(),
            })
        })? {
            out.push(row?);
        }
        let mut idx: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
        for (i, a) in out.iter().enumerate() {
            idx.insert(a.id, i);
        }
        let mut stmt = self.conn.prepare(
            "SELECT aa, rank, rank_id, level, cost, total_cost, recast, spell, timer,
                    requires, effects, description FROM aa_ranks ORDER BY aa, rank")?;
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, AaRank {
                rank: r.get(1)?, id: r.get(2)?, level: r.get(3)?, cost: r.get(4)?,
                total_cost: r.get(5)?, recast: r.get(6)?, spell: r.get(7)?, timer: r.get(8)?,
                requires: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
                effects: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
                description: r.get(11)?,
                name: String::new(),
                inferred: false,
            }))
        })? {
            let (aa, rank) = row?;
            if let Some(&i) = idx.get(&aa) {
                out[i].ranks.push(rank);
            }
        }
        Ok(merge_item_aa_families(out))
    }

    /// Replace every quest kill and kill-step creature spot with the file's.
    pub fn load_task_kills(&mut self, file: &TaskKillFile) -> Result<(usize, usize)> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM quest_kills", [])?;
        tx.execute("DELETE FROM npc_spots", [])?;
        tx.execute("DELETE FROM quest_npcs", [])?;
        for t in &file.targets {
            if t.quest.trim().is_empty() || t.npc.trim().is_empty() || t.step == 0 {
                continue;
            }
            tx.execute(
                "INSERT INTO quest_npcs (quest_key, quest, step, npc, npc_key)
                 VALUES (?1,?2,?3,?4,?5)",
                params![key(&t.quest), t.quest.trim(), t.step, t.npc.trim(), key(&t.npc)],
            )?;
        }
        tx.execute("DELETE FROM npc_levels", [])?;
        for l in &file.levels {
            if l.npc.trim().is_empty() || l.zone_short.trim().is_empty() || l.level <= 0 {
                continue;
            }
            tx.execute(
                "INSERT INTO npc_levels (npc, npc_key, zone_short, level, seen)
                 VALUES (?1,?2,?3,?4,?5)",
                params![l.npc.trim(), key(&l.npc), l.zone_short.trim(), l.level, l.seen.max(1)],
            )?;
        }
        let (mut k, mut sp) = (0, 0);
        for r in &file.kills {
            if r.quest.trim().is_empty() || r.npc.trim().is_empty() || r.step == 0 {
                continue;
            }
            k += tx.execute(
                "INSERT INTO quest_kills
                 (quest_key, quest, step, target, npc, npc_key, zone, x, y, z, seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![key(&r.quest), r.quest.trim(), r.step, r.target.trim(), r.npc.trim(),
                        key(&r.npc), r.zone.trim(), r.x, r.y, r.z, r.seen.max(1)],
            )?;
        }
        for r in &file.spots {
            if r.npc.trim().is_empty() || r.zone_short.trim().is_empty() {
                continue;
            }
            sp += tx.execute(
                "INSERT INTO npc_spots (npc, npc_key, zone_short, x, y, z, how, seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![r.npc.trim(), key(&r.npc), r.zone_short.trim(), r.x, r.y, r.z,
                        r.how, r.seen.max(1)],
            )?;
        }
        tx.commit()?;
        Ok((k, sp))
    }

    /// The levels a creature was seen spawning at, every zone.
    pub fn npc_levels(&self, npc: &str) -> Result<Vec<NpcLevel>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.npc, l.zone_short, l.level, l.seen,
                    COALESCE((SELECT MIN(z.zone) FROM zone_shortnames z
                               WHERE z.zone_short = l.zone_short), '')
             FROM npc_levels l WHERE l.npc_key = ?1
             ORDER BY l.zone_short, l.level")?;
        let rows = stmt.query_map(params![key(npc)], |r| {
            Ok(NpcLevel { npc: r.get(0)?, zone_short: r.get(1)?, level: r.get(2)?, seen: r.get(3)?,
                          zone: r.get(4)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace the first-seen times with the file's.
    pub fn load_first_seen(&mut self, file: &FirstSeenFile) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM first_seen", [])?;
        let mut n = 0;
        for (kind, rows) in [("item", &file.items), ("recipe", &file.recipes), ("quest", &file.quests)] {
            for r in rows {
                if r.name.trim().is_empty() || r.first_seen <= 0 {
                    continue;
                }
                n += tx.execute(
                    "INSERT INTO first_seen (kind, name_key, skill_key, first_seen) VALUES (?1,?2,?3,?4)
                     ON CONFLICT (kind, name_key, skill_key)
                     DO UPDATE SET first_seen = MIN(first_seen, excluded.first_seen)",
                    params![kind, key(&r.name), key(&r.skill), r.first_seen],
                )?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// When the collector first met each quest, by name key.
    pub fn quest_first_seen(&self) -> Result<std::collections::HashMap<String, i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT name_key, first_seen FROM first_seen WHERE kind = 'quest'")?;
        let v = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Replace the event calendar with the file's.
    pub fn load_calendar(&mut self, file: &crate::calendar::CalendarFile) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM calendar", [])?;
        let mut n = 0;
        for e in &file.entries {
            if e.name.trim().is_empty() {
                continue;
            }
            n += tx.execute(
                "INSERT OR REPLACE INTO calendar (id, event, name, category, kind, tz, start, \"end\")
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![e.id, e.event, e.name.trim(), e.category, e.kind, e.tz,
                        serde_json::to_string(&e.start)?, serde_json::to_string(&e.end)?],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Every calendar entry.
    pub fn calendar(&self) -> Result<Vec<crate::calendar::CalendarEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, event, name, category, kind, tz, start, \"end\" FROM calendar ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?,
                r.get::<_, String>(6)?, r.get::<_, String>(7)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter_map(|(id, event, name, category, kind, tz, s, e)| {
            Some(crate::calendar::CalendarEntry {
                id, event, name, category, kind, tz,
                start: serde_json::from_str(&s).ok()?,
                end: serde_json::from_str(&e).ok()?,
            })
        }).collect())
    }

    /// Replace every zone point and zone-point door with the file's.
    pub fn load_zone_links(&mut self, file: &ZoneLinkFile) -> Result<(usize, usize)> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM zone_points", [])?;
        tx.execute("DELETE FROM zone_doors", [])?;
        tx.execute("DELETE FROM zone_teleports", [])?;
        for t in &file.teleports {
            if t.zone_short.trim().is_empty() || t.to_zone.trim().is_empty() || t.npc.trim().is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO zone_teleports (zone_short, npc, to_zone, to_zone_short, phrase)
                 VALUES (?1,?2,?3,?4,?5)",
                params![t.zone_short.trim(), t.npc.trim(), t.to_zone.trim(),
                        t.to_zone_short.trim(), t.phrase.trim()],
            )?;
        }
        let (mut p, mut d) = (0, 0);
        for r in &file.points {
            if r.zone_short.trim().is_empty() || r.to_zone.trim().is_empty() {
                continue;
            }
            p += tx.execute(
                "INSERT INTO zone_points (zone_short, idx, to_zone, to_zone_short, x, y, z)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![r.zone_short.trim(), r.index, r.to_zone.trim(), r.to_zone_short.trim(),
                        r.x, r.y, r.z],
            )?;
        }
        for r in &file.doors {
            if r.zone_short.trim().is_empty() || r.to_zone.trim().is_empty() {
                continue;
            }
            d += tx.execute(
                "INSERT INTO zone_doors (zone_short, model, point, to_zone, to_zone_short, x, y, z)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![r.zone_short.trim(), r.model.trim(), r.point, r.to_zone.trim(),
                        r.to_zone_short.trim(), r.x, r.y, r.z],
            )?;
        }
        tx.commit()?;
        Ok((p, d))
    }

    /// The NPCs in a zone that teleport you elsewhere, by short name.
    pub fn zone_teleports(&self, zone_short: &str) -> Result<Vec<ZoneTeleport>> {
        let mut stmt = self.conn.prepare(
            "SELECT zone_short, npc, to_zone, to_zone_short, phrase FROM zone_teleports
             WHERE zone_short = ?1 ORDER BY to_zone, npc")?;
        let v = stmt.query_map(params![zone_short], |r| {
            Ok(ZoneTeleport { zone_short: r.get(0)?, npc: r.get(1)?, to_zone: r.get(2)?,
                              to_zone_short: r.get(3)?, phrase: r.get(4)? })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// A zone's points and the doors that lead through them, by short name.
    pub fn zone_links(&self, zone_short: &str) -> Result<(Vec<ZonePoint>, Vec<ZoneDoor>)> {
        let mut stmt = self.conn.prepare(
            "SELECT zone_short, idx, to_zone, to_zone_short, x, y, z FROM zone_points
             WHERE zone_short = ?1 ORDER BY to_zone, idx")?;
        let points = stmt.query_map(params![zone_short], |r| {
            Ok(ZonePoint { zone_short: r.get(0)?, index: r.get(1)?, to_zone: r.get(2)?,
                           to_zone_short: r.get(3)?, x: r.get(4)?, y: r.get(5)?, z: r.get(6)? })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = self.conn.prepare(
            "SELECT zone_short, model, point, to_zone, to_zone_short, x, y, z FROM zone_doors
             WHERE zone_short = ?1 ORDER BY to_zone, point")?;
        let doors = stmt.query_map(params![zone_short], |r| {
            Ok(ZoneDoor { zone_short: r.get(0)?, model: r.get(1)?, point: r.get(2)?,
                          to_zone: r.get(3)?, to_zone_short: r.get(4)?, x: r.get(5)?,
                          y: r.get(6)?, z: r.get(7)? })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((points, doors))
    }

    /// Whether eqdb has a page for the zone of this display name.
    pub fn zone_has_page(&self, name: &str) -> Result<bool> {
        let k = key(name);
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM creatures WHERE zone_key = ?1)
                 OR EXISTS(SELECT 1 FROM drop_zones WHERE zone_key = ?1)
                 OR EXISTS(SELECT 1 FROM vendors WHERE lower(zone) = ?1)
                 OR EXISTS(SELECT 1 FROM zone_shortnames WHERE zone_key = ?1
                           AND zone_short IN (SELECT zone_short FROM zone_points))",
            params![k], |r| r.get(0))?)
    }

    /// The kills a quest's kill steps counted.
    pub fn quest_kills(&self, quest: &str) -> Result<Vec<TaskKill>> {
        let mut stmt = self.conn.prepare(
            "SELECT quest, step, target, npc, zone, x, y, z, seen FROM quest_kills
             WHERE quest_key = ?1 ORDER BY step, npc_key")?;
        let rows = stmt.query_map(params![key(quest)], |r| {
            Ok(TaskKill {
                quest: r.get(0)?, step: r.get(1)?, target: r.get(2)?, npc: r.get(3)?,
                zone: r.get(4)?, x: r.get(5)?, y: r.get(6)?, z: r.get(7)?, seen: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The achievements an item is a step of: a collection the item is a
    /// piece of, or an achievement that asks for it. With the other steps,
    /// so a page can list the rest of the set.
    pub fn item_achievements(&self, item: &str) -> Result<Vec<ItemAchievement>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT a.id, a.name, a.description, a.points, a.path
               FROM achievement_steps s JOIN achievement_catalogue a ON a.id = s.achievement
              WHERE lower(s.text) = ?1
                AND (s.kind = 'item' OR (s.kind = 'task' AND a.path LIKE '%\"Collections\"%'))
              ORDER BY a.name")?;
        let rows: Vec<(i64, String, String, i64, String)> = stmt
            .query_map(params![key(item)], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (id, name, description, points, path) in rows {
            let mut st = self.conn.prepare(
                "SELECT text FROM achievement_steps WHERE achievement = ?1 ORDER BY seq")?;
            let steps: Vec<String> = st.query_map(params![id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            out.push(ItemAchievement {
                name, description, points,
                path: serde_json::from_str(&path).unwrap_or_default(),
                steps,
            });
        }
        Ok(out)
    }

    /// The NPCs a quest's steps name, as (step, name).
    pub fn quest_step_npcs(&self, quest: &str) -> Result<Vec<(u32, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT step, npc FROM quest_npcs WHERE quest_key = ?1 ORDER BY step")?;
        let rows = stmt.query_map(params![key(quest)], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The quest steps a creature or NPC takes part in: kills that counted
    /// for a step, and steps that name it. Its display name too, from either.
    pub fn npc_quest_steps(&self, npc: &str) -> Result<(Option<String>, Vec<NpcQuestStep>)> {
        let k = key(npc);
        let mut out: Vec<NpcQuestStep> = Vec::new();
        let mut name = None;
        let mut stmt = self.conn.prepare(
            "SELECT MIN(npc), MIN(quest), step, COUNT(*) FROM quest_kills WHERE npc_key = ?1
             GROUP BY quest_key, step ORDER BY lower(MIN(quest)), step")?;
        for r in stmt.query_map(params![k], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, u32>(2)?, r.get::<_, u32>(3)?))
        })? {
            let (n, quest, step, kills) = r?;
            name.get_or_insert(n);
            out.push(NpcQuestStep { quest, step, role: "kill".into(), kills });
        }
        let mut stmt = self.conn.prepare(
            "SELECT MIN(npc), MIN(quest), step FROM quest_npcs WHERE npc_key = ?1
             GROUP BY quest_key, step ORDER BY lower(MIN(quest)), step")?;
        for r in stmt.query_map(params![k], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, u32>(2)?))
        })? {
            let (n, quest, step) = r?;
            name.get_or_insert(n);
            if !out.iter().any(|o| o.quest == quest && o.step == step) {
                out.push(NpcQuestStep { quest, step, role: "named".into(), kills: 0 });
            }
        }
        Ok((name, out))
    }

    /// Where a creature stands in one zone (by short name).
    pub fn npc_spawn_spots(&self, npc: &str, zone_short: &str) -> Result<Vec<NpcSpawnSpot>> {
        let mut stmt = self.conn.prepare(
            "SELECT npc, zone_short, x, y, z, how, seen FROM npc_spots
             WHERE npc_key = ?1 AND zone_short = ?2")?;
        let rows = stmt.query_map(params![key(npc), zone_short], |r| {
            Ok(NpcSpawnSpot {
                npc: r.get(0)?, zone_short: r.get(1)?, x: r.get(2)?, y: r.get(3)?,
                z: r.get(4)?, how: r.get(5)?, seen: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace every task step location with the file's.
    pub fn load_task_locations(&mut self, file: &TaskLocationFile) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM quest_locations", [])?;
        let mut n = 0;
        for p in &file.points {
            if p.quest.trim().is_empty() || p.zone.trim().is_empty() || p.step == 0 {
                continue;
            }
            n += tx.execute(
                "INSERT INTO quest_locations
                 (quest_key, quest, step, text, zone, zone_key, x, y, z, src, seen)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![key(&p.quest), p.quest.trim(), p.step, p.text.trim(), p.zone.trim(),
                        key(&p.zone), p.x, p.y, p.z, p.from, p.seen.max(1)],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    fn task_locations_where(&self, pred: &str, arg: &str) -> Result<Vec<TaskLocation>> {
        let sql = format!(
            "SELECT quest, step, text, zone, x, y, z, src, seen FROM quest_locations
             WHERE {pred} ORDER BY lower(quest), step, x, y");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![arg], |r| {
            Ok(TaskLocation {
                quest: r.get(0)?, step: r.get(1)?, text: r.get(2)?, zone: r.get(3)?,
                x: r.get(4)?, y: r.get(5)?, z: r.get(6)?, from: r.get(7)?, seen: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Where a quest's steps were done.
    pub fn quest_locations(&self, quest: &str) -> Result<Vec<TaskLocation>> {
        self.task_locations_where("quest_key = ?1", &key(quest))
    }

    /// Every task step done in a zone, over all quests. A mission run in an
    /// instance is filed under the zone it copies, so it is here too.
    pub fn zone_task_locations(&self, zone: &str) -> Result<Vec<TaskLocation>> {
        self.task_locations_where("zone_key = ?1", &key(zone))
    }

    pub fn load_recipe_expansions(&mut self, file: &RecipeExpansionFile) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM recipe_expansions", [])?;
        let mut n = 0;
        for r in &file.recipes {
            if r.product.trim().is_empty() || r.expansion.trim().is_empty() {
                continue;
            }
            n += tx.execute(
                "INSERT OR REPLACE INTO recipe_expansions (product_key, skill_key, expansion)
                 VALUES (?1, ?2, ?3)",
                params![key(&r.product), key(&r.skill), r.expansion.trim()],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn ingest_patches(&mut self, file: &PatchFile) -> Result<(usize, usize)> {
        check_game_tag(&file.game, "patch history")?;
        let tx = self.conn.transaction()?;
        let (mut patches, mut changes) = (0usize, 0usize);
        for p in &file.patches {
            tx.execute(
                "INSERT OR REPLACE INTO patches
                 (label, date, previous, files_changed, files_added,
                 files_removed)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![p.label, p.date, p.previous, p.files_changed,
                        p.files_added, p.files_removed],
            )?;
            patches += 1;
            // The patch's own rows, and only its own. A re-import that says
            // less than last time should leave less behind, or a change
            // corrected in the asset would live on in the database.
            tx.execute(
                "DELETE FROM patch_spells WHERE label = ?1",
                params![p.label],
            )?;
            // `seq` is the change's position in the spell's own list, not a
            // counter per field. It only has to be unique within the key and
            // to rise in the order the diff rendered them, and the list index
            // is both — a spell whose description and twelve effect slots
            // moved gets 0 for the description and 1..12 for the slots, which
            // reads back grouped by field and in order within each.
            let put = |id: i64, name: &str, kind: &str, field: &str, seq: i64, said: &str| {
                tx.execute(
                    "INSERT OR REPLACE INTO patch_spells
                     (label, spell_id, name, kind, field, seq, said)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![p.label, id, name, kind, field, seq, said],
                )
            };
            for s in &p.spells_added {
                put(s.id, &s.name, "added", "", 0, "")?;
                changes += 1;
            }
            for s in &p.spells_removed {
                put(s.id, &s.name, "removed", "", 0, "")?;
                changes += 1;
            }
            for s in &p.spells_changed {
                for (i, c) in s.changes.iter().enumerate() {
                    put(s.id, &s.name, "changed", &c.field, i as i64, &c.said)?;
                    changes += 1;
                }
            }
        }
        tx.commit()?;
        Ok((patches, changes))
    }

    /// Every patch that has been compared, newest first.
    pub fn patches(&self) -> Result<Vec<PatchView>> {
        self.patches_where("", "")
    }

    /// One patch, by its date — which is how a reader refers to it — or by
    /// the snapshot label, which is how the asset does.
    pub fn patch(&self, date: &str) -> Result<Option<PatchView>> {
        Ok(self
            .patches_where("AND (date = ?1 OR label = ?1)", date)?
            .into_iter()
            .next())
    }

    fn patches_where(&self, pred: &str, arg: &str) -> Result<Vec<PatchView>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT label, date, previous, files_changed, files_added, files_removed
             FROM patches WHERE 1 = 1 {pred}
             ORDER BY date DESC, label DESC"
        ))?;
        let read = |r: &rusqlite::Row| -> rusqlite::Result<PatchView> {
            Ok(PatchView {
                label: r.get(0)?,
                date: r.get(1)?,
                previous: r.get(2)?,
                files_changed: r.get(3)?,
                files_added: r.get(4)?,
                files_removed: r.get(5)?,
                ..Default::default()
            })
        };
        let rows: Vec<PatchView> = if pred.is_empty() {
            stmt.query_map([], read)?.collect::<rusqlite::Result<_>>()?
        } else {
            stmt.query_map(params![arg], read)?.collect::<rusqlite::Result<_>>()?
        };
        let mut out = Vec::with_capacity(rows.len());
        for mut p in rows {
            self.fill_patch(&mut p)?;
            out.push(p);
        }
        Ok(out)
    }

    /// What one patch did to spells, sorted the way a page reads it.
    fn fill_patch(&self, p: &mut PatchView) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "SELECT spell_id, name, kind, field, said FROM patch_spells
             WHERE label = ?1 ORDER BY name, field, seq",
        )?;
        // Folded by spell rather than left one row a field, so a spell whose
        // mana and level both moved is one line of the table with two things
        // said on it, which is how somebody reading a patch note thinks of it.
        let mut changed: BTreeMap<i64, (String, Vec<(String, String)>)> = BTreeMap::new();
        for row in stmt.query_map(params![p.label], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (id, name, kind, field, said) = row?;
            match kind.as_str() {
                "added" => p.added.push((id, name)),
                "removed" => p.removed.push((id, name)),
                _ => changed
                    .entry(id)
                    .or_insert_with(|| (name, Vec::new()))
                    .1
                    .push((field, said)),
            }
        }
        p.changed = changed
            .into_iter()
            .map(|(id, (name, cs))| (id, name, cs))
            .collect();
        p.changed.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(())
    }

    /// What every patch did to one spell, newest first.
    ///
    /// The point of writing patches down: a spell page can say what it used
    /// to be, which no snapshot on disk is required to answer.
    pub fn spell_history(&self, id: u32) -> Result<Vec<SpellChange>> {
        let mut stmt = self.conn.prepare(
            "SELECT p.date, p.label, s.kind, s.field, s.said
             FROM patch_spells s
             JOIN patches p ON p.label = s.label
             WHERE s.spell_id = ?1
             ORDER BY p.date DESC, s.field, s.seq",
        )?;
        let v = stmt
            .query_map(params![id as i64], |r| {
                let kind: String = r.get(2)?;
                let field: String = r.get(3)?;
                let said: String = r.get(4)?;
                Ok(SpellChange {
                    date: r.get(0)?,
                    label: r.get(1)?,
                    field: if kind == "changed" { field } else { kind.clone() },
                    said: if kind == "changed" {
                        said
                    } else if kind == "added" {
                        "added to the game".into()
                    } else {
                        "removed from the game".into()
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
}

/// The value of a Roman numeral, for the ones AA names end in.
fn roman_value(s: &str) -> Option<i64> {
    if s.is_empty() || !s.chars().all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C')) {
        return None;
    }
    let v = |c: char| match c { 'I' => 1, 'V' => 5, 'X' => 10, 'L' => 50, _ => 100 };
    let cs: Vec<i64> = s.chars().map(v).collect();
    let mut n = 0;
    for (i, x) in cs.iter().enumerate() {
        if cs.get(i + 1).is_some_and(|y| y > x) { n -= x } else { n += x }
    }
    Some(n)
}

/// "Item: Form of Endurance III" -> ("Item: Form of Endurance", 3).
pub fn item_aa_family(name: &str) -> Option<(&str, i64)> {
    if !name.starts_with("Item: ") {
        return None;
    }
    numbered_name(name).filter(|(base, _)| base.len() > "Item: ".len())
}

/// A name ending in a Roman numeral, split: ("Mythic Glyph of Dragon Scales", 4).
pub fn numbered_name(name: &str) -> Option<(&str, i64)> {
    let (base, num) = name.rsplit_once(' ')?;
    let n = roman_value(num)?;
    (!base.is_empty()).then_some((base, n))
}

/// The family an AA folds into, and the rank it is there: the "Item:" AAs,
/// and any one-rank ability named with a numeral ("Mythic Glyph of Dragon
/// Scales IV"), which the game sends as a separate ability per rank.
pub fn aa_family(a: &AaAbility) -> Option<(&str, i64)> {
    if let Some(f) = item_aa_family(&a.name) {
        return Some(f);
    }
    if a.max_rank == 1 {
        return numbered_name(&a.name);
    }
    None
}

/// Roman numerals for AA rank names, 1..=399.
pub fn roman(mut n: i64) -> String {
    let mut out = String::new();
    for (v, s) in [(100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

/// Fold the AAs the game sends as one ability per rank (see `aa_family`)
/// into one ability per family. A family is the name without its numeral, within
/// one tab and class set; each rank keeps its own name in `AaRank::name`,
/// since that is the spell an item's clicky casts.
pub fn merge_item_aa_families(v: Vec<AaAbility>) -> Vec<AaAbility> {
    let mut out: Vec<AaAbility> = Vec::with_capacity(v.len());
    let mut at: std::collections::HashMap<(String, i64, i64), usize> = Default::default();
    for mut a in v {
        let Some((base, n)) = aa_family(&a) else {
            out.push(a);
            continue;
        };
        let base = base.to_string();
        // A one-rank ability is rank 1 of itself; in the family it is the
        // rank its numeral says.
        let renumber = a.max_rank == 1;
        if renumber {
            a.max_rank = n;
        }
        for r in &mut a.ranks {
            r.name = a.name.clone();
            if renumber {
                r.rank = n;
            }
        }
        match at.get(&(base.clone(), a.classes, a.r#type)) {
            Some(&i) => {
                let f = &mut out[i];
                f.ranks.append(&mut a.ranks);
                f.max_rank = f.max_rank.max(a.max_rank);
                f.activated |= a.activated;
                if a.id < f.id { f.id = a.id; f.order = a.order; }
            }
            None => {
                at.insert((base.clone(), a.classes, a.r#type), out.len());
                a.name = base;
                out.push(a);
            }
        }
    }
    for a in &mut out {
        a.ranks.sort_by_key(|r| (r.rank, r.id));
    }
    out
}

#[cfg(test)]
mod item_aa_tests {
    use super::*;

    fn aa(id: i64, name: &str, rank: i64) -> AaAbility {
        AaAbility {
            id, name: name.into(), classes: 131070, max_rank: 35, r#type: 4,
            ranks: vec![AaRank { rank, ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn folds_one_rank_glyphs() {
        let mut g2 = aa(30002, "Mythic Glyph of Dragon Scales II", 1);
        g2.max_rank = 1;
        let mut g1 = aa(30001, "Mythic Glyph of Dragon Scales I", 1);
        g1.max_rank = 1;
        let v = merge_item_aa_families(vec![g2, g1]);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].name, "Mythic Glyph of Dragon Scales");
        assert_eq!(v[0].ranks.iter().map(|r| r.rank).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(v[0].max_rank, 2);
        assert_eq!(roman(29), "XXIX");
        assert_eq!(roman(4), "IV");
    }

    #[test]
    fn numerals() {
        assert_eq!(item_aa_family("Item: Form of Endurance XXIX"), Some(("Item: Form of Endurance", 29)));
        assert_eq!(item_aa_family("Item: Form of Endurance IV"), Some(("Item: Form of Endurance", 4)));
        assert_eq!(item_aa_family("Item: Ancient Power"), None);
        assert_eq!(item_aa_family("Twisted Shank"), None);
    }

    #[test]
    fn folds_ranks_into_one() {
        let v = merge_item_aa_families(vec![
            aa(20402, "Item: Form of Endurance III", 3),
            aa(20400, "Item: Form of Endurance I", 1),
            aa(5021, "Twisted Shank", 34),
            aa(20500, "Item: Ancient Power", 1),
        ]);
        assert_eq!(v.len(), 3);
        let f = v.iter().find(|a| a.name == "Item: Form of Endurance").unwrap();
        assert_eq!(f.id, 20400);
        assert_eq!(f.ranks.iter().map(|r| r.rank).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(f.ranks[1].name, "Item: Form of Endurance III");
        assert!(v.iter().any(|a| a.name == "Item: Ancient Power" && a.ranks[0].name.is_empty()));
    }
}
