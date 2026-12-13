//! Read a machine's accumulated parse history and write a contribution
//! bundle.
//!
//! This reads norrlog's history database directly rather than asking the
//! parser to grow an export command. The two repositories stay independent
//! that way — eqdb owns both ends of its own contract, and the parser is not
//! made to know that a website exists. What it does *not* re-declare is the
//! domain model: recipes and creature profiles are `norrlog-core` types,
//! deserialised as such, so only the handful of SQL column names below are
//! duplicated knowledge.
//!
//! The history database is the right thing to publish precisely because it
//! already outlives individual logs: it is keyed per source log, sums across
//! every character on file, and a re-parse replaces its own rows rather than
//! adding to them.
//!
//! ```text
//! eqdb-export --contributor hammackj -o bundle.json
//! ```

use anyhow::{Context, Result};
use eqdb_core::bundle::{
    AaAbility, AaObserved, Achievement, Augment, Bundle, Consider, DropRow, FactionHit,
    ItemFacts, ItemId, KillRow, LogSource, ObservedComponent, ObservedRecipe, Quest,
    Expansion, ExpansionZone, QuestLine, Ruleset, ServerRules, TurnIn, VendorRow,
    ZoneMarker, ZoneShortname,
};
use norrlog_core::skyquest::SkyReport;
use norrlog_core::task::TaskReport;
use norrlog_core::tradeskill::TradeskillReport;
use norrlog_core::bestiary::{MeleeAgainst, NpcProfile};
use norrlog_core::game::Game;
use norrlog_core::recipe::RecipeBook;
use norrlog_core::zone::Mode;
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn main() {
    if let Err(e) = run() {
        eprintln!("eqdb-export: {e:#}");
        std::process::exit(1);
    }
}

struct Args {
    history: PathBuf,
    recipes: Option<PathBuf>,
    contributor: String,
    note: String,
    out: PathBuf,
    quest_game: String,
    aa: Option<PathBuf>,
    aa_dump: Option<PathBuf>,
    achievements: Option<PathBuf>,
    aa_game: String,
    tradeskills: Option<PathBuf>,
    sky: Option<PathBuf>,
    tasks: Option<PathBuf>,
    quests: Option<PathBuf>,
    exclude_servers: Vec<String>,
    item_facts: Option<PathBuf>,
    faction: Option<PathBuf>,
    consider: Option<PathBuf>,
    inventory: Option<PathBuf>,
    labels: Option<PathBuf>,
    players: Option<PathBuf>,
    servers: Option<PathBuf>,
    expansions: Option<PathBuf>,
}

/// The shape `assets/expansions.json` uses.
#[derive(Default, serde::Deserialize)]
struct ExpansionFile {
    #[serde(default)]
    expansions: Vec<Expansion>,
    #[serde(default)]
    zones: Vec<ExpansionZone>,
}

/// The shape `assets/servers.json` uses.
#[derive(Default, serde::Deserialize)]
struct ServerFile {
    #[serde(default)]
    rulesets: Vec<Ruleset>,
    #[serde(default)]
    servers: Vec<ServerRules>,
}

/// The default for a server nobody has written a line for.
///
/// Standard is right far more often than not — it is every classic server —
/// and being wrong here is visible rather than silent: the export names the
/// servers it fell back on, so a new Mischief-like server shows up in the run
/// output the first time a log from it is parsed.
const DEFAULT_RULESET: &str = "standard";

/// The shape `tools/import-players.py` writes.
#[derive(serde::Deserialize)]
struct PlayerFile {
    #[serde(default)]
    players: Vec<PlayerRow>,
}

#[derive(serde::Deserialize)]
struct PlayerRow {
    name: String,
}

/// The shape `tools/import-inventory.py` writes.
#[derive(serde::Deserialize)]
struct InventoryFile {
    #[serde(default)]
    items: Vec<ItemId>,
}

/// The shape `tools/import-labels.py` writes.
#[derive(serde::Deserialize)]
struct LabelFile {
    #[serde(default)]
    zones: Vec<ZoneShortname>,
    #[serde(default)]
    markers: Vec<ZoneMarker>,
}

/// The shape `tools/import-consider.py` writes.
#[derive(serde::Deserialize)]
struct ConsiderFile {
    #[serde(default)]
    considers: Vec<Consider>,
}

/// The shape `tools/import-achievements.py` writes.
#[derive(serde::Deserialize)]
struct AchievementFile {
    #[serde(default)]
    achievements: Vec<Achievement>,
}

/// The shape `tools/import-aa-dump.py` writes.
#[derive(serde::Deserialize)]
struct AaDumpFile {
    #[serde(default)]
    abilities: Vec<AaDumpAbility>,
}

#[derive(serde::Deserialize)]
struct AaDumpAbility {
    ability_id: u32,
    name: String,
    /// Which game this listing came from. `tools/import-aa-dump.py` has
    /// always written it and this has always ignored it, which is the whole
    /// of the bug it now fixes.
    #[serde(default)]
    game: Option<String>,
    /// The classes a dump actually showed buying this, from the `/say AA:`
    /// marker beside the listing. Empty means the dumps carried no marker,
    /// not that nothing can buy it.
    #[serde(default)]
    classes: Vec<String>,
    /// The window's tab, which is what the catalogue calls a category.
    #[serde(default)]
    category: String,
    /// The window's own Category column, which holds an expansion name.
    #[serde(default)]
    expansion: String,
    /// The ability's real rank count, from the window's Cur/Max. Zero where
    /// no screenshot covered it.
    #[serde(default)]
    ranks_total: u32,
    #[serde(default)]
    ranks: Vec<AaDumpRank>,
}

#[derive(serde::Deserialize)]
struct AaDumpRank {
    cost: i64,
    #[serde(default)]
    description: String,
}

/// The shape `tools/import-faction.py` writes.
#[derive(serde::Deserialize)]
struct FactionFile {
    #[serde(default)]
    hits: Vec<FactionHit>,
    /// What was handed to whom, and what it moved. Same file because it is
    /// the same pass over the same log: a burst is a kill's or a hand-in's,
    /// and only one reader can decide which.
    #[serde(default)]
    turnins: Vec<TurnIn>,
}

/// Tooltip lines that name a socket rather than an effect.
const SOCKET: &[&str] = &[
    "Focus Exaltation:",
    "Click Exaltation:",
    "Worn Exaltation:",
    "Proc Exaltation:",
    "Ornamentation:",
];

/// Everything the export needs, in a file instead of on the command line.
///
/// The invocation had reached fifteen flags and was being retyped by hand
/// every run, which is a transcription error waiting to happen in a project
/// whose whole argument is that transcription errors matter. Every field is
/// optional; a flag given on the command line still wins, so the config is a
/// set of defaults rather than a cage.
#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    contributor: Option<String>,
    note: Option<String>,
    out: Option<PathBuf>,
    history: Option<PathBuf>,
    game: Option<String>,
    aa_game: Option<String>,
    exclude_servers: Option<Vec<String>>,
    recipes: Option<PathBuf>,
    aa: Option<PathBuf>,
    aa_dump: Option<PathBuf>,
    achievements: Option<PathBuf>,
    item_facts: Option<PathBuf>,
    faction: Option<PathBuf>,
    consider: Option<PathBuf>,
    inventory: Option<PathBuf>,
    labels: Option<PathBuf>,
    players: Option<PathBuf>,
    servers: Option<PathBuf>,
    expansions: Option<PathBuf>,
    tradeskills: Option<PathBuf>,
    sky: Option<PathBuf>,
    tasks: Option<PathBuf>,
    quests: Option<PathBuf>,
    /// Read by tools/refresh.sh, not by this program. Declared so the config
    /// can hold the whole pipeline's inputs in one place without tripping
    /// deny_unknown_fields.
    #[allow(dead_code)]
    log: Option<PathBuf>,
    /// Several logs, each with the game it belongs to. Read by
    /// tools/refresh.sh; this program works off the history database the
    /// parser filled from them, which already knows which game each row came
    /// from, so it needs the list only to not reject the config.
    #[allow(dead_code)]
    logs: Option<Vec<serde_json::Value>>,
    #[allow(dead_code)]
    inventory_dump: Option<PathBuf>,
    /// Several inventory dumps, each with the game it came from. Read by
    /// tools/refresh.sh, like `logs` above.
    ///
    /// Declared for the same reason and learned the hard way: refresh.sh
    /// understood this key and the exporter did not, so a run parsed 335 MB
    /// of logs for two hours and then died at the export step on
    /// `unknown field inventory_dumps`. The two readers see one file and
    /// must not disagree about what may be in it — see the test below, which
    /// checks the shipped example against this struct.
    #[allow(dead_code)]
    inventory_dumps: Option<Vec<serde_json::Value>>,
    /// The eqmaps `labels/` directory that `tools/import-labels.py` reads.
    #[allow(dead_code)]
    label_store: Option<PathBuf>,
    /// Where eqmaps writes its web SVGs, copied into `assets/maps`.
    #[allow(dead_code)]
    site_maps: Option<PathBuf>,
    #[allow(dead_code)]
    daemon_port: Option<u16>,
    #[allow(dead_code)]
    database: Option<PathBuf>,
    #[allow(dead_code)]
    work_dir: Option<PathBuf>,
    #[allow(dead_code)]
    achievement_dump: Option<PathBuf>,
    #[allow(dead_code)]
    spells: Option<PathBuf>,
    /// The committed patch history, which refresh.sh ingests after the spell
    /// table it points into. Not written by the export: what a patch changed
    /// comes from diffing two client snapshots, not from anybody's parses.
    #[allow(dead_code)]
    patches: Option<PathBuf>,
    #[allow(dead_code)]
    game_dir: Option<PathBuf>,
    #[allow(dead_code)]
    parser: Option<PathBuf>,
}

/// Expand a leading `~` against $HOME.
///
/// The shell does this before a flag ever reaches a program, so `--history
/// ~/x` has always worked and `"history": "~/x"` never has — and the config
/// this repository ships as its example writes exactly that. It failed with
/// "no history database at ~/.config/norrlog/history.db", naming the path
/// it had not expanded, which reads like the file is missing rather than like
/// the tilde is the problem.
///
/// Only a leading `~/`. A path that merely contains one is a path.
fn expand_home(p: PathBuf) -> PathBuf {
    let Some(rest) = p.to_str().and_then(|s| s.strip_prefix("~/")) else {
        return p;
    };
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(rest),
        None => p,
    }
}

