//! Load a contribution bundle into the site database.
//!
//! Ingest is a substitution, not an addition: everything the bundle's
//! contributor previously asserted is removed and replaced by what the bundle
//! says. Running this twice on the same file is therefore free, and running
//! it on a fresher export from the same machine is the intended way to update
//! — see [`eqdb_core::store`] for why adding instead would double-count.
//!
//! ```text
//! eqdb-ingest bundle.json --db eqdb.sqlite
//! ```
//!
//! `--spells` loads the game's own spell database instead of a bundle. It is
//! the same command because it writes to the same place, but it is not the
//! same kind of thing: a bundle is one person's observations and is keyed on
//! them, while the spell file ships with the client and is identical on every
//! machine. There is nobody to attribute it to and nothing to reconcile, so
//! it replaces per game rather than per contributor.
//!
//! `--patches` is the one load that adds instead of replacing. What a patch
//! changed is established by diffing two snapshots of the client, and the
//! snapshots are pruned once the answer is written down — so the table is the
//! only copy of that history and clearing it would lose it for good.

use anyhow::{Context, Result};
use eqdb_core::bundle::Bundle;
use eqdb_core::{fmt, Store};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("eqdb-ingest: {e:#}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: eqdb-ingest BUNDLE.json [--db PATH] [--dry-run]
       eqdb-ingest --spells SPELLS.json [--db PATH]
       eqdb-ingest --factions FACTIONS.json [--db PATH]
       eqdb-ingest --achievements ACHIEVEMENTS.json [--db PATH]
       eqdb-ingest --items ITEMS.json [--db PATH]
       eqdb-ingest --patches PATCHES.json [--db PATH]
       eqdb-ingest --recipe-expansions RECIPE-EXPANSIONS.json [--db PATH]
       eqdb-ingest --task-locations TASKLOCS.json [--db PATH]
       eqdb-ingest --task-kills TASKKILLS.json [--db PATH]
       eqdb-ingest --zone-links ZONELINKS.json [--db PATH]
       eqdb-ingest --calendar CALENDAR.json [--db PATH]
       eqdb-ingest --first-seen FIRSTSEEN.json [--db PATH]
       eqdb-ingest --forget CONTRIBUTOR [--db PATH] [--dry-run]
       eqdb-ingest --releases
       eqdb-ingest --publish QUEST [--publish QUEST ...]

  --db PATH        site database [default eqdb.sqlite, or $EQDB_DATABASE]
  --dry-run        read and validate the bundle, then change nothing
  --releases       list every quest and whether it is published
  --publish NAME   release one quest. Quests are held back until this is run
                   for them, so work can go in and be shown later. The mark
                   lives apart from the quest, so re-sending the bundle it
                   came in does not undo it.
  --unpublish NAME take one back
  --forget NAME    remove everything a contributor asserted, as though they
                   had never contributed. Not the same as sending an empty
                   bundle: it clears the ledger row too, so nothing still
                   names them. Only right when what they asserted is wrong
                   rather than merely duplicated -- anything they knew that
                   nobody else does has to be folded into a real source
                   first, because this cannot put it back. --dry-run counts
                   the rows without deleting them.
  --spells PATH    load the game's spell database from tools/import-spells.py
                   instead of a bundle; replaces that game's spells wholesale
  --factions PATH  load the client's faction tables from
                   tools/import-faction-client.py; replaces that game's
                   factions wholesale
  --achievements PATH
                   load the client's achievement tables from
                   tools/import-achievements-client.py; replaces that game's
                   achievements wholesale
  --aa-collected PATH
                   collected-aa.json from tools/import-aa-collected.py: the AA
                   ranks the collector read from the game; replaces them
  --task-kills PATH
                   collected-taskkills.json from tools/import-collected.py:
                   quest kill steps, their creatures' spots and levels;
                   replaces them
  --zone-links PATH
                   collected-zonelinks.json from tools/import-collected.py:
                   where each zone point leads and the doors that use one;
                   replaces them
  --calendar PATH  collected-calendar.json from tools/import-collected.py:
                   the game's event calendar; replaces it
  --first-seen PATH
                   collected-firstseen.json from tools/import-collected.py:
                   when the collector first met each item, recipe and quest,
                   for the front page's recently added; replaces them
  --task-locations PATH
                   collected-tasklocs.json from tools/import-collected.py:
                   where each task step was done; replaces it wholesale
  --recipe-expansions PATH
                   which expansion each recipe arrived in, as
                   assets/recipe-expansions.json from
                   tools/import-recipe-expansions.py; replaces it wholesale
  --patches PATH   what each patch changed, as assets/patches.json from
                   tools/import-patches.py. Additive, unlike the loaders
                   above: a patch that happened stays happened, and
                   re-reading the file replaces only the patches it names.
  --items PATH     load an item catalogue from
                   tools/import-item-catalogue.py as reference. Nothing in it
                   is published on its own: a row is shown only for an item
                   eqdb has met through a dump, a tooltip or a log

Each of the catalogue loads reads what the client says exists rather than what
anybody saw, so each load replaces what the last one said wholesale rather
than adding to it. --patches is the exception that proves it: a patch is not a
statement of the present but a record of the past, so it accumulates."
    );
    std::process::exit(2)
}