impl Config {
    /// Fold the file's values into the defaults, before the command line runs.
    fn apply(self, a: &mut Args) {
        if let Some(v) = self.contributor { a.contributor = v }
        if let Some(v) = self.note { a.note = v }
        if let Some(v) = self.out { a.out = v }
        if let Some(v) = self.history { a.history = expand_home(v) }
        if let Some(v) = self.exclude_servers { a.exclude_servers = v }
        if let Some(v) = self.game {
            if let Some(g) = Game::parse(&v) {
                a.quest_game = g.slug().to_string();
                a.aa_game = g.slug().to_string();
            }
        }
        if let Some(v) = self.aa_game {
            if let Some(g) = Game::parse(&v) { a.aa_game = g.slug().to_string() }
        }
        a.recipes = self.recipes.or(a.recipes.take());
        a.aa = self.aa.or(a.aa.take());
        a.quests = self.quests.or(a.quests.take());
        a.item_facts = self.item_facts.or(a.item_facts.take());
        a.aa_dump = self.aa_dump.or(a.aa_dump.take());
        a.achievements = self.achievements.or(a.achievements.take());
        a.faction = self.faction.or(a.faction.take());
        a.consider = self.consider.or(a.consider.take());
        a.inventory = self.inventory.or(a.inventory.take());
        a.labels = self.labels.or(a.labels.take());
        a.players = self.players.or(a.players.take());
        a.servers = self.servers.or(a.servers.take());
        a.expansions = self.expansions.or(a.expansions.take());
        a.tradeskills = self.tradeskills.or(a.tradeskills.take());
        a.sky = self.sky.or(a.sky.take());
        a.tasks = self.tasks.or(a.tasks.take());
    }
}

/// The shape `assets/item-facts.json` uses.
#[derive(serde::Deserialize)]
struct ItemFactsFile {
    /// Where these readings were taken, unless an entry says otherwise.
    ///
    /// A default rather than a required field per entry, because a
    /// transcription session is one person at one screenshot folder playing
    /// one character: repeating the server 271 times would be 271 chances to
    /// mistype it, and the file already carries its provenance at the top.
    #[serde(default)]
    server: String,
    #[serde(default)]
    items: Vec<ItemFacts>,
}

/// The shape `tools/import-aa.py` writes.
#[derive(serde::Deserialize)]
struct AaBook {
    #[serde(default)]
    note: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    abilities: Vec<AaAbility>,
}

fn usage() -> ! {
    eprintln!(
        "usage: eqdb-export --contributor NAME [options]

  --config PATH        read every option below from a JSON file. Flags given
                       on the command line still win over it
  --contributor NAME   who is asserting this data (required; the ingest key)
  --history PATH       norrlog history database
                       [default ~/.config/norrlog/history.db]
  --recipes PATH       a recipe book to carry along; omit to use the copy
                       embedded in norrlog-core
  --note TEXT          free text to travel with the bundle
  --tradeskills PATH   /api/tradeskills from a running daemon, for recipes
                       reconstructed from combines (tools/fetch-parsed.sh)
  --sky PATH           /api/sky from a running daemon, for the Plane of Sky
                       quest chain
  --tasks PATH         /api/tasks from a running daemon, for tracked quests
                       and the achievements that have been seen
  --quests PATH        hand-written quest walkthroughs, as assets/quests.json.
                       Transcribed rather than parsed: no log states a quest's
                       giver, steps or reward
  --exclude-server S   leave a server's characters out entirely; repeatable.
                       Use for beta and test servers, whose costs and drops
                       are a different game from the live one
  --item-facts PATH    item tooltips transcribed from screenshots
  --faction PATH       creature/faction pairs from tools/import-faction.py
  --consider PATH      creature levels and rare markers from
                       tools/import-consider.py
  --inventory PATH     item ids from tools/import-inventory.py
  --labels PATH        map markers from tools/import-labels.py, which reads
                       the eqmaps label store
  --players PATH       player roster from tools/import-players.py, kept out
                       of the bestiary
  --servers PATH       assets/servers.json: which ruleset each server plays
                       by, used to pool loot and item flags
  --expansions PATH    assets/expansions.json: which expansion each zone
                       belongs to
  --aa PATH            AA catalogue from tools/import-aa.py
  --aa-dump PATH       the client's own AA listing from tools/import-aa-dump.py;
                       supplies ability ids, per-rank costs and per-rank text
  --achievements PATH  the achievement window from tools/import-achievements.py;
                       supplies categories and requirements, earned or not
  --aa-game GAME       which game the AA data describes, eq or eql
  --quest-game GAME    which game the quest walkthroughs describe, eq or eql.
                       Nothing in a quest record states it and it is never
                       inferred, so without this they travel as 'unknown'
  -o, --out PATH       where to write it [default eqdb-bundle.json]"
    );
    std::process::exit(2)
}

fn parse_args() -> Args {
    let mut a = Args {
        history: default_history(),
        recipes: None,
        contributor: String::new(),
        note: String::new(),
        out: PathBuf::from("eqdb-bundle.json"),
        quest_game: Game::Unknown.slug().to_string(),
        aa: None,
        aa_dump: None,
        achievements: None,
        aa_game: Game::Unknown.slug().to_string(),
        tradeskills: None,
        sky: None,
        tasks: None,
        quests: None,
        exclude_servers: Vec::new(),
        item_facts: None,
        faction: None,
        consider: None,
        inventory: None,
        labels: None,
        players: None,
        servers: None,
        expansions: None,
    };
    // The config is read first so the command line can override it.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = argv.iter().position(|x| x == "--config") {
        let Some(path) = argv.get(i + 1) else { usage() };
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Config>(&t).map_err(|e| e.to_string()))
        {
            Ok(cfg) => cfg.apply(&mut a),
            Err(e) => {
                eprintln!("eqdb-export: reading config {path}: {e}");
                std::process::exit(1);
            }
        }
    }

    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--config" => { value(); }
            "--contributor" => a.contributor = value(),
            "--history" => a.history = PathBuf::from(value()),
            "--recipes" => a.recipes = Some(PathBuf::from(value())),
            "--note" => a.note = value(),
            "--quest-game" => {
                let raw = value();
                match Game::parse(&raw) {
                    Some(g) => a.quest_game = g.slug().to_string(),
                    None => {
                        eprintln!("eqdb-export: --quest-game does not recognise {raw:?}");
                        usage();
                    }
                }
            }
            "--aa" => a.aa = Some(PathBuf::from(value())),
            "--aa-dump" => a.aa_dump = Some(PathBuf::from(value())),
            "--achievements" => a.achievements = Some(PathBuf::from(value())),
            "--tradeskills" => a.tradeskills = Some(PathBuf::from(value())),
            "--sky" => a.sky = Some(PathBuf::from(value())),
            "--tasks" => a.tasks = Some(PathBuf::from(value())),
            "--quests" => a.quests = Some(PathBuf::from(value())),
            "--exclude-server" => a.exclude_servers.push(value()),
            "--item-facts" => a.item_facts = Some(PathBuf::from(value())),
            "--faction" => a.faction = Some(PathBuf::from(value())),
            "--consider" => a.consider = Some(PathBuf::from(value())),
            "--inventory" => a.inventory = Some(PathBuf::from(value())),
            "--labels" => a.labels = Some(PathBuf::from(value())),
            "--players" => a.players = Some(PathBuf::from(value())),
            "--servers" => a.servers = Some(PathBuf::from(value())),
            "--expansions" => a.expansions = Some(PathBuf::from(value())),
            "--aa-game" => {
                let raw = value();
                match Game::parse(&raw) {
                    Some(g) => a.aa_game = g.slug().to_string(),
                    None => {
                        eprintln!("eqdb-export: --aa-game does not recognise {raw:?}");
                        usage();
                    }
                }
            }
            "-o" | "--out" => a.out = PathBuf::from(value()),
            "-h" | "--help" => usage(),
            _ => usage(),
        }
    }
    if a.contributor.trim().is_empty() {
        eprintln!("eqdb-export: --contributor is required: a bundle replaces everything its\n\
                   contributor previously asserted, so it has to say who that is.\n");
        usage();
    }
    a
}

fn default_history() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/norrlog/history.db")
}