fn run() -> Result<()> {
    let mut path: Option<PathBuf> = None;
    let mut db = std::env::var("EQDB_DATABASE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("eqdb.sqlite"));
    let mut dry = false;
    let mut spells: Option<PathBuf> = None;
    let mut factions: Option<PathBuf> = None;
    let mut achievements: Option<PathBuf> = None;
    let mut items: Option<PathBuf> = None;
    let mut patches: Option<PathBuf> = None;
    let mut recipe_expansions: Option<PathBuf> = None;
    let mut task_locations: Option<PathBuf> = None;
    let mut task_kills: Option<PathBuf> = None;
    let mut zone_links: Option<PathBuf> = None;
    let mut calendar: Option<PathBuf> = None;
    let mut first_seen: Option<PathBuf> = None;
    let mut aa_collected: Option<PathBuf> = None;
    let mut publish: Vec<(String, bool)> = Vec::new();
    let mut releases = false;
    let mut forget: Option<String> = None;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--db" => db = PathBuf::from(it.next().unwrap_or_else(|| usage())),
            "--spells" => spells = Some(PathBuf::from(it.next().unwrap_or_else(|| usage()))),
            "--factions" => factions = Some(PathBuf::from(it.next().unwrap_or_else(|| usage()))),
            "--items" => items = Some(PathBuf::from(it.next().unwrap_or_else(|| usage()))),
            "--patches" => patches = Some(PathBuf::from(it.next().unwrap_or_else(|| usage()))),
            "--recipe-expansions" => {
                recipe_expansions = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--aa-collected" => {
                aa_collected = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--task-kills" => {
                task_kills = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--zone-links" => {
                zone_links = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--first-seen" => {
                first_seen = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--calendar" => {
                calendar = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--task-locations" => {
                task_locations = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--achievements" => {
                achievements = Some(PathBuf::from(it.next().unwrap_or_else(|| usage())))
            }
            "--publish" => {
                publish.push((it.next().unwrap_or_else(|| usage()), true))
            }
            "--unpublish" => {
                publish.push((it.next().unwrap_or_else(|| usage()), false))
            }
            "--forget" => forget = Some(it.next().unwrap_or_else(|| usage())),
            "--releases" => releases = true,
            "--dry-run" => dry = true,
            "-h" | "--help" => usage(),
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => usage(),
        }
    }
    if let Some(who) = forget {
        return forget_contributor(&db, &who, dry);
    }
    if releases || !publish.is_empty() {
        return release(&db, &publish, releases);
    }
    if let Some(p) = patches {
        return load_patches(&p, &db);
    }
    if let Some(p) = aa_collected {
        return load_aa_collected(&p, &db);
    }
    if let Some(p) = task_kills {
        return load_task_kills(&p, &db);
    }
    if let Some(p) = zone_links {
        return load_zone_links(&p, &db);
    }
    if let Some(p) = calendar {
        return load_calendar(&p, &db);
    }
    if let Some(p) = first_seen {
        let bytes = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
        let file: eqdb_core::store::FirstSeenFile = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing {} as first-seen times", p.display()))?;
        let n = Store::open(&db)?.load_first_seen(&file)?;
        println!("loaded {} first-seen time(s)", fmt::count(n as u64));
        return Ok(());
    }
    if let Some(p) = task_locations {
        return load_task_locations(&p, &db);
    }
    if let Some(p) = recipe_expansions {
        return load_recipe_expansions(&p, &db);
    }
    if let Some(p) = items {
        return load_item_catalogue(&p, &db);
    }
    if let Some(p) = factions {
        return load_factions(&p, &db);
    }
    if let Some(p) = achievements {
        return load_achievements(&p, &db);
    }
    if let Some(p) = spells {
        return load_spells(&p, &db);
    }
    let Some(path) = path else { usage() };

    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let bundle: Bundle = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as a contribution bundle", path.display()))?;
    bundle.check_version()?;

    // The bundle's identity is its content, so re-ingesting a file that has
    // not changed is visibly the same bundle rather than a new one.
    let id = fmt::short_hex(&Sha256::digest(&bytes));

    println!(
        "{} from {} ({}), generated {}",
        id,
        bundle.contributor,
        bundle.generator,
        fmt::datetime(bundle.generated_at)
    );
    println!("  {}", bundle.summary());

    if dry {
        println!("  dry run: nothing written");
        return Ok(());
    }

    let mut store = Store::open(&db)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let stats = store.ingest(&bundle, &id, now)?;

    println!(
        "  replaced {} existing rows from {}",
        stats.replaced, bundle.contributor
    );
    println!(
        "  wrote {} drops, {} kill tallies, {} vendor prices, {} creatures, {} recipes, \
         {} quests, {} AAs, {} map markers",
        stats.drops, stats.kills, stats.vendors, stats.creatures, stats.recipes,
        stats.quests, stats.aa, stats.markers
    );
    // The bundle's count and the database's can differ legitimately — two
    // wiki rows for one ability merge into one — but silently is no way to
    // find out, so any shortfall is stated.
    let dropped = bundle.aa.len().saturating_sub(stats.aa);
    if dropped > 0 {
        println!(
            "  ({dropped} AA row(s) merged into an existing ability, \
             usually one shared by two classes)"
        );
    }

    let c = store.census()?;
    println!(
        "site now holds {} items, {} creatures, {} zones, {} recipes from {} contributor(s)",
        c.items, c.creatures, c.zones, c.recipes, c.contributors
    );
    Ok(())
}