fn run() -> Result<()> {
    let args = parse_args();
    let conn = open_read_only(&args.history)?;
    note_excluded(&conn, &args.exclude_servers)?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    let mut bundle = Bundle::new(args.contributor.trim(), now);
    bundle.note = args.note;

    bundle.logs = logs(&conn)?;
    bundle.drops = drops(&conn)?;
    bundle.kills = kills(&conn)?;
    bundle.vendors = vendors(&conn)?;
    bundle.creatures = creatures(&conn)?;
    // Who /who said is a person. Read before the cull so the roster can be
    // applied as evidence rather than as another guess.
    let mut roster: Vec<String> = Vec::new();
    if let Some(p) = &args.players {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: PlayerFile = serde_json::from_str(&only_this_game(&text, "player data")?)
            .with_context(|| format!("parsing {} as a player roster", p.display()))?;
        roster = file.players.into_iter().map(|r| r.name).collect();
    }
    let (shed, named) =
        drop_unkilled(&mut bundle.creatures, &bundle.vendors, &bundle.logs, &roster);
    if shed > 0 {
        eprintln!(
            "eqdb-export: left out {shed} creature(s) nothing was ever seen to kill \
             — mostly other players and their pets"
        );
    }
    if named > 0 {
        eprintln!(
            "eqdb-export: left out {named} creature(s) /who named as player \
             characters"
        );
    }
    // Quests come from three places and are one list. A hand-written
    // walkthrough, a Sky chain entry and a tracked task are all descriptions
    // of the same kind of thing, so they are merged by name rather than filed
    // as three sections that would each be missing what the others know.
    // A file eqdb owns, not a table inside the parser's database. Absent is
    // simply no walkthroughs, the same as every other transcribed source here.
    bundle.quests = match &args.quests {
        Some(p) => quests(p)?,
        None => Vec::new(),
    };
    // Both of these come from the daemon's API, which carries no game tag at
    // any level, so the file is asked before it is read rather than after.
    if let Some(p) = &args.sky {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        if file_is_this_game(&text, "sky report", p)? {
            merge_quests(&mut bundle.quests, sky_quests(p)?);
        }
    }
    if let Some(p) = &args.tasks {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        if file_is_this_game(&text, "task data", p)? {
            merge_quests(&mut bundle.quests, task_quests(p)?);
            bundle.achievements = achievements(p)?;
        }
    }
    if let Some(p) = &args.item_facts {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: ItemFactsFile = serde_json::from_str(&only_this_game(&text, "item facts")?)
            .with_context(|| format!("parsing {} as item tooltips", p.display()))?;
        let facts_server = file.server.clone();
        bundle.item_facts = file
            .items
            .into_iter()
            .map(|mut f| {
                if f.server.is_empty() {
                    f.server = facts_server.clone();
                }
                if f.source.is_empty() {
                    f.source = "screenshot".to_string();
                }
                // "Click Exaltation: Golem Metal Wand (Exaltation)" is a
                // socket and its contents, not an effect. Splitting it out
                // here keeps the distinction the tooltip blurs: the effect
                // belongs to whatever is slotted, and that can be moved.
                let (aug, rest): (Vec<_>, Vec<_>) = f
                    .effects
                    .iter()
                    .partition(|e| SOCKET.iter().any(|s| e.starts_with(s)));
                for line in aug {
                    let Some((head, what)) = line.split_once(':') else { continue };
                    let what = what.trim();
                    // An empty socket is a socket, not an augment.
                    if what.eq_ignore_ascii_case("empty") {
                        continue;
                    }
                    f.augments.push(Augment {
                        slot: head.trim().trim_end_matches(" Exaltation").to_string(),
                        item: what.to_string(),
                    });
                }
                f.effects = rest.into_iter().cloned().collect();
                f
            })
            .collect();

        // Refuse a bad reading here rather than at ingest, so the person who
        // took the screenshot is the one who sees the complaint.
        for f in &bundle.item_facts {
            let problems = eqdb_core::items::check(f);
            if !problems.is_empty() {
                anyhow::bail!(
                    "{}: {:?} — {}",
                    p.display(),
                    f.item,
                    problems.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("; ")
                );
            }
        }
    }
    if let Some(p) = &args.faction {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: FactionFile = serde_json::from_str(&only_this_game(&text, "faction data")?)
            .with_context(|| format!("parsing {} as faction data", p.display()))?;
        bundle.turnins = file
            .turnins;
        bundle.faction_hits = file
            .hits;
    }
    if let Some(p) = &args.consider {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: ConsiderFile = serde_json::from_str(&only_this_game(&text, "consider data")?)
            .with_context(|| format!("parsing {} as consider data", p.display()))?;
        bundle.considers = file
            .considers;
    }
    if let Some(p) = &args.inventory {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: InventoryFile = serde_json::from_str(&only_this_game(&text, "inventory data")?)
            .with_context(|| format!("parsing {} as inventory data", p.display()))?;
        bundle.item_ids = file
            .items;
    }
    if let Some(p) = &args.labels {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: LabelFile = serde_json::from_str(&only_this_game(&text, "map markers")?)
            .with_context(|| format!("parsing {} as map markers", p.display()))?;
        // The importer stamps the game already; defaulted here for the same
        // reason every other importer's output is, so a file written without
        // --game still lands under the game being exported rather than under
        // "unknown", where no page would ever look for it.
        bundle.markers = file
            .markers;
        bundle.zone_shortnames = file
            .zones;
    }
    if let Some(p) = &args.tradeskills {
        bundle.observed_recipes = observed_recipes(p)?;
    }
    bundle.aa_observed = aa_observed(&conn)?;
    if let Some(p) = &args.aa {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        // Asked which game it describes, like the sky report and for the same
        // reason: a hand-transcribed catalogue has one tag for the whole file
        // and no row in it says anything, so `only_this_game` would keep the
        // lot. This site ran for weeks on a catalogue transcribed from
        // eqlwiki.com -- the *Legends* wiki -- and the sixteen `Unbound`
        // class abilities it granted at no cost were on every class page
        // here, having never appeared in a single EverQuest client dump.
        // Being passed as `--aa` to an EverQuest export was the only claim
        // about which game they came from, which is the inference the tag
        // exists to prevent.
        // Left out rather than fatal, exactly as a foreign sky report is:
        // the client dumps carry the catalogue on their own, with ids and
        // per-rank costs the wiki never had.
        if file_is_this_game(&text, "AA catalogue", p)? {
            let book: AaBook = serde_json::from_str(&text)
                .with_context(|| format!("parsing {} as an AA catalogue", p.display()))?;
            bundle.aa_note = book.note;
            bundle.aa_source = book.source;
            // Spelled the site's way on the way in, not on the way out. The
            // catalogue is transcribed by hand and says "Shadow Knight" where
            // everything else says "Shadowknight"; normalising here means the
            // question is settled once, for entries the dump matches and entries
            // it never reaches alike.
            bundle.aa = book
                .abilities
                .into_iter()
                .map(|mut a| {
                    a.class = a
                        .class
                        .split('|')
                        .filter(|c| !c.trim().is_empty())
                        .map(canonical_class)
                        .collect::<Vec<_>>()
                        .join("|");
                    a
                })
                .collect();
        }
    }

    if let Some(p) = &args.achievements {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: AchievementFile = serde_json::from_str(&text)
            .with_context(|| format!("parsing {} as an achievement dump", p.display()))?;
        // The window lists everything, including what nobody has earned, so
        // it supersedes the names scraped from log lines rather than adding
        // to them. Names it does not mention are kept: an achievement earned
        // on a character whose window was never dumped is still real.
        let named: std::collections::HashSet<String> = file
            .achievements
            .iter()
            .map(|a| a.name.to_lowercase())
            .collect();
        bundle
            .achievements
            .retain(|a| !named.contains(&a.name.to_lowercase()));
        bundle.achievements.extend(file.achievements.into_iter().map(|a| {
            a
        }));
    }
    if let Some(p) = &args.aa_dump {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let dump: AaDumpFile = serde_json::from_str(&text)
            .with_context(|| format!("parsing {} as an AA dump", p.display()))?;
        merge_aa_dump(&mut bundle.aa, dump);
    }

    let book = match &args.recipes {
        Some(p) => {
            let text = std::fs::read_to_string(p)
                .with_context(|| format!("reading {}", p.display()))?;
            RecipeBook::parse(&text).with_context(|| format!("parsing {}", p.display()))?
        }
        None => RecipeBook::embedded().clone(),
    };
    bundle.recipe_note = book.note.clone();
    bundle.recipe_tools = book.tools.clone();
    bundle.recipes = book.recipes;

    if let Some(p) = &args.expansions {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: ExpansionFile = serde_json::from_str(&text)
            .with_context(|| format!("parsing {} as expansions", p.display()))?;
        // The catalogue describes EverQuest. Legends is a different game with
        // its own zone list, and stamping these with whatever game happens to
        // be exporting would file Kunark under Legends.
        bundle.expansions = file
            .expansions
            .into_iter()
            .collect();
        bundle.expansion_zones = file
            .zones
            .into_iter()
            .collect();
    }

    // Which rules each observed server plays by. Done after the rows are read
    // so it can report on the servers actually present rather than on the
    // whole registry, most of which is about servers this contributor has
    // never played.
    if let Some(p) = &args.servers {
        let text = std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?;
        let file: ServerFile = serde_json::from_str(&text)
            .with_context(|| format!("parsing {} as a server registry", p.display()))?;
        // Only this site's servers. The registry lists both games' and the
        // tag is the only thing separating them, so it is read here — once,
        // at the boundary — rather than carried on every row behind it.
        let mut by_name: HashMap<String, ServerRules> = HashMap::new();
        let mut other_game = 0usize;
        for sv in file.servers {
            let tag = sv.game.trim();
            if !tag.is_empty()
                && norrlog_core::game::Game::parse(tag) != Some(eqdb_core::bundle::SITE_GAME)
            {
                other_game += 1;
                continue;
            }
            by_name.insert(sv.server.trim().to_lowercase(), sv);
        }
        if other_game > 0 {
            eprintln!(
                "eqdb-export: {other_game} server(s) in the registry belong to \
                 another game and were skipped"
            );
        }
        let mut unlisted: Vec<String> = Vec::new();
        let mut present: HashMap<String, ServerRules> = HashMap::new();

        // Every server a log came from, before looking at any evidence. A
        // server is somewhere you played, not somewhere you happened to loot:
        // seeding from drops alone hid Teek, where four things were killed and
        // nothing dropped, so it never reached the registry and the picker
        // never offered it. The logs are the definitive list.
        for l in &bundle.logs {
            let key = l.server.trim().to_lowercase();
            if key.is_empty() {
                continue;
            }
            match by_name.get(&key) {
                Some(sv) => { present.insert(key, sv.clone()); }
                None => {
                    if !unlisted.contains(&key) {
                        unlisted.push(key.clone());
                    }
                    present.entry(key.clone()).or_insert(ServerRules {
                        server: l.server.clone(),
                        display: l.server.clone(),
                        ruleset: DEFAULT_RULESET.to_string(),
                        observed: true,
                        ..Default::default()
                    });
                }
            }
        }

        for d in &mut bundle.drops {
            let key = d.server.trim().to_lowercase();
            match by_name.get(&key) {
                Some(sv) => {
                    d.ruleset = sv.ruleset.clone();
                    present.insert(key, sv.clone());
                }
                None => {
                    d.ruleset = DEFAULT_RULESET.to_string();
                    if !key.is_empty() && !unlisted.contains(&key) {
                        unlisted.push(key.clone());
                    }
                    present.entry(key.clone()).or_insert(ServerRules {
                        server: d.server.clone(),
                        display: d.server.clone(),
                        ruleset: DEFAULT_RULESET.to_string(),
                        observed: true,
                        ..Default::default()
                    });
                }
            }
        }
        // A tooltip is read on a server too, and its flags are the part that
        // differs most between rulesets.
        let mut placeless = 0usize;
        let mut wrong_game: Vec<String> = Vec::new();
        for f in &mut bundle.item_facts {
            let key = f.server.trim().to_lowercase();
            if key.is_empty() {
                placeless += 1;
            }
            match by_name.get(&key) {
                Some(sv) => {
                    f.ruleset = sv.ruleset.clone();
                    // The registry knows which game a server belongs to, so a
                    // reading stamped with the other one is a contradiction
                    // rather than a preference. Reported, not corrected: which
                    // of the two is wrong is not something this can know, and
                    // quietly picking one would bury a mis-filed transcription
                    // session under a plausible-looking answer.
                    if !sv.game.trim().is_empty()
                        && norrlog_core::game::Game::parse(sv.game.trim())
                            != Some(eqdb_core::bundle::SITE_GAME)
                    {
                        let msg = format!("{} on {} ({} is a {} server)",
                                          f.item, key, key, sv.game);
                        if !wrong_game.contains(&msg) {
                            wrong_game.push(msg);
                        }
                    }
                }
                None => {
                    f.ruleset = DEFAULT_RULESET.to_string();
                    if !key.is_empty() && !unlisted.contains(&key) {
                        unlisted.push(key.clone());
                    }
                }
            }
        }
        if placeless > 0 {
            eprintln!(
                "eqdb-export: {placeless} tooltip reading(s) name no server, so \
                 their flags cannot be placed under a ruleset — they were filed \
                 as '{DEFAULT_RULESET}'. Set \"server\" in the item-facts file."
            );
        }
        for msg in &wrong_game {
            eprintln!("eqdb-export: tooltip reading is filed under the wrong game: {msg}");
        }
        // The whole registry travels, not only the servers played on. A
        // servers page has to be able to list them all and say which have
        // anything behind them; the picker uses `observed` to offer only the
        // ones that do.
        let mut all: HashMap<String, ServerRules> = HashMap::new();
        for (key, sv) in by_name {
            all.insert(key, sv);
        }
        for (key, sv) in present {
            all.entry(key)
                .and_modify(|e| e.observed = true)
                .or_insert(ServerRules { observed: true, ..sv });
        }
        bundle.servers = all.into_values().collect();
        bundle.servers.sort_by(|a, b| (&a.server, &a.display).cmp(&(&b.server, &b.display)));
        bundle.rulesets = file.rulesets;
        if !unlisted.is_empty() {
            eprintln!(
                "eqdb-export: {} server(s) are not in the registry and were \
                 treated as '{DEFAULT_RULESET}': {}. Add them to \
                 assets/servers.json if they play by different rules.",
                unlisted.len(),
                unlisted.join(", ")
            );
        }
    }

    let json = serde_json::to_string_pretty(&bundle)?;
    std::fs::write(&args.out, &json)
        .with_context(|| format!("writing {}", args.out.display()))?;

    println!("{}", bundle.summary());
    println!(
        "wrote {} ({} KiB) as {}",
        args.out.display(),
        json.len() / 1024,
        bundle.contributor
    );
    Ok(())
}

/// Open the history without being able to disturb it.
///
/// The daemon is usually running and holding the same file in WAL mode, which
/// is fine — SQLite is built for that — but a reader that cannot write is one
/// less way for an export to damage a season of parsing. A read-only open can
/// fail when the WAL index needs creating, so the fallback is a normal open
/// rather than an error the caller can do nothing about.
fn open_read_only(path: &Path) -> Result<Connection> {
    if !path.exists() {
        anyhow::bail!(
            "no history database at {} — run the parser first, or pass --history",
            path.display()
        );
    }
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .or_else(|_| Connection::open(path))
        .with_context(|| format!("opening {}", path.display()))
}

/// Put the excluded servers somewhere every query can join against.
///
/// A beta server is a different game from the one the site describes: costs,
/// drops and tuning all move before release, so pooling a test character's
/// observations with a live one's produces disagreements that look like
/// discoveries and are really just two different games being averaged. The
/// exclusion is by server rather than by character because that is the thing
/// that actually distinguishes them.
///
/// A temporary table rather than an interpolated `IN` list: the main database
/// is open read-only, but SQLite keeps temp tables in their own database, and
/// this way the names stay bound parameters.
fn note_excluded(conn: &Connection, servers: &[String]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS excluded_servers (name TEXT PRIMARY KEY)",
    )?;
    for s in servers {
        conn.execute(
            "INSERT OR IGNORE INTO excluded_servers (name) VALUES (?1)",
            params![s.trim().to_lowercase()],
        )?;
    }
    Ok(())
}

/// The `WHERE` fragment every per-character query appends.
const NOT_EXCLUDED: &str =
    "lower(server) NOT IN (SELECT name FROM excluded_servers)";

/// This site's game, as a predicate on a history table that carries the tag.
///
/// The parser's history holds every game it has been pointed at — a
/// contributor with characters in both writes one database with both in it,
/// and here that is 7,911 Legends drops beside 23 EverQuest ones. eqdb's own
/// tables no longer carry the column, so an unfiltered export would tag the
/// whole lot as this game's on the way out and nothing downstream could tell
/// them apart again.
///
/// The parser writes `Game::slug()`, so the slug is what matches; the aliases
/// are listed beside it because a history written by hand or by an older
/// build may hold the tag as it was typed. `Game::parse` is the source of
/// truth for what they are — see norrlog-core's `game.rs`.
const THIS_GAME: &str = "lower(game) IN ('everquest', 'eq', 'classic')";

/// Drop the rows of a loaded file that name another game.
///
/// The same boundary check the history queries make, for the inputs that
/// arrive as JSON instead. `tools/refresh.sh` runs each log importer per log
/// and then merges their output into one file, so a contributor who plays
/// both games has one `faction.json` holding both — 900 Legends hits beside 5
/// EverQuest ones, in this checkout. The rows used to carry the tag into the
/// bundle and the site filed them by it; nothing carries it now, so an
/// unfiltered load would assert all 905 as this game's.
///
/// A row with no tag is kept. An absent tag is a row written before the
/// convention, in a file that is this site's to begin with; a tag naming
/// another game is a positive statement that the row is not ours, and that is
/// the only thing worth acting on.
/// Whether a whole file belongs to this site's game.
///
/// `only_this_game` filters rows, and keeps any row that does not say. That
/// is right for a file whose rows each carry a tag and wrong for one where
/// nothing does: the daemon's `/api/sky`, `/api/tasks`, `/api/quests` and
/// `/api/tradeskills` are computed in memory and serve no tag at any level,
/// so every row "does not say" and the filter passes the lot.
///
/// Which is how 95 Plane of Sky quests from a Legends daemon came to be
/// exported as EverQuest. The file sat in the build directory from a manual
/// `fetch-parsed.sh` run; nothing regenerates it, and being inside an
/// EverQuest-tagged bundle was the only claim about where it came from --
/// exactly the inference the game tag exists to prevent.
///
/// So the file is asked, and an answer is required. `tools/fetch-parsed.sh`
/// stamps it now. One written before that does not have it, cannot be
/// attributed by anything here, and is skipped with its name said out loud
/// rather than trusted.
fn file_is_this_game(text: &str, what: &str, path: &Path) -> Result<bool> {
    let doc: serde_json::Value =
        serde_json::from_str(text).with_context(|| format!("parsing {what}"))?;
    match doc.get("game").and_then(|g| g.as_str()).map(str::trim) {
        Some(tag) if !tag.is_empty() => {
            let mine = norrlog_core::game::Game::parse(tag)
                == Some(eqdb_core::bundle::SITE_GAME);
            if !mine {
                eprintln!(
                    "eqdb-export: {what}: {} describes {tag}, not {}; left out",
                    path.display(),
                    eqdb_core::bundle::SITE_GAME.slug()
                );
            }
            Ok(mine)
        }
        _ => {
            eprintln!(
                "eqdb-export: {what}: {} says which game it is from nowhere in it, \
                 so it is left out. Re-fetch it with `tools/fetch-parsed.sh PORT DIR \
                 GAME`, which stamps one in.",
                path.display()
            );
            Ok(false)
        }
    }
}

fn only_this_game(text: &str, what: &str) -> Result<String> {
    let mut doc: serde_json::Value = serde_json::from_str(text)
        .with_context(|| format!("parsing {what}"))?;
    let Some(map) = doc.as_object_mut() else { return Ok(text.to_string()) };
    let mut dropped = 0usize;
    for (_, v) in map.iter_mut() {
        let Some(rows) = v.as_array_mut() else { continue };
        rows.retain(|r| {
            let Some(tag) = r.get("game").and_then(|g| g.as_str()) else { return true };
            if tag.trim().is_empty() {
                return true;
            }
            let mine = norrlog_core::game::Game::parse(tag.trim())
                == Some(eqdb_core::bundle::SITE_GAME);
            if !mine {
                dropped += 1;
            }
            mine
        });
    }
    if dropped > 0 {
        eprintln!("eqdb-export: {what}: left out {dropped} row(s) belonging to another game");
    }
    Ok(serde_json::to_string(&doc)?)
}

/// Whether a table exists. The history schema grows over time, and a database
/// written before the bestiary landed simply has no creature tables — that is
/// an older parser, not a broken one.
/// Whether a table carries a column. Used the same way `has_table` is: the
/// parser adds columns as it learns to read new things, and an export built
/// before a history database was migrated must keep working rather than fail
/// on a `SELECT` of something that is not there yet.
fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
        params![column],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        params![name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// A stable id for a log that does not disclose where it lives.
fn source_id(path: &str) -> String {
    eqdb_core::fmt::short_hex(&Sha256::digest(path.as_bytes()))
}

fn logs(conn: &Connection) -> Result<Vec<LogSource>> {
    if !has_table(conn, "sources")? {
        return Ok(Vec::new());
    }

    // Which character a log belongs to is recorded on the fact rows, not on
    // the source row, so it has to be looked up. A log that produced no facts
    // yet has no answer, and says so by leaving the fields empty rather than
    // guessing from the filename.
    let mut who: HashMap<String, (String, String)> = HashMap::new();
    for table in ["item_drops", "npc_kills", "item_vendors", "npc_profiles"] {
        if !has_table(conn, table)? {
            continue;
        }
        let mut stmt =
            conn.prepare(&format!(
                "SELECT DISTINCT source, character, server FROM {table} WHERE {NOT_EXCLUDED}"
            ))?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        for row in rows {
            let (src, c, s) = row?;
            who.entry(src).or_insert((c, s));
        }
    }

    // `sources` has no character column, so a log is kept when some fact we
    // are keeping came from it. A log belonging only to an excluded server
    // drops out with its facts.
    let mut stmt = conn.prepare("SELECT path, bytes, last_seen FROM sources ORDER BY last_seen")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (path, bytes, last_seen) = row?;
        let (character, server) = who.get(&path).cloned().unwrap_or_default();
        out.push(LogSource {
            id: source_id(&path),
            character,
            server,
            bytes: bytes.max(0) as u64,
            last_seen,
        });
    }
    Ok(out)
}