/// Load an item catalogue as reference.
/// Release a quest, take one back, or show what is waiting.
///
/// Publishing is a decision rather than a report, so it is made here and
/// stored apart from the quest. Re-sending the bundle a quest came in does
/// not change it.
/// Take a contributor out of the database entirely.
///
/// Printed before and after, because this is the one operation here that
/// destroys observations rather than replacing them, and the count is the
/// only thing that can be checked afterwards.
fn forget_contributor(db: &std::path::Path, who: &str, dry: bool) -> Result<()> {
    let mut store = Store::open(db)?;
    let held: Vec<_> = store
        .contributors()?
        .into_iter()
        .filter(|c| c.contributor == who)
        .collect();
    if held.is_empty() {
        anyhow::bail!("no contributor named {who} in {}", db.display());
    }
    for c in &held {
        println!(
            "{} contributed {} update(s), last {}",
            c.contributor,
            c.updates,
            fmt::datetime(c.last_at)
        );
    }
    if dry {
        println!("  dry run: nothing removed");
        return Ok(());
    }
    let gone = store.forget(who)?;
    println!("  removed {gone} row(s); {who} is no longer a contributor");
    Ok(())
}

fn release(
    db: &std::path::Path,
    changes: &[(String, bool)],
    list: bool,
) -> Result<()> {
    let store = eqdb_core::store::Store::open(db)?;
    for (name, yes) in changes {
        let changed = store.publish_quest(name, *yes)?;
        let word = if *yes { "published" } else { "held back" };
        if changed {
            println!("{word}: {name}");
        } else {
            println!("already {word}: {name}");
        }
    }
    if list {
        let all = store.quest_release_list()?;
        let out = all.iter().filter(|(_, p)| *p).count();
        println!("{} of {} quests are published", out, all.len());
        for (name, published) in &all {
            println!("  [{}] {name}", if *published { "x" } else { " " });
        }
    }
    Ok(())
}