fn drops(conn: &Connection) -> Result<Vec<DropRow>> {
    if !has_table(conn, "item_drops")? {
        return Ok(Vec::new());
    }
    // Per game, per SERVER, per item, per creature. The server used to be
    // summed away here, which quietly asserted that every server drops the
    // same things — false the moment a Mischief log arrives, where the loot
    // tables are shuffled outright. Pooling still happens, but it happens in
    // the site's queries where it can be pooling by *ruleset*, and it can be
    // reconsidered without re-collecting anything.
    let mut stmt = conn.prepare(&format!(
        "SELECT game, lower(server), item, npc, group_concat(zones, '|'),
                SUM(looted), SUM(quantity), MIN(first_seen), MAX(last_seen)
         FROM item_drops WHERE {NOT_EXCLUDED} AND {THIS_GAME}
         GROUP BY game, lower(server), lower(item), lower(npc)"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(DropRow {
            server: r.get(1)?,
            // Filled once the registry is loaded; the query has no business
            // knowing what a ruleset is.
            ruleset: String::new(),
            item: r.get(2)?,
            npc: r.get(3)?,
            zones: dedup_split(&r.get::<_, Option<String>>(4)?.unwrap_or_default()),
            looted: r.get::<_, i64>(5)?.max(0) as u64,
            quantity: r.get::<_, i64>(6)?.max(0) as u64,
            first_seen: r.get(7)?,
            last_seen: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn kills(conn: &Connection) -> Result<Vec<KillRow>> {
    if !has_table(conn, "npc_kills")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        &format!("SELECT game, npc, SUM(kills) FROM npc_kills WHERE {NOT_EXCLUDED} AND {THIS_GAME}
                  GROUP BY game, lower(npc)"),
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(KillRow {
            npc: r.get(1)?,
            kills: r.get::<_, i64>(2)?.max(0) as u64,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Drop creatures nothing was ever seen to kill. Returns how many went.
///
/// A melee line is enough to file a creature profile, and a melee line does
/// not know what it is looking at. Stand in a dungeon with a group and the
/// bestiary fills up with the other players, their pets, and anything that
/// swung at somebody: `Grevan`, `Rathyl pet`, `Shootyhoops`. In one log that
/// was 343 of 875 creatures, and every one of them a page saying nothing.
///
/// A kill is the evidence that separates them. Nobody kills a groupmate, and
/// anything the game calls a creature dies eventually — so no kills, after a
/// log's worth of fighting, means it was never a monster.
///
/// Two exceptions, both for things that are plainly real without ever dying:
///
/// * **A merchant.** Standing in a shop is what they do. If we have prices
///   from them, they exist.
/// * **Something that killed you.** A player will not, and a creature that
///   has is as attested as one you killed. Nothing in the log that prompted
///   this rule fell into this case, but dropping a mob that has killed
///   somebody would be a worse bug than the one being fixed.
///
/// Rows are judged per creature, not per row: a zone where you fought it
/// without finishing it is still that creature's zone, so a name with a kill
/// anywhere keeps all of its rows.
fn drop_unkilled(
    creatures: &mut Vec<NpcProfile>,
    vendors: &[VendorRow],
    logs: &[LogSource],
    players: &[String],
) -> (usize, usize) {
    use std::collections::HashSet;
    let fold = |s: &str| s.trim().to_lowercase();
    let merchants: HashSet<String> = vendors.iter().map(|v| fold(&v.merchant)).collect();

    // Names /who called player characters. This outranks every other rule
    // here, including the merchant exception, because it is the only one that
    // is evidence rather than inference: the game was asked who these people
    // were and answered. It is what catches the case counting cannot — a
    // groupmate who dies leaves exactly the record a creature does.
    let people: HashSet<String> = players.iter().map(|p| fold(p)).collect();
    let before_people = creatures.len();
    creatures.retain(|c| !people.contains(&fold(&c.name)));
    let named = before_people - creatures.len();

    // The characters whose logs these are. They die like anything else, and a
    // death is what files a creature — so the contributor ends up in their own
    // bestiary with one kill against them. No amount of kill-counting catches
    // that one, because it is a real death of a real thing; it is simply not a
    // creature. The log filenames say who they are, so this is a fact rather
    // than a guess about capitalised names.
    let mine: HashSet<String> = logs.iter().map(|l| fold(&l.character)).collect();

    let mut keep: HashSet<String> = HashSet::new();
    for c in creatures.iter() {
        let name = fold(&c.name);
        if mine.contains(&name) {
            continue;
        }
        if c.kills > 0 || c.deaths_to_it > 0 || merchants.contains(&name) {
            keep.insert(name);
        }
    }
    let before = creatures.len();
    creatures.retain(|c| keep.contains(&fold(&c.name)));
    (before - creatures.len(), named)
}

fn vendors(conn: &Connection) -> Result<Vec<VendorRow>> {
    if !has_table(conn, "item_vendors")? {
        return Ok(Vec::new());
    }
    // Bare columns beside MAX() come from the row that produced the maximum,
    // so the price carried is the one paid most recently rather than an
    // average of prices that were never all true at once.
    let mut stmt = conn.prepare(&format!(
        "SELECT game, item, merchant, zone, unit_copper, SUM(bought),
                COALESCE(SUM(quoted), 0), MAX(last_bought)
         FROM item_vendors WHERE {NOT_EXCLUDED} AND {THIS_GAME}
         GROUP BY game, lower(item), lower(merchant)"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(VendorRow {
            item: r.get(1)?,
            merchant: r.get(2)?,
            zone: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            unit_copper: r.get::<_, i64>(4)?.max(0) as u64,
            bought: r.get::<_, i64>(5)?.max(0) as u64,
            quoted: r.get::<_, i64>(6)?.max(0) as u64,
            last_bought: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Creature profiles, pooled across logs.
///
/// Health samples are *not* carried. The parser keeps them per log so it can
/// recompute a spread over all of them at once, but a median cannot be merged
/// with another median, so shipping per-log medians and adding them up would
/// invent a statistic. What travels is the range and the sample count, which
/// do combine, and the site says plainly when a median is unavailable because
/// more than one contributor supplied the samples.
fn creatures(conn: &Connection) -> Result<Vec<NpcProfile>> {
    if !has_table(conn, "npc_profiles")? {
        return Ok(Vec::new());
    }

    type Key = (String, String, String, u8, String);
    let mut melee: HashMap<Key, Vec<MeleeAgainst>> = HashMap::new();
    if has_table(conn, "npc_melee")? {
        let mut stmt = conn.prepare(
            &format!("SELECT game, zone, mode, difficulty, npc, character, level, stance,
                    SUM(swings), SUM(hits), SUM(misses), SUM(avoided), SUM(damage),
                    MAX(max_hit)
             FROM npc_melee WHERE {NOT_EXCLUDED} AND {THIS_GAME}
             GROUP BY game, lower(zone), mode, difficulty, lower(npc), character, level, stance"),
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u8>(3)?,
                    r.get::<_, String>(4)?,
                ),
                MeleeAgainst {
                    character: r.get(5)?,
                    level: r.get::<_, i64>(6)?.max(0) as u32,
                    stance: r.get(7)?,
                    swings: r.get::<_, i64>(8)?.max(0) as u64,
                    hits: r.get::<_, i64>(9)?.max(0) as u64,
                    misses: r.get::<_, i64>(10)?.max(0) as u64,
                    avoided: r.get::<_, i64>(11)?.max(0) as u64,
                    damage: r.get::<_, i64>(12)?.max(0) as u64,
                    max_hit: r.get::<_, i64>(13)?.max(0) as u64,
                },
            ))
        })?;
        for row in rows {
            let (k, m) = row?;
            melee.entry(k).or_default().push(m);
        }
    }

    // The spread is recomputed from the raw samples where they survive,
    // because that is the only place a median can honestly come from.
    let samples_table = has_table(conn, "npc_health_samples")?;
    let mut spread: HashMap<Key, (u64, u64, u64, u64)> = HashMap::new();
    if samples_table {
        let mut stmt = conn.prepare(
            &format!("SELECT game, zone, mode, difficulty, npc, hp FROM npc_health_samples
                      WHERE {NOT_EXCLUDED} AND {THIS_GAME}"),
        )?;
        let mut buckets: HashMap<Key, Vec<u64>> = HashMap::new();
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u8>(3)?,
                    r.get::<_, String>(4)?,
                ),
                r.get::<_, i64>(5)?.max(0) as u64,
            ))
        })?;
        for row in rows {
            let (k, hp) = row?;
            buckets.entry(k).or_default().push(hp);
        }
        for (k, mut hps) in buckets {
            hps.sort_unstable();
            let n = hps.len();
            spread.insert(
                k,
                (n as u64, hps[0], hps[n / 2], hps[n - 1]),
            );
        }
    }

    // The body type the parser proved from a spell landing, where the history
    // database is new enough to hold one. MAX() over the group because a kind
    // proved in one zone holds in every zone: the empty string sorts below
    // every real value, so a single proof wins over any number of silences.
    let kind_col = if has_column(conn, "npc_profiles", "kind")? {
        "MAX(kind)"
    } else {
        "''"
    };
    let mut stmt = conn.prepare(
        &format!("SELECT game, zone, mode, difficulty, npc, SUM(kills), SUM(deaths_to_it),
                MAX(max_hit), MIN(first_seen), MAX(last_seen), {kind_col}
         FROM npc_profiles WHERE {NOT_EXCLUDED} AND {THIS_GAME}
         GROUP BY game, lower(zone), mode, difficulty, lower(npc)"),
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, u8>(3)?,
                r.get::<_, String>(4)?,
            ),
            r.get::<_, i64>(5)?.max(0) as u64,
            r.get::<_, i64>(6)?.max(0) as u64,
            r.get::<_, i64>(7)?.max(0) as u64,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, String>(10)?,
        ))
    })?;

    let mut out = Vec::new();
    for row in rows {
        let (k, kills, deaths, max_hit, first, last, kind) = row?;
        let (samples, hmin, hmed, hmax) = spread.get(&k).copied().unwrap_or((0, 0, 0, 0));
        let (game, zone, mode, difficulty, npc) = k.clone();
        out.push(NpcProfile {
            key: norrlog_core::drops::canonical_npc(&npc).to_string(),
            name: npc,
            zone,
            // A mode nobody recognises is left at the default rather than
            // guessed at: the identity every drop is keyed on runs through it.
            mode: Mode::parse(&mode).unwrap_or_default(),
            difficulty,
            game: Game::parse(&game).unwrap_or_default(),
            kills,
            deaths_to_it: deaths,
            health_samples: samples,
            health_min: hmin,
            health_median: hmed,
            health_max: hmax,
            max_hit,
            kind: norrlog_core::bestiary::CreatureKind::parse(&kind),
            melee: melee.get(&k).cloned().unwrap_or_default(),
            // Newer parser fields eqdb does not export: casts are not read
            // from the history here, and considers come in through
            // tools/import-consider.py rather than the bestiary.
            casts: Vec::new(),
            considered: Vec::new(),
            rare: false,
            first_seen: first,
            last_seen: last,
        });
    }
    Ok(out)
}

/// Fold newly-found quests into the list, enriching rather than duplicating.
///
/// A quest and a task are the same thing. *Renouncing Your Faith* is both a
/// walkthrough somebody wrote by hand and a task the client tracked with two
/// kill steps; filing those as two entries would give the reader two half
/// pages. So a name already present is merged into: the incoming record fills
/// in fields the existing one left empty, and its steps and dialogue are
/// adopted where the existing one has none. The richer description wins and
/// the flags accumulate.
fn merge_quests(into: &mut Vec<Quest>, incoming: Vec<Quest>) {
    for q in incoming {
        let key = q.name.trim().to_lowercase();
        match into.iter_mut().find(|e| e.name.trim().to_lowercase() == key) {
            None => into.push(q),
            Some(e) => {
                // Being tracked as a task is a property of the quest, not of
                // whichever record mentioned it, so it sticks once set.
                e.task |= q.task;
                e.weekly |= q.weekly;
                if e.giver.is_empty() {
                    e.giver = q.giver;
                }
                if e.zone.is_empty() {
                    e.zone = q.zone;
                }
                if e.reward.is_empty() {
                    e.reward = q.reward;
                }
                if e.start.is_empty() {
                    e.start = q.start;
                }
                if e.classes.is_empty() {
                    e.classes = q.classes;
                }
                if e.items.is_empty() {
                    e.items = q.items;
                }
                // A hand-written account is the better read, so it is not
                // overwritten — but a task's structured steps are worth
                // having where nobody wrote any prose.
                if e.steps.is_empty() {
                    e.steps = q.steps;
                }
                if e.dialogue.is_empty() {
                    e.dialogue = q.dialogue;
                }
                if e.updated == 0 {
                    e.updated = q.updated;
                }
            }
        }
    }
}

/// Tracked tasks, as quests.
///
/// The task report carries both definitions — what a task's steps *are* — and
/// instances, which are this character having been assigned one. The steps
/// come from the definition; from the instance only the name, whether it is
/// weekly, and the dialogue are kept. When it was assigned and how many times
/// it has been completed are progress and stay behind.
fn task_quests(path: &Path) -> Result<Vec<Quest>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let report: TaskReport = serde_json::from_str(&text)
        .with_context(|| format!("parsing {} as a task report", path.display()))?;

    fn render(steps: &[norrlog_core::task::TaskStepDef]) -> Vec<String> {
        steps
            .iter()
            .map(|st| match &st.kill_target {
                Some(t) if st.description.is_empty() => format!("Kill {t}"),
                _ => st.description.clone(),
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    // A definition exists for tasks nobody has been assigned yet, so it is
    // the wider source; an assigned task carries its own copy, which is what
    // the client actually showed.
    let defined: HashMap<String, Vec<String>> = report
        .definitions
        .iter()
        .map(|d| (d.name.to_lowercase(), render(&d.steps)))
        .collect();

    let mut out: Vec<Quest> = report
        .tasks
        .iter()
        .map(|t| Quest {
            name: t.name.clone(),
            steps: {
                let own = render(&t.steps);
                if own.is_empty() {
                    defined.get(&t.name.to_lowercase()).cloned().unwrap_or_default()
                } else {
                    own
                }
            },
            dialogue: t
                .dialogue
                .iter()
                .map(|l| QuestLine {
                    at: l.at,
                    speaker: l.speaker.clone(),
                    text: l.text.clone(),
                })
                .collect(),
            source: "task".to_string(),
            task: true,
            weekly: t.weekly,
            ..Default::default()
        })
        .collect();

    // Tasks that are defined but which nobody has been assigned are still
    // real quests, and are the only ones a reference can describe without a
    // player having done them.
    let assigned: std::collections::HashSet<String> =
        out.iter().map(|q| q.name.to_lowercase()).collect();
    for d in &report.definitions {
        if assigned.contains(&d.name.to_lowercase()) {
            continue;
        }
        out.push(Quest {
            name: d.name.clone(),
            steps: render(&d.steps),
            source: "task".to_string(),
            task: true,
            ..Default::default()
        });
    }
    Ok(out)
}

/// Achievement names, without when anybody earned them.
fn achievements(path: &Path) -> Result<Vec<Achievement>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let report: TaskReport = serde_json::from_str(&text)
        .with_context(|| format!("parsing {} as a task report", path.display()))?;

    let mut seen = std::collections::HashSet::new();
    Ok(report
        .achievements
        .iter()
        .filter(|a| !a.name.trim().is_empty())
        .filter(|a| seen.insert(a.name.to_lowercase()))
        .map(|a| Achievement {
            name: a.name.clone(),
            // A log line is a name and nothing else. The achievement window
            // supplies the rest, and ingest only ever adds detail.
            category: String::new(),
            requirements: Vec::new(),
        })
        .collect())
}

/// Recipes reconstructed from combines the log described.
///
/// The parser has already done the hard part; this reads its report and keeps
/// the parts that describe the *recipe* rather than the crafter. What is not
/// carried is the money — `unit_copper` and `total_copper` are what this
/// player paid their merchants, which belongs to the price data already
/// travelling per vendor, not to a recipe.
///
/// A product with no components observed at all is skipped: it would assert a
/// recipe that takes nothing, which is the one thing an absent component list
/// must never be confused with.
fn observed_recipes(path: &Path) -> Result<Vec<ObservedRecipe>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let report: TradeskillReport = serde_json::from_str(&text)
        .with_context(|| format!("parsing {} as a tradeskill report", path.display()))?;

    // Successes and failures live on the craft records, keyed by product.
    let mut attempts: HashMap<String, (u64, u64)> = HashMap::new();
    for c in &report.crafts {
        let e = attempts.entry(c.item.to_lowercase()).or_default();
        e.0 += c.successes as u64;
        e.1 += c.failures as u64;
    }

    let mut out = Vec::new();
    for c in &report.costs {
        if c.components.is_empty() {
            continue;
        }
        let (successes, failures) =
            attempts.get(&c.item.to_lowercase()).copied().unwrap_or((0, 0));
        out.push(ObservedRecipe {
            product: c.item.clone(),
            skill: c.skill.clone().unwrap_or_default(),
            basis: format!("{:?}", c.basis).to_lowercase(),
            combines: c.combines,
            costed: c.costed,
            successes,
            failures,
            components: c
                .components
                .iter()
                .map(|x| ObservedComponent {
                    item: x.item.clone(),
                    per_combine: x.per_combine,
                })
                .collect(),
            unpriced: c.unpriced.clone(),
        });
    }
    Ok(out)
}

/// The Plane of Sky chain, as quest walkthroughs.
///
/// The parser tracks Sky to answer "what do I still need", so every entry is
/// soaked in one character's progress: how many of each item they have
/// looted, turned in, and are holding. None of that is a fact about the
/// quest. What is left after dropping it — who gives it, the word that starts
/// it, what it wants, what it pays, and the giver's own words — is a
/// walkthrough, and slots into the same shape as a hand-written one.
fn sky_quests(path: &Path) -> Result<Vec<Quest>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let report: SkyReport = serde_json::from_str(&text)
        .with_context(|| format!("parsing {} as a sky report", path.display()))?;

    Ok(report
        .quests
        .iter()
        .map(|q| Quest {
            name: q.name.clone(),
            giver: q.giver.clone(),
            zone: "The Plane of Sky".to_string(),
            // The Sky chain is read from the client's own task window, which
            // does not say which achievement a task completes.
            achievement: String::new(),
            classes: if q.class.is_empty() { vec![] } else { vec![q.class.clone()] },
            start: if q.phrase.is_empty() {
                format!("Hail {} and ask about the test.", q.giver)
            } else {
                format!("Hail {}, then say \"{}\".", q.giver, q.phrase)
            },
            steps: Vec::new(),
            // Where an item comes from is part of the quest; how many this
            // character happens to be holding is not.
            items: q
                .items
                .iter()
                .map(|i| match i.source.as_deref().filter(|s| !s.is_empty()) {
                    Some(src) => format!("{} ({src})", i.name),
                    None => i.name.clone(),
                })
                .collect(),
            reward: q.reward.clone(),
            notes: String::new(),
            dialogue: q
                .giver_text
                .iter()
                .map(|l| QuestLine {
                    at: l.at,
                    speaker: q.giver.clone(),
                    text: l.text.clone(),
                })
                .collect(),
            source: "sky".to_string(),
            // The Sky chain predates the task system and is driven entirely
            // by hailing the giver, so none of it is tracked as a task.
            task: false,
            weekly: false,
            updated: 0,
            expansion: String::new(),
        })
        .collect())
}