fn load_item_catalogue(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::ItemCatalogueFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as an item catalogue", path.display()))?;
    anyhow::ensure!(
        !file.items.is_empty(),
        "{} holds no items; refusing to replace the catalogue with nothing",
        path.display()
    );

    let mut store = Store::open(db)?;
    let n = store.load_item_catalogue(&file)?;
    let (shown, total) = store.catalogue_census()?;
    println!("loaded {} catalogue items for {}", fmt::count(n as u64), file.game);
    println!("  source: {}", file.source);
    println!(
        "  {} of {} are visible — the rest wait for eqdb to meet the item \
         in a dump, a tooltip or a log",
        fmt::count(shown.max(0) as u64),
        fmt::count(total.max(0) as u64)
    );
    Ok(())
}

/// Load the client's faction tables.
fn load_factions(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::FactionFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as a faction catalogue", path.display()))?;
    anyhow::ensure!(
        !file.factions.is_empty(),
        "{} holds no factions; refusing to replace the ones already loaded with nothing",
        path.display()
    );

    let mut store = Store::open(db)?;
    let n = store.load_factions(&file)?;
    let named = file.factions.iter().filter(|f| !f.name.is_empty()).count();
    let edges: usize = file.factions.iter().map(|f| f.affects.len()).sum();
    println!("loaded {} factions for {}", fmt::count(n as u64), file.game);
    println!(
        "  {} named, {} starting standing(s) by race, class or deity",
        fmt::count(named as u64),
        fmt::count(edges as u64)
    );
    Ok(())
}

/// Load the client's achievement tables.
fn load_achievements(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::AchievementFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as an achievement catalogue", path.display()))?;
    anyhow::ensure!(
        !file.achievements.is_empty(),
        "{} holds no achievements; refusing to replace the ones already loaded with nothing",
        path.display()
    );

    let mut store = Store::open(db)?;
    let n = store.load_achievements(&file)?;
    let steps: usize = file.achievements.iter().map(|a| a.components.len()).sum();
    let points: i64 = file.achievements.iter().map(|a| a.points).sum();
    println!("loaded {} achievements for {}", fmt::count(n as u64), file.game);
    println!(
        "  {} component(s), {} points in all",
        fmt::count(steps as u64),
        fmt::count(points.max(0) as u64)
    );
    Ok(())
}

/// Load the client's spell database.
fn load_spells(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::SpellFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as a spell file", path.display()))?;
    anyhow::ensure!(
        !file.spells.is_empty(),
        "{} holds no spells; refusing to replace the ones already loaded with nothing",
        path.display()
    );

    let mut store = Store::open(db)?;
    let n = store.load_spells(&file)?;
    let castable = file.spells.iter().filter(|s| !s.classes.is_empty()).count();
    let described = file.spells.iter().filter(|s| !s.description.is_empty()).count();
    println!("loaded {} spells for {}", fmt::count(n as u64), file.game);
    println!(
        "  {} castable by a player class, {} with the game's own description",
        fmt::count(castable as u64),
        fmt::count(described as u64)
    );
    Ok(())
}