/// Quest walkthroughs, minus the part that is about the player.
///
/// Read from a file eqdb owns rather than out of the parser's database, which
/// is where they used to live. A walkthrough is transcribed by hand — nothing
/// in a log states a quest's giver, its steps or its reward — so it is
/// reference data of exactly the kind this exporter already takes as files:
/// item tooltips, faction pairs, consider levels, map labels. It sat in
/// `history.db` only because the parser happened to own the editor, which made
/// a combat parser the sole home of knowledge it never derived.
///
/// Fields that describe the player rather than the quest are dropped on the
/// way in, as they always were: `status` is whether *this* character has
/// finished it, which is progress, not reference. Serde ignores it along with
/// anything else this build has not heard of.
///
/// A record that will not parse is skipped with a warning rather than failing
/// the export: one malformed quest should not cost a contributor their drops.
fn quests(path: &Path) -> Result<Vec<Quest>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    // A bare array, or an object with a `quests` key — the parser's own export
    // endpoint emits the array, so a file taken straight from it works as-is.
    let values: Vec<serde_json::Value> = match serde_json::from_str(&text) {
        Ok(serde_json::Value::Array(v)) => v,
        Ok(serde_json::Value::Object(mut o)) => match o.remove("quests") {
            Some(serde_json::Value::Array(v)) => v,
            _ => anyhow::bail!("{}: object has no `quests` array", path.display()),
        },
        Ok(_) => anyhow::bail!("{}: expected an array of quests", path.display()),
        Err(e) => anyhow::bail!("parsing {}: {e}", path.display()),
    };

    let mut out = Vec::new();
    let mut elsewhere = 0usize;
    for v in values {
        let name = v
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or_default()
            .to_string();
        // The same boundary check the other loaded files get, applied here
        // because this one is read as raw values rather than through
        // `only_this_game` and so slipped past it. This file held two Legends
        // quests — a race unlock and a deity renunciation, neither of which
        // EverQuest has — and they carried no tag, so nothing would have
        // stopped them being exported as this game's.
        if let Some(tag) = v.get("game").and_then(|g| g.as_str()) {
            if !tag.trim().is_empty()
                && norrlog_core::game::Game::parse(tag.trim())
                    != Some(eqdb_core::bundle::SITE_GAME)
            {
                elsewhere += 1;
                continue;
            }
        }
        match serde_json::from_value::<Quest>(v) {
            Ok(mut q) => {
                if q.name.trim().is_empty() {
                    q.name = name;
                }
                out.push(q);
            }
            Err(e) => eprintln!("eqdb-export: skipping quest {name:?}: {e}"),
        }
    }
    if elsewhere > 0 {
        eprintln!("eqdb-export: quests: left out {elsewhere} belonging to another game");
    }
    Ok(out)
}

/// AA purchases, aggregated past the player.
///
/// `aa_purchases` records who bought what and when. None of that leaves here:
/// the grouping drops the character, the server and the timestamp, keeping
/// only the ability, the rank, the running total invested, and how many
/// characters reported that figure. A public reference needs the figure; it
/// does not need to know whose character it was.
///
/// Grouping *includes* `spent`, so two characters reporting different totals
/// for the same rank produce two rows rather than one averaged one. That
/// disagreement is real information and the site shows it unresolved.
fn aa_observed(conn: &Connection) -> Result<Vec<AaObserved>> {
    if !has_table(conn, "aa_purchases")? {
        return Ok(Vec::new());
    }
    // Filtered by game like every other history query. It was the one that
    // could not be, because `aa_purchases` had no game column -- so a
    // contributor with a character in each game published both games' AA
    // purchases to whichever site asked, and 69 Legends-only abilities
    // reached this one. norrlog carries the tag now and backfills what it
    // can prove from the drops and kills of the same character on the same
    // server; a row it could not attribute keeps an empty game and is left
    // out here until its log is parsed again.
    let mut stmt = conn.prepare(
        &format!("SELECT ability, rank, spent, COUNT(*)
         FROM aa_purchases WHERE {NOT_EXCLUDED} AND {THIS_GAME}
         GROUP BY ability, rank, spent ORDER BY ability, rank, spent"),
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(AaObserved {
            ability: r.get(0)?,
            rank: r.get::<_, i64>(1)?.max(0) as u32,
            invested: r.get::<_, i64>(2)?.max(0) as u32,
            observations: r.get::<_, i64>(3)?.max(0) as u32,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn dedup_split(joined: &str) -> Vec<String> {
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

/// Fold the client's own AA listing into the wiki catalogue.
///
/// Two sources describing the same thing, and each knows something the other
/// does not. The wiki has categories, classes, requirements and — crucially —
/// how many ranks an ability has in total. The client dump has the ability's
/// id, a cost for every rank it listed, and a separate sentence for each.
///
/// Where they disagree about a cost, the client wins and nothing is thrown
/// away: the wiki's table is transcribed by hand and prints `?` for the ranks
/// nobody has bought, which are exactly the ranks a dump supplies. A `?` that
/// the client can fill stops being unknown; a number they both state and
/// disagree on is a wiki page that has gone stale.
///
/// An ability the wiki has never heard of is added rather than dropped. It is
/// a real ability — the client printed it — and a catalogue missing it is the
/// catalogue's problem.
/// The site's spelling of a class name.
///
/// Everything else here writes "Shadowknight" as one word -- the spell file's
/// own class table does, `tools/import-spells.py` does, and
/// `tools/import-aa-dump.py` normalises to it. The AA catalogue transcribed
/// from the wiki writes "Shadow Knight" with a space, and because a row's
/// classes accumulate rather than replace, the two survived side by side: the
/// class filter offered "Shadow Knight (6)" and "Shadowknight (258)" as
/// though they were different classes, and picking either hid most of what
/// the other could buy.
///
/// Matched loosely, on letters only, so a source that writes "shadow-knight"
/// or "ShadowKnight" lands in the same place. An unrecognised name is passed
/// through unchanged rather than dropped: a class this does not know about is
/// still a fact, and silently losing it would be worse than spelling it
/// oddly.
fn canonical_class(name: &str) -> String {
    const CLASSES: [&str; 16] = [
        "Warrior", "Cleric", "Paladin", "Ranger", "Shadowknight", "Druid",
        "Monk", "Bard", "Rogue", "Shaman", "Necromancer", "Wizard",
        "Magician", "Enchanter", "Beastlord", "Berserker",
    ];
    let loose = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii_alphabetic())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let want = loose(name);
    CLASSES
        .iter()
        .find(|c| loose(c) == want)
        .map(|c| c.to_string())
        .unwrap_or_else(|| name.trim().to_string())
}

fn merge_aa_dump(catalogue: &mut Vec<AaAbility>, dump: AaDumpFile) {
    let key = |s: &str| s.to_lowercase().replace(['`', '\'', '-', ' '], "");
    // Keyed on the game as well as the name. Keyed on the name alone — which
    // it was — an EverQuest listing found the EverQuest Legends row of the
    // same name and merged into it, so Innate Eminence went into the database
    // costing 7, which is EverQuest's price, over the 3 the Legends dump gave
    // for the same ability. Forty-four abilities share a name across the two
    // games and every one of them was wrong.
    //
    // Keyed on the name alone. It used to carry the game beside it, from
    // when one catalogue held both; there is one game now, so the pair would
    // be a constant paired with the thing actually being looked up.
    let mut by_name: std::collections::HashMap<String, usize> = catalogue
        .iter()
        .enumerate()
        .map(|(i, a)| (key(&a.name), i))
        .collect();

    let (mut filled, mut differed, mut added) = (0usize, 0usize, 0usize);
    for d in dump.abilities {
        let costs: Vec<Option<u32>> = d
            .ranks
            .iter()
            .map(|r| u32::try_from(r.cost).ok())
            .collect();
        let descriptions: Vec<String> = d
            .ranks
            .iter()
            .filter(|r| !r.description.is_empty())
            .map(|r| r.description.clone())
            .collect();

        // A dump that names another game is skipped rather than merged. One
        // merged file can carry several logs, and the tag is the only thing
        // that says which of them belong here.
        if let Some(tag) = d.game.as_deref() {
            if !tag.trim().is_empty()
                && norrlog_core::game::Game::parse(tag.trim())
                    != Some(eqdb_core::bundle::SITE_GAME)
            {
                continue;
            }
        }

        match by_name.get(&key(&d.name)).copied() {
            Some(i) => {
                let a = &mut catalogue[i];
                a.ability_id = Some(d.ability_id);
                a.rank_descriptions = descriptions;
                // Classes accumulate rather than replace. One dump proves
                // only the class it was taken from, and sixteen dumps of the
                // same ability are sixteen halves of the same fact.
                // Only fills a gap. The wiki catalogue is the better source
                // for a category where it has one, and a screenshot read
                // through OCR is not the thing to overwrite it with.
                if a.category.is_empty() && !d.category.is_empty() {
                    a.category = d.category.clone();
                }
                if a.expansion.is_empty() && !d.expansion.is_empty() {
                    a.expansion = d.expansion.clone();
                }
                if !d.classes.is_empty() {
                    let mut all = dedup_split(&a.class);
                    all.extend(d.classes.iter().cloned());
                    all = all.iter().map(|c| canonical_class(c)).collect();
                    all.sort();
                    all.dedup();
                    a.class = all.join("|");
                }
                for (rank, observed) in costs.iter().enumerate() {
                    let Some(observed) = *observed else { continue };
                    if a.costs.len() <= rank {
                        a.costs.resize(rank + 1, None);
                    }
                    match a.costs[rank] {
                        None => {
                            a.costs[rank] = Some(observed);
                            filled += 1;
                        }
                        Some(w) if w != observed => {
                            a.costs[rank] = Some(observed);
                            differed += 1;
                        }
                        Some(_) => {}
                    }
                }
                // The wiki's rank count stands unless something knows more.
                // The client only ever lists ranks still purchasable, so it
                // undercounts and never overcounts; the window's Cur/Max is
                // the ability's actual total and outranks both.
                a.ranks = a.ranks.max(costs.len() as u32).max(d.ranks_total);
            }
            None => {
                by_name.insert(key(&d.name), catalogue.len());
                catalogue.push(AaAbility {
                    name: d.name,
                    category: d.category,
                    expansion: d.expansion,
                    class: d
                        .classes
                        .iter()
                        .map(|c| canonical_class(c))
                        .collect::<Vec<_>>()
                        .join("|"),
                    ranks: d.ranks_total.max(costs.len() as u32),
                    costs,
                    description: descriptions.first().cloned().unwrap_or_default(),
                    requirements: String::new(),
                    ability_id: Some(d.ability_id),
                    rank_descriptions: descriptions,
                });
                added += 1;
            }
        }
    }
    if filled + differed + added > 0 {
        eprintln!(
            "eqdb-export: AA dump filled {filled} unknown cost(s), corrected \
             {differed} the wiki priced differently, added {added} ability(s) \
             the wiki does not list"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped example config must be readable by the program that reads
    /// configs.
    ///
    /// `deny_unknown_fields` is deliberate — a key nobody reads is usually a
    /// typo, and silently ignoring it means a setting that appears to be
    /// applied and is not. The cost is that refresh.sh and this program see
    /// the same file and must agree about every key in it, and they drifted:
    /// `inventory_dumps` was understood by the shell and rejected here, which
    /// killed a run after two hours of parsing, at the one step that comes
    /// after all of it.
    ///
    /// Reading the committed example is the cheapest thing that would have
    /// caught it, and it keeps catching it: any key added to the example, or
    /// to refresh.sh and then the example, has to be declared above.
    #[test]
    fn a_leading_tilde_in_the_config_is_expanded() {
        // The shell expands it before a flag arrives, so --history ~/x has
        // always worked and "history": "~/x" never had — and the example
        // ships exactly that.
        std::env::set_var("HOME", "/home/somebody");
        assert_eq!(
            expand_home(PathBuf::from("~/.config/norrlog/history.db")),
            PathBuf::from("/home/somebody/.config/norrlog/history.db")
        );
        // Only a leading one. A path that merely contains a tilde is a path.
        for untouched in ["/srv/eqldb/~odd/file", "build/x~1.json", "~notauser/x"] {
            assert_eq!(expand_home(PathBuf::from(untouched)), PathBuf::from(untouched));
        }
    }

    #[test]
    fn the_example_config_parses() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../eqdb.example.json");
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        if let Err(e) = serde_json::from_str::<Config>(&text) {
            panic!(
                "eqdb.example.json is not readable by eqdb-export: {e}\n\
                 A key refresh.sh reads has to be declared on Config too, \
                 even when this program ignores it."
            );
        }
    }



    fn rank(cost: i64, description: &str) -> AaDumpRank {
        AaDumpRank { cost, description: description.to_string() }
    }

    /// The same game still merges, which is the behaviour worth keeping: the
    /// client's price beats the wiki's, and its id fills one the wiki lacks.
    #[test]
    fn a_dump_still_corrects_the_catalogue_of_its_own_game() {
        let mut catalogue = vec![AaAbility {
            name: "Mental Clarity".into(),
            category: "General".into(),
            class: String::new(),
            // The window's Category column, which holds an expansion name —
            // a different fact from `category` above. Empty here: these tests
            // are about the merge key, and the wiki does not supply one.
            expansion: String::new(),
            ranks: 2,
            costs: vec![Some(99), None],
            description: String::new(),
            requirements: String::new(),
            ability_id: None,
            rank_descriptions: vec![],
        }];
        let dump = AaDumpFile {
            abilities: vec![AaDumpAbility {
                ability_id: 119,
                name: "Mental Clarity".into(),
                game: Some("eq".into()),
                classes: vec!["Enchanter".into()],
                category: String::new(),
                expansion: String::new(),
                // Zero is "no screenshot covered it", which is the honest state
                // for a fixture about merging rather than about rank counts.
                ranks_total: 0,
                ranks: vec![rank(2, "one point"), rank(3, "two points")],
            }],
        };
        merge_aa_dump(&mut catalogue, dump);

        assert_eq!(catalogue.len(), 1, "one game, one row");
        assert_eq!(catalogue[0].costs, vec![Some(2), Some(3)], "the client corrects and fills");
        assert_eq!(catalogue[0].ability_id, Some(119));
    }

    /// A file that says nothing about its game is refused, not trusted.
    ///
    /// `only_this_game` keeps a row that does not say, which is right when
    /// the other rows do say and wrong when none of them can. The daemon's
    /// endpoints are the second case, and treating them as the first put 95
    /// Legends quests into an EverQuest bundle: the file had no tag at any
    /// level, so every row "did not say" and the filter passed all of them.
    #[test]
    fn a_file_with_no_game_is_left_out() {
        let path = std::path::Path::new("build/sky.json");
        // What `fetch-parsed.sh` used to write.
        assert!(!file_is_this_game(r#"{"quests":[]}"#, "sky report", path).unwrap());
        // What it writes now.
        assert!(file_is_this_game(
            r#"{"game":"everquest","quests":[]}"#, "sky report", path
        )
        .unwrap());
        // And the case this was all about.
        assert!(!file_is_this_game(
            r#"{"game":"everquest-legends","quests":[]}"#, "sky report", path
        )
        .unwrap());
        // An empty tag is no tag.
        assert!(!file_is_this_game(r#"{"game":"  ","quests":[]}"#, "sky report", path).unwrap());
    }

    /// The merge in `only_this_game` is a boundary check, so it is worth
    /// stating what it does with each of the three cases it can meet.
    #[test]
    fn a_loaded_file_keeps_only_this_games_rows() {
        let text = r#"{"hits":[
            {"creature":"a","game":"everquest"},
            {"creature":"b","game":"eq"},
            {"creature":"c","game":"everquest-legends"},
            {"creature":"d","game":"eql"},
            {"creature":"e"},
            {"creature":"f","game":""}
        ]}"#;
        let out = only_this_game(text, "test").unwrap();
        let d: serde_json::Value = serde_json::from_str(&out).unwrap();
        let kept: Vec<&str> = d["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["creature"].as_str().unwrap())
            .collect();
        // This game under either of its names; the other game under neither;
        // and an untagged row kept, because an absent tag is a row from
        // before the convention rather than a claim about another game.
        assert_eq!(kept, vec!["a", "b", "e", "f"]);
    }

    /// A file with no rows to filter comes back unchanged rather than
    /// reshaped, so a loader that does not care about games is unaffected.
    #[test]
    fn a_file_with_no_game_tags_is_left_alone() {
        let text = r#"{"items":[{"name":"Coarse Silk"}],"note":"x"}"#;
        let out = only_this_game(text, "test").unwrap();
        let d: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(d["items"].as_array().unwrap().len(), 1);
        assert_eq!(d["note"], "x");
    }

    /// A dump tagged for the other game is skipped rather than merged. One
    /// merged file can carry several logs, and the tag is the only thing that
    /// says which of them belong here.
    #[test]
    fn a_dump_from_the_other_game_is_skipped() {
        let mut catalogue: Vec<AaAbility> = vec![];
        let dump = AaDumpFile {
            abilities: vec![AaDumpAbility {
                ability_id: 7,
                name: "Nameless".into(),
                game: Some("everquest-legends".into()),
                classes: vec![],
                category: String::new(),
                expansion: String::new(),
                // Zero is "no screenshot covered it", which is the honest state
                // for a fixture about merging rather than about rank counts.
                ranks_total: 0,
                ranks: vec![rank(1, "only rank")],
            }],
        };
        merge_aa_dump(&mut catalogue, dump);
        assert!(catalogue.is_empty(), "the other game's dump added nothing");
    }
}

#[cfg(test)]
mod class_tests {
    use super::*;

    fn ability(id: u32, name: &str, classes: &[&str]) -> AaDumpAbility {
        AaDumpAbility {
            ability_id: id,
            name: name.into(),
            game: Some("eq".into()),
            classes: classes.iter().map(|c| c.to_string()).collect(),
            category: String::new(),
            expansion: String::new(),
            ranks_total: 0,
            ranks: vec![AaDumpRank { cost: 1, description: "rank one".into() }],
        }
    }

    /// Sixteen dumps, one ability, sixteen halves of the same fact.
    ///
    /// A listing proves only the class it was taken from, so classes have to
    /// accumulate. Replacing would leave whichever class was imported last.
    /// The wiki's spelling and the client's are the same class.
    ///
    /// They used to survive side by side, because a row's classes accumulate
    /// rather than replace: the filter offered "Shadow Knight (6)" and
    /// "Shadowknight (258)" as two entries, and picking either hid most of
    /// what the other could buy.
    #[test]
    fn a_class_has_one_spelling() {
        for wrote in ["Shadow Knight", "shadow knight", "ShadowKnight", "shadow-knight"] {
            assert_eq!(canonical_class(wrote), "Shadowknight", "{wrote}");
        }
        // The other fifteen already agree, and must come back untouched.
        for same in ["Warrior", "Beastlord", "Necromancer"] {
            assert_eq!(canonical_class(same), same);
        }
        // A name this does not know is passed through rather than dropped: a
        // class nobody has heard of is still a fact about the ability.
        assert_eq!(canonical_class("Sorcerer"), "Sorcerer");

        // And the two do not survive a merge as separate entries.
        let mut catalogue = vec![AaAbility {
            name: "Abyssal Steed".into(),
            class: "Shadow Knight".into(),
            ranks: 1,
            ..Default::default()
        }];
        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(571, "Abyssal Steed", &["Shadowknight"])] },
        );
        assert_eq!(catalogue[0].class, "Shadowknight");
    }

    #[test]
    fn classes_accumulate_across_dumps() {
        let mut catalogue: Vec<AaAbility> = vec![];

        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(15, "Innate Metabolism", &["Shadowknight"])] },
        );
        assert_eq!(catalogue[0].class, "Shadowknight");

        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(15, "Innate Metabolism", &["Wizard"])] },
        );
        assert_eq!(catalogue.len(), 1, "still one ability");
        assert_eq!(catalogue[0].class, "Shadowknight|Wizard", "and now two classes");

        // A repeat says nothing new and must not double the entry.
        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(15, "Innate Metabolism", &["Wizard"])] },
        );
        assert_eq!(catalogue[0].class, "Shadowknight|Wizard");
    }

    /// An unmarked dump must not erase what marked ones established.
    #[test]
    fn a_dump_without_a_marker_leaves_the_classes_alone() {
        let mut catalogue: Vec<AaAbility> = vec![];
        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(15, "Innate Metabolism", &["Cleric"])] },
        );
        merge_aa_dump(
            &mut catalogue,
            AaDumpFile { abilities: vec![ability(15, "Innate Metabolism", &[])] },
        );
        assert_eq!(catalogue[0].class, "Cleric");
    }
}