/// The AA catalogue the collector read from the game. Reference, replaced wholesale.
fn load_aa_collected(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::AaCollectedFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as collected AAs", path.display()))?;
    let mut store = Store::open(db)?;
    let (a, r) = store.load_aa_collected(&file)?;
    println!("placed {} AA(s) with {} rank(s)", fmt::count(a as u64), fmt::count(r as u64));
    Ok(())
}

/// Quest kill steps and their creatures' spots. Reference, replaced wholesale.
fn load_task_kills(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::TaskKillFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as quest kills", path.display()))?;
    let mut store = Store::open(db)?;
    let (k, s) = store.load_task_kills(&file)?;
    println!("placed {} quest kill(s), {} creature spot(s) and {} creature level(s)",
             fmt::count(k as u64), fmt::count(s as u64), fmt::count(file.levels.len() as u64));
    Ok(())
}

/// Where zones' points lead and the doors that use them. Reference, replaced
/// wholesale.
fn load_zone_links(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::ZoneLinkFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as zone links", path.display()))?;
    let mut store = Store::open(db)?;
    let (p, d) = store.load_zone_links(&file)?;
    println!("placed {} zone point(s), {} door(s) that use one and {} NPC teleport(s)",
             fmt::count(p as u64), fmt::count(d as u64), fmt::count(file.teleports.len() as u64));
    Ok(())
}

/// The game's event calendar. Replaced wholesale.
fn load_calendar(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::calendar::CalendarFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as a calendar", path.display()))?;
    let mut store = Store::open(db)?;
    let n = store.load_calendar(&file)?;
    println!("loaded {} calendar entr(ies)", fmt::count(n as u64));
    Ok(())
}

/// Where each task step was done. Reference, replaced wholesale.
fn load_task_locations(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::TaskLocationFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as task locations", path.display()))?;
    let mut store = Store::open(db)?;
    let n = store.load_task_locations(&file)?;
    println!("placed {} task step location(s)", fmt::count(n as u64));
    Ok(())
}

/// Which expansion each recipe arrived in. Reference, replaced wholesale.
fn load_recipe_expansions(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::RecipeExpansionFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as recipe expansions", path.display()))?;
    let mut store = Store::open(db)?;
    let n = store.load_recipe_expansions(&file)?;
    println!("placed {} recipe(s) in an expansion", fmt::count(n as u64));
    Ok(())
}

/// Load what each patch changed.
///
/// The one loader here that adds rather than replaces. Everything else comes
/// from a client file that is a complete statement of the present, so loading
/// it wholesale is right; this is a record of the past, and the snapshots that
/// established a row are pruned once it is written down. Clearing the table
/// would throw away history nothing left on disk could re-derive.
fn load_patches(path: &std::path::Path, db: &std::path::Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let file: eqdb_core::store::PatchFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing {} as a patch history", path.display()))?;

    let mut store = Store::open(db)?;
    let (patches, changes) = store.ingest_patches(&file)?;
    println!(
        "recorded {} patch(es), {} spell change(s) for {}",
        fmt::count(patches as u64),
        fmt::count(changes as u64),
        file.game
    );
    // A patch whose files moved and whose spells did not is a real answer and
    // not a failed import: the game changed something eqdb does not read. Say
    // so, or the next person re-runs the tool looking for the bug.
    let quiet: Vec<&str> = file
        .patches
        .iter()
        .filter(|p| {
            p.spells_added.is_empty() && p.spells_removed.is_empty()
                && p.spells_changed.is_empty() && p.files_changed > 0
        })
        .map(|p| p.date.as_str())
        .collect();
    if !quiet.is_empty() {
        println!(
            "  {} patch(es) moved files and no spell eqdb reads: {}",
            quiet.len(),
            quiet.join(", ")
        );
    }
    Ok(())
}
