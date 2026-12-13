//! The contribution bundle: everything one machine's parses know, in a form
//! another machine can read.
//!
//! A bundle is the whole contract between the parser and the site. It is a
//! single JSON document rather than a stream of updates because that makes it
//! an object you can hold: keep it, diff it, re-ingest it, hand it to someone
//! else, or throw the site away and rebuild from the bundles on file.
//!
//! Two properties are load-bearing:
//!
//! * **A bundle is complete, not incremental.** It states everything its
//!   contributor knows at the moment it was written, because the history it
//!   is drawn from is already cumulative across every log ever parsed on that
//!   machine. Ingest therefore *replaces* a contributor's facts rather than
//!   adding to them — see [`crate::store`]. An incremental bundle would need
//!   the two sides to agree on what had already been sent, which is a
//!   synchronisation problem neither side is in a position to solve.
//!
//! * **Nothing derived is carried.** Counts and their denominators travel;
//!   rates do not. A drop sighting says how many times an item was looted and
//!   how many times the creature was killed, and refuses to divide them,
//!   because kills are counted whether or not the corpse was looted and the
//!   quotient is a floor rather than a rate. Publishing the floor as if it
//!   were the rate is the one mistake this format is shaped to prevent.
//!
//! Filesystem paths are deliberately absent. A log's path names a person's
//! home directory and says nothing about the game, so each log appears as a
//! stable opaque id plus the character and server it belongs to — which are
//! public in-game facts already.
//!
//! # The game is declared once, at the top
//!
//! Every row used to carry its own game tag, from when one schema served both
//! games. It does not any more: eqdb holds EverQuest and eqldb holds EverQuest
//! Legends, so a tag repeated across eighteen row types was eighteen chances
//! to disagree with itself about a question the site had already answered.
//!
//! What the tag was actually *for* survives, because it is worth keeping: it
//! is what stops an eqldb bundle being ingested here, and the two games are
//! indistinguishable line by line. So the bundle names its game once, in
//! [`Bundle::game`], and ingest refuses anything that is not this site's. One
//! check at the boundary, rather than a column on every table behind it.

use norrlog_core::bestiary::NpcProfile;
use norrlog_core::game::Game;
use norrlog_core::recipe::Recipe;
use serde::{Deserialize, Serialize};

/// The one game this site holds.
pub const SITE_GAME: Game = Game::EverQuest;

/// Bumped when a reader can no longer make sense of an older document.
///
/// Adding an optional field does not need a bump; removing one, or changing
/// what an existing field means, does.
///
/// 2 dropped the per-row `game` field in favour of [`Bundle::game`]. A
/// version 1 document still deserialises — the removed fields were all
/// `#[serde(default)]` and unknown fields are ignored — but it arrives with an
/// empty `game`, which ingest rejects rather than assuming. That is the
/// intended behaviour and not an oversight: a version 1 bundle genuinely does
/// not state, in one place, which game it describes.
pub const BUNDLE_VERSION: u32 = 2;

/// One contributor's complete statement of what their parses have observed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bundle {
    pub bundle_version: u32,
    /// When the bundle was written, in seconds since the epoch.
    pub generated_at: i64,
    /// What wrote it, name and version, for when a bad export needs tracing
    /// back to the code that produced it.
    pub generator: String,
    /// Who is asserting all of this. The ingest key: a second bundle from the
    /// same contributor replaces the first one's facts entirely.
    pub contributor: String,
    /// Which game every row in this document describes.
    ///
    /// The one place the game appears, and the only thing standing between an
    /// eqldb bundle and this site's database. EverQuest and EverQuest Legends
    /// share a client and a log format, so nothing further down the document
    /// can be inspected to tell them apart — by the time a drop row is being
    /// read, the question is already unanswerable.
    ///
    /// Empty rather than defaulted to this site's game, because a bundle that
    /// does not say is a bundle nobody can place, and guessing is the failure
    /// this field exists to prevent. Ingest rejects it.
    #[serde(default)]
    pub game: String,
    /// Free text the contributor wants carried alongside the data.
    #[serde(default)]
    pub note: String,

    /// The logs behind the numbers, named without naming the filesystem.
    #[serde(default)]
    pub logs: Vec<LogSource>,

    #[serde(default)]
    pub drops: Vec<DropRow>,
    #[serde(default)]
    pub kills: Vec<KillRow>,
    #[serde(default)]
    pub vendors: Vec<VendorRow>,
    /// Creature profiles, exactly as the parser's bestiary models them.
    #[serde(default)]
    pub creatures: Vec<NpcProfile>,

    #[serde(default)]
    pub quests: Vec<Quest>,
    #[serde(default)]
    pub achievements: Vec<Achievement>,
    /// Tooltip readings, transcribed from screenshots.
    #[serde(default)]
    pub item_facts: Vec<ItemFacts>,
    /// Which creatures move which factions, from the log.
    #[serde(default)]
    pub faction_hits: Vec<FactionHit>,
    /// What handing an item to an NPC moves, from the log.
    #[serde(default)]
    pub turnins: Vec<TurnIn>,
    /// Levels and rare markers, from consider lines.
    #[serde(default)]
    pub considers: Vec<Consider>,
    /// The game's own item ids, from an inventory dump.
    #[serde(default)]
    pub item_ids: Vec<ItemId>,
    /// Where things stand in a zone, walked and `/loc`'d by hand.
    #[serde(default)]
    pub markers: Vec<ZoneMarker>,
    /// Which archive a zone's map is drawn from, learned from `/who`.
    #[serde(default)]
    pub zone_shortnames: Vec<ZoneShortname>,
    /// The servers observed, and what rules each plays by.
    #[serde(default)]
    pub servers: Vec<ServerRules>,
    /// The game's expansions, in release order.
    #[serde(default)]
    pub expansions: Vec<Expansion>,
    /// Which expansion each zone belongs to.
    #[serde(default)]
    pub expansion_zones: Vec<ExpansionZone>,
    /// What each ruleset means, for a page that has to explain itself.
    #[serde(default)]
    pub rulesets: Vec<Ruleset>,

    /// The AA catalogue, as transcribed from the wiki.
    #[serde(default)]
    pub aa: Vec<AaAbility>,
    /// What the parses actually saw bought, aggregated past the player.
    #[serde(default)]
    pub aa_observed: Vec<AaObserved>,
    #[serde(default)]
    pub aa_note: String,
    #[serde(default)]
    pub aa_source: String,

    /// Recipes nobody wrote down — reconstructed from combines in a log.
    #[serde(default)]
    pub observed_recipes: Vec<ObservedRecipe>,

    /// The recipe book, carried whole so its hand-maintained prose survives.
    #[serde(default)]
    pub recipes: Vec<Recipe>,
    /// The book's own note about what it is and how it was assembled.
    #[serde(default)]
    pub recipe_note: String,
    /// Items that a combine hands back rather than consumes.
    #[serde(default)]
    pub recipe_tools: Vec<String>,
}

impl Bundle {
    pub fn new(contributor: impl Into<String>, generated_at: i64) -> Bundle {
        Bundle {
            bundle_version: BUNDLE_VERSION,
            generated_at,
            generator: concat!("eqdb-export ", env!("CARGO_PKG_VERSION")).to_string(),
            contributor: contributor.into(),
            game: SITE_GAME.slug().to_string(),
            note: String::new(),
            logs: Vec::new(),
            drops: Vec::new(),
            kills: Vec::new(),
            vendors: Vec::new(),
            creatures: Vec::new(),
            quests: Vec::new(),
            achievements: Vec::new(),
            item_facts: Vec::new(),
            faction_hits: Vec::new(),
            turnins: Vec::new(),
            considers: Vec::new(),
            item_ids: Vec::new(),
            markers: Vec::new(),
            zone_shortnames: Vec::new(),
            servers: Vec::new(),
            rulesets: Vec::new(),
            expansions: Vec::new(),
            expansion_zones: Vec::new(),
            aa: Vec::new(),
            aa_observed: Vec::new(),
            aa_note: String::new(),
            aa_source: String::new(),
            observed_recipes: Vec::new(),
            recipes: Vec::new(),
            recipe_note: String::new(),
            recipe_tools: Vec::new(),
        }
    }

    /// Reject a document this build cannot read, and say which it was.
    pub fn check_version(&self) -> anyhow::Result<()> {
        if self.bundle_version > BUNDLE_VERSION {
            anyhow::bail!(
                "bundle is version {} but this build understands only up to {BUNDLE_VERSION}; \
                 upgrade eqdb rather than ingesting it partially",
                self.bundle_version
            );
        }
        Ok(())
    }

    /// Refuse a bundle describing a game this site does not hold.
    ///
    /// The failure this prevents is silent and permanent. EverQuest and
    /// EverQuest Legends share a client and a log format, so an eqldb bundle
    /// ingested here would insert cleanly, render correctly and be wrong —
    /// Legends drops filed as EverQuest drops, with nothing in the data left
    /// to tell the two apart afterwards. There is no repair short of knowing
    /// which contributor it was and deleting them.
    ///
    /// The tag arrives as free text — a config file, a flag on an importer, a
    /// hand-edited document — and the games are known by several names each.
    /// "eq", "classic" and "everquest" are one game to a person, so it is
    /// resolved through [`Game::parse`], the same table the parser uses,
    /// rather than compared as a string.
    pub fn check_game(&self) -> anyhow::Result<()> {
        let declared = self.game.trim();
        if declared.is_empty() {
            anyhow::bail!(
                "bundle does not say which game it describes. Bundles written before \
                 version {BUNDLE_VERSION} tagged each row instead of the document; \
                 re-export with a current eqdb-export rather than assuming it is {}",
                SITE_GAME.label()
            );
        }
        match Game::parse(declared) {
            Some(g) if g == SITE_GAME => Ok(()),
            Some(g) => anyhow::bail!(
                "bundle describes {g}, but this site holds {}. Ingesting it would file \
                 {g}'s drops, prices and creatures as {}'s own, and nothing in the data \
                 would afterwards distinguish them",
                SITE_GAME.label(),
                SITE_GAME.label(),
            ),
            None => anyhow::bail!(
                "bundle declares game {declared:?}, which is not a game this knows. \
                 It is refused rather than guessed at: this site holds {}",
                SITE_GAME.label(),
            ),
        }
    }

    /// A one-line census, for the ingest log and the export's own report.
    pub fn summary(&self) -> String {
        format!(
            "{} drops, {} kill tallies, {} vendor prices, {} creatures, {} recipes, \
             {} observed recipes, {} quests, {} AAs ({} observations), \
             {} tooltip readings, {} faction pairs, {} turn-in pairs, \
             {} considered, {} item ids, {} map markers, {} logs",
            self.drops.len(),
            self.kills.len(),
            self.vendors.len(),
            self.creatures.len(),
            self.recipes.len(),
            self.observed_recipes.len(),
            self.quests.len(),
            self.aa.len(),
            self.aa_observed.len(),
            self.item_facts.len(),
            self.faction_hits.len(),
            self.turnins.len(),
            self.considers.len(),
            self.item_ids.len(),
            self.markers.len(),
            self.logs.len(),
        )
    }
}

/// A log file, identified without disclosing where it lives.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogSource {
    /// Stable hash of the path. Two exports from the same machine agree on
    /// it; nobody else can turn it back into a path.
    pub id: String,
    pub character: String,
    pub server: String,
    pub bytes: u64,
    pub last_seen: i64,
}

/// One item seen dropping from one creature.
///
/// `looted` and `quantity` differ: three drops of a stack of four is three
/// sightings and twelve items, and which one you want depends on the question.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropRow {
    /// The server this was looted on, as the log filename spells it.
    ///
    /// Carried per row even though the site pools by ruleset, because the two
    /// questions are different. "What do these rules produce" is what a reader
    /// wants; "which server said so" is what makes the answer checkable — a
    /// surprising drop can be traced to the log it came from, and a server
    /// added to the wrong ruleset can be found and moved without re-collecting
    /// anything.
    #[serde(default)]
    pub server: String,
    /// Which rules that server plays by. Resolved at export from
    /// `assets/servers.json`; "standard" when the server is not listed.
    #[serde(default)]
    pub ruleset: String,
    pub item: String,
    pub npc: String,
    /// Every zone the pairing was seen in. A creature is not always confined
    /// to one.
    #[serde(default)]
    pub zones: Vec<String>,
    pub looted: u64,
    pub quantity: u64,
    pub first_seen: i64,
    pub last_seen: i64,
}

/// How many times a creature was killed — the denominator, travelling
/// separately because it is collected separately and is a floor of its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KillRow {
    pub npc: String,
    pub kills: u64,
}

/// A recipe reconstructed from watching somebody make the thing.
///
/// This is a different kind of claim from a recipe book entry and is kept in
/// its own type rather than dressed up as one. The book says what a recipe
/// *is*; this says what was seen going in, across however many combines the
/// log happened to describe — and the client only announces components drawn
/// from a depot, so a combine worked out of your bags announces nothing at
/// all.
///
/// Hence `per_combine` being a float, which is the honest part. *Metal Bits*
/// shows `Small Piece of Ore ×2` cleanly because all 547 combines revealed
/// their inputs. *Banded Gorget* shows `Sheet Metal ×0.30` because only some
/// of its 95 combines did, and nothing distinguishes a complete observation
/// from a partial one. Rounding that to a whole number would turn a coverage
/// figure into a quantity and state a recipe nobody has actually established.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObservedRecipe {
    pub product: String,
    #[serde(default)]
    pub skill: String,
    /// "observed" when the components were seen in the log, "recipe" when the
    /// figure was taken from the book because the log never revealed any.
    #[serde(default)]
    pub basis: String,
    /// Attempts, successes and failures alike — a failed combine eats its
    /// components too.
    pub combines: u64,
    /// Attempts whose components the log actually revealed. The denominator
    /// behind every `per_combine` below.
    pub costed: u64,
    #[serde(default)]
    pub successes: u64,
    #[serde(default)]
    pub failures: u64,
    #[serde(default)]
    pub components: Vec<ObservedComponent>,
    /// Components seen going in that no purchase has ever priced.
    #[serde(default)]
    pub unpriced: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObservedComponent {
    pub item: String,
    /// Average count per combine that revealed components. A whole number
    /// means every observation agreed; a fraction means they did not, and is
    /// evidence of partial observation rather than of a fractional recipe.
    pub per_combine: f64,
}

/// One Alternate Advancement ability, as the catalogue describes it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AaAbility {
    pub name: String,
    /// "General", "Archetype", "Class" or "Special".
    #[serde(default)]
    pub category: String,
    /// Empty unless `category` is "Class".
    #[serde(default)]
    pub class: String,
    /// The expansion the ability arrived in, as the AA window's own Category
    /// column names it. A different fact from `category` above, which is the
    /// window's tab; the two share a word and nothing else.
    #[serde(default)]
    pub expansion: String,
    pub ranks: u32,
    /// The cost of each rank, in order.
    ///
    /// `None` is a rank nobody has established — the wiki writes those as
    /// "?" — and is emphatically not zero. Zero is itself a real cost,
    /// meaning the rank is granted rather than bought, and the two must not
    /// collapse into each other: eqdb can sometimes fill an unknown from its
    /// own observations, which only works while the unknown is still visible.
    #[serde(default)]
    pub costs: Vec<Option<u32>>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub requirements: String,
    /// The game's own id for the ability, where a client dump supplied one.
    ///
    /// The wiki knows abilities only by name, which makes two abilities that
    /// share a name into one row and loses a renamed one entirely. The client
    /// prints `Ability #119`, which is what the ability actually is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ability_id: Option<u32>,
    /// What each rank does, in the client's own words.
    ///
    /// The wiki has one sentence for a whole ability; the client describes
    /// every rank separately, and the difference between them is the point —
    /// Mental Clarity restores one point of mana at its first rank and four
    /// at its fourth.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rank_descriptions: Vec<String>,
}

/// What the parses saw of one ability at one rank.
///
/// This is the part derived from play, and it is aggregated past the player
/// on purpose. The parser records who bought what and when; a public
/// reference has no use for that and no business publishing it. What survives
/// is the figure and how many characters reported it — enough to show that
/// two characters disagree, without saying which.
///
/// `invested` is *cumulative*: the running total sunk into the ability
/// through this rank, not the price of the rank itself. That is what the
/// parser records, and reading it as a rank price gets the arithmetic wrong.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AaObserved {
    pub ability: String,
    pub rank: u32,
    pub invested: u32,
    pub observations: u32,
}

/// A quest walkthrough: how to start it, what it wants, what it gives.
///
/// This is the one type eqdb has to declare for itself rather than borrowing
/// from the parser. The parser's `QuestRecord` lives in `norrlogd`, which is
/// a binary with no library target, so there is nothing to depend on. Field
/// names match so the JSON deserialises straight across, and every field is
/// `#[serde(default)]` so a parser that grows a new one does not break an
/// older reader.
///
/// The mismatch is deliberate in one direction: `QuestRecord` also carries
/// `status` — whether *this player* has finished it. That is progress, not
/// reference, and a public site has no business publishing whether someone
/// has done a quest yet. It is dropped on export rather than carried and
/// hidden.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Quest {
    pub name: String,
    #[serde(default)]
    pub giver: String,
    #[serde(default)]
    pub zone: String,
    /// Classes it applies to. Empty means any.
    #[serde(default)]
    pub classes: Vec<String>,
    /// How to start it — the hail, the keyword, the prerequisite.
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub items: Vec<String>,
    #[serde(default)]
    pub reward: String,
    #[serde(default)]
    pub notes: String,
    /// Quest text as the client printed it.
    #[serde(default)]
    pub dialogue: Vec<QuestLine>,
    /// Where the *description* came from: "manual", "task" or "sky".
    #[serde(default)]
    pub source: String,
    /// The achievement this quest completes, by name, or empty.
    ///
    /// A transcriber's claim like the steps and the reward, not something a
    /// log states — but a checkable one: the name has to match an achievement
    /// in the client's own table for the page to show it.
    #[serde(default)]
    pub achievement: String,
    /// Whether the game tracks this as a task.
    ///
    /// A quest and a task are the same thing seen from two sides — the task
    /// system is how the modern client tracks a quest. Older quests are
    /// driven entirely by talking to somebody and never appear in it, so the
    /// absence of a task is a fact about the quest's vintage rather than a
    /// hole in the record, and the page says which it is.
    #[serde(default)]
    pub task: bool,
    /// A task that resets weekly rather than being done once.
    #[serde(default)]
    pub weekly: bool,
    #[serde(default)]
    pub updated: i64,
    /// The expansion the quest belongs to, where the source knows it exactly.
    ///
    /// A zone name does not settle it: the client lists The Great Divide
    /// under Scars of Velious and again under Torment of Velious, so a task
    /// there could be either. A task read off the wire names its zone by id,
    /// which does settle it, and says so here. Empty means "go by the zone".
    #[serde(default)]
    pub expansion: String,
}

/// What an item's own tooltip says about it.
///
/// Nothing in a log states an item's stats, so this is the one part of eqdb
/// that comes from somebody looking at the game and writing down what they
/// saw. That makes it the weakest evidence here and it is labelled as such —
/// `source` and `evidence` travel with every record so a surprising number
/// can be traced back to the screenshot it was read from and checked.
///
/// **Values are as observed at `tier`, never converted to a base.** A +10
/// weapon's numbers are not the item's base numbers, and while the grade rule
/// could in principle be inverted, doing so silently would publish an
/// inference as a measurement. A base-tier reading is simply worth more, and
/// where both exist the two together test the rule instead of assuming it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemFacts {
    /// The name as the tooltip shows it, grade included.
    pub item: String,
    /// Where the tooltip was read. An item's flags are not universal: the same
    /// item is NO DROP on a standard server, tradeable on Firiona Vie, and on
    /// Lethar its class and race lines say ALL. A reading with no server is a
    /// reading nobody can place.
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub ruleset: String,
    /// How this was established: "screenshot" today.
    #[serde(default)]
    pub source: String,
    /// Whether the client's "Unmodified" box was ticked when the screenshot
    /// was taken.
    ///
    /// The item window shows an item as *this character* sees it unless that
    /// box is ticked, and the box is off by default. So a reading may carry
    /// the observer's own alternate advancement and heroic modifiers baked
    /// into the numbers, which is the one way a tooltip transcription can be
    /// faithful and still wrong.
    ///
    /// `None` means nobody recorded which state it was in, which is what
    /// every reading taken before this field existed honestly is. It is not
    /// `false`: a reading that might be unmodified is not the same as one
    /// known to be modified, and collapsing the two would turn an open
    /// question into a false claim.
    ///
    /// Augments, at least, are not the problem: all eight exaltation tooltips
    /// on file grant an effect and no stat, so nothing slotted into an item
    /// has been seen to move its numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmodified: Option<bool>,
    /// What to look at to check the reading — a screenshot filename.
    #[serde(default)]
    pub evidence: String,

    /// "Lore Equipped", "No Trade", "Placeable", "Quest" and friends.
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub classes: Vec<String>,
    #[serde(default)]
    pub races: Vec<String>,
    /// "Primary", "Primary Secondary", and so on.
    #[serde(default)]
    pub slot: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub weight: Option<f64>,
    #[serde(default)]
    pub skill: String,

    #[serde(default)]
    pub base_dmg: Option<u32>,
    #[serde(default)]
    pub delay: Option<u32>,
    #[serde(default)]
    pub dmg_bon: Option<u32>,
    /// The tooltip prints this, and it must equal `base_dmg / delay`. That
    /// redundancy is the whole reason it is carried: see
    /// [`crate::items::check_ratio`].
    #[serde(default)]
    pub ratio: Option<f64>,

    #[serde(default)]
    pub stats: Vec<ItemStat>,
    /// Focus, click, proc and combat effects, as printed.
    #[serde(default)]
    pub effects: Vec<String>,
    /// What is slotted into the item's exaltation sockets.
    ///
    /// Kept apart from `effects` because an exaltation is removable: the
    /// augment can be taken out and put in something else, so the effect it
    /// grants belongs to the augment and not to the item holding it. An
    /// effect listed on a weapon may be the weapon's own or may be on loan,
    /// and the two are different claims.
    #[serde(default)]
    pub augments: Vec<Augment>,
    /// Readable text, for a note or a book. The client shows it in a window
    /// of its own and never writes it to the log, so a screenshot is the only
    /// way it can be recorded at all.
    #[serde(default)]
    pub note: String,
    /// The item's Lore tab, where it has one.
    ///
    /// A separate field rather than more prose in `note`, because it is a
    /// separate tab in the client and a separate screenshot to capture: the
    /// Description tab does not show it, so an item can have stats recorded
    /// and lore still missing. Empty means nobody has photographed the tab,
    /// not that the item has no lore.
    #[serde(default)]
    pub lore: String,
    #[serde(default)]
    pub value_copper: Option<u64>,
}

/// One exaltation socket and what is in it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Augment {
    /// "Focus", "Click", "Worn", "Proc", "Ornamentation".
    pub slot: String,
    /// The augment's name as printed. Empty sockets are not recorded.
    pub item: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemStat {
    pub name: String,
    pub value: i64,
    /// The heroic half, where the tooltip shows one: EverQuest writes
    /// "Strength: 42 +19", two numbers for one line. Legends has no such
    /// thing, so this is absent on every reading taken there rather than
    /// zero — a zero would claim the tooltip said "+0", which it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heroic: Option<i64>,
}

/// What killing one creature does to one faction.
///
/// Attribution is possible because the client prints faction adjustments
/// *before* the death they belong to, so a run of them is assigned to the
/// death that follows. Bursts with no death after them — a turn-in, or a kill
/// whose death line never printed — are dropped rather than guessed at, which
/// is why `kills` here is a floor on how often the creature was actually
/// killed and never a total.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactionHit {
    pub creature: String,
    /// Where it was killed. Part of the key, not a decoration: an orc
    /// centurion in West Commonlands moves Freeport's factions and one in
    /// Crushbone moves Faydwer's, and they share nothing but a name.
    #[serde(default)]
    pub zone: String,
    pub faction: String,
    /// Every distinct adjustment seen, with how often. A creature whose hit
    /// never varies has one entry; one that does keeps both, because an
    /// average of two amounts is a number nobody was ever awarded.
    #[serde(default)]
    pub adjustments: Vec<FactionAmount>,
    /// Attributed kills behind this pairing.
    pub kills: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactionAmount {
    pub amount: i64,
    pub times: u64,
}

/// What handing one item to one NPC does to one faction.
///
/// The other half of faction, and the half a quest page is actually asked
/// about. Killing is not the only way standing moves, and a walkthrough that
/// lists two acceptable turn-in items is useless without the thing that
/// separates them: a Metal Bit moves New Sebilisian Expedition by 5 and a
/// Small Piece of High Quality Ore by 10, so the ore is worth twice the trip.
///
/// Keyed on the item and the NPC rather than on the quest. The same item
/// handed to two people is two different bargains, and an item's worth is a
/// fact about the item — it stays true for a quest nobody has written up yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnIn {
    pub npc: String,
    pub item: String,
    pub faction: String,
    /// Every distinct adjustment seen, with how often — the same rule as
    /// [`FactionHit`]. **This is the durable part.** The amount per
    /// acknowledgement is a property of the exchange and does not depend on
    /// how much anybody happened to hand over.
    #[serde(default)]
    pub adjustments: Vec<FactionAmount>,
    /// How many items went across.
    pub offered: u64,
    /// In how many gestures. One offer of four hundred is not four hundred
    /// offers, and the two numbers answer different questions.
    #[serde(default)]
    pub handins: u64,
}

/// What considering a creature reported.
///
/// The consider line is the only place a log states a creature's level —
/// nothing in its death, its loot or its melee carries one. It also marks
/// rare spawns, and that mark is asymmetric evidence: seeing it proves a rare
/// version exists, while not seeing it proves only that nobody has met one.
///
/// The attitude in the same line is deliberately absent. Whether something
/// scowls at you or regards you indifferently is your faction standing, not a
/// property of the creature, and would read differently for someone else.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Consider {
    pub creature: String,
    /// Every level seen, with how often. One name can cover spawns at
    /// several, and a mean of 27 and 31 describes neither.
    #[serde(default)]
    pub levels: Vec<ConsiderLevel>,
    pub rare: bool,
    pub considers: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConsiderLevel {
    pub level: u32,
    pub times: u64,
}

/// An item paired with the game's own identifier for it.
///
/// The first canonical key eqdb has had. Everything else here is matched on
/// names, which vary by article, case and grade suffix; an id does not. It is
/// also grade independent — a base and a +4 of the same item share one — which
/// is direct confirmation that a grade belongs to a copy rather than to an
/// item, the assumption the whole base-name model rests on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemId {
    pub item: String,
    pub item_id: u32,
    /// Grades somebody has been seen holding. Evidence that those grades
    /// exist, and nothing about the ones between.
    #[serde(default)]
    pub grades_held: Vec<u8>,
}

/// Where one thing stands in one zone.
///
/// Walked by hand: somebody hailed the thing and typed `/loc`, so this is an
/// observation like a drop or a price and travels the same way. The position
/// is in EQ *map* coordinates, which is what the client's map files and the
/// SVGs exported from them use — no projection is needed to draw it.
///
/// Keyed on the zone's archive shortname rather than its display name. Two
/// difficulty variants of a zone share one archive and therefore one map, so
/// the display name does not identify the picture a marker belongs on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneMarker {
    pub name: String,
    /// The archive the zone's map is drawn from, e.g. `freportw`.
    pub zone_short: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub z: f64,
    /// `npc`, `zone` for a zone line, or `craft` for a forge or oven.
    ///
    /// Carried rather than derived: a crafting station is not an NPC with an
    /// odd name, and the page colours and links them differently.
    #[serde(default)]
    pub kind: String,
}

/// One server, and the rules it plays by.
///
/// EverQuest's servers do not agree about what an item is. Firiona Vie makes
/// everything tradeable; the random-loot TLPs shuffle the loot tables outright;
/// Frostreaver removes NO DROP rather than relaxing it; Lethar is to make
/// every item ALL/ALL. So "this mob drops that item" and "this item is NO
/// DROP" are both answers to a question that has to name a ruleset before it
/// means anything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerRules {
    /// Which game the server belongs to.
    ///
    /// Kept where the per-row tags went, because this one is not a row: the
    /// registry is a catalogue of every server both games run, maintained by
    /// hand in `assets/servers.json`, and the tag is how the export tells
    /// which entries are this site's. Checked at load, not stored.
    #[serde(default)]
    pub game: String,
    /// The token in a log's filename: `eqlog_<Character>_<server>.txt`.
    pub server: String,
    /// What the client's own server-select screen calls this ruleset:
    /// "Standard", "Randomized Loot", "Timelocked Progression", "PvP". It
    /// describes the *progression* rules and says nothing about trade, which
    /// is why the loot and flag behaviour below are separate fields rather
    /// than inferred from it — Firiona Vie reads "Roleplaying Preferred" and
    /// has been free trade for twenty years.
    #[serde(default)]
    pub client_ruleset: String,
    /// The expansion the server is currently unlocked to.
    #[serde(default)]
    pub expansion: String,
    #[serde(default)]
    pub true_box: bool,
    #[serde(default)]
    pub all_access: bool,
    #[serde(default)]
    pub random_loot: bool,
    #[serde(default)]
    pub free_trade: bool,
    /// Whether this contributor has actually played here. The registry lists
    /// every server the game has; only some of them have anything behind
    /// them, and a picker offering twenty empty ones is worse than useless.
    #[serde(default)]
    pub observed: bool,
    /// How a person writes it: "Firiona Vie" for `firiona`.
    #[serde(default)]
    pub display: String,
    pub ruleset: String,
}

/// What a ruleset is, in enough words for a page to warn about it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ruleset {
    pub id: String,
    #[serde(default)]
    pub display: String,
    /// Why a reader should or should not trust a drop filed under it.
    #[serde(default)]
    pub note: String,
    /// Whether loot tables are shuffled here. The one property the site has to
    /// act on rather than merely display: a drop from a shuffled table says
    /// nothing about where the item drops anywhere else.
    #[serde(default)]
    pub random_loot: bool,
}

/// One expansion, and where it falls in the release order.
///
/// Not observed and not in any client file. This is a catalogue somebody
/// maintains by hand, carried for the same reason the AA one is: there is
/// nothing here for two contributors to disagree about.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Expansion {
    pub name: String,
    /// Release order, 1 for Classic. What a list sorts by, since alphabetical
    /// order of expansion names is meaningless to anybody who plays.
    #[serde(default)]
    pub sort_order: i64,
}

/// A zone, and the expansion it came with.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExpansionZone {
    pub zone: String,
    pub expansion: String,
}

/// A zone's display name paired with the archive its map comes from.
///
/// Nothing the client ships joins these two. `/who` prints them together once
/// per zone visited, which is where this comes from — so it covers the zones
/// somebody has actually stood in, and a zone with no pair simply shows no
/// map rather than guessing at one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneShortname {
    pub zone: String,
    pub zone_short: String,
}

/// An achievement, which here is a name and nothing else.
///
/// The client announces an achievement when it is earned and says nothing
/// about what it required, what it is worth, or what it belongs with. The
/// timestamp it does give is when *this* character earned it, which is
/// progress and does not travel. So an achievement page can honestly say the
/// achievement exists and no more, and says exactly that rather than dressing
/// a bare list up as a catalogue.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Achievement {
    pub name: String,
    /// What the achievement window files it under.
    ///
    /// Empty for one learned from a log, where the client shouts the name and
    /// nothing else. A dump of the window supplies it.
    #[serde(default)]
    pub category: String,
    /// The checklist beneath it, one line per thing to do.
    ///
    /// Kept as separate lines rather than joined into a paragraph, because
    /// that is what they are: three factions to raise is three errands.
    #[serde(default)]
    pub requirements: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuestLine {
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub text: String,
}

/// What one merchant charged for one item.
///
/// Merchants are kept apart rather than averaged: the same reagent costs
/// different amounts from different vendors and at different factions, and
/// "which zone was that vendor in" is precisely the question one blended
/// price cannot answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VendorRow {
    pub item: String,
    pub merchant: String,
    #[serde(default)]
    pub zone: String,
    pub unit_copper: u64,
    /// How many were actually bought at this price.
    pub bought: u64,
    /// How many times the merchant quoted it without a sale.
    ///
    /// Clicking an item in a merchant's window makes them state the price,
    /// which costs nothing and prices a whole shop in a minute. It is the
    /// same number a purchase establishes — across 643 pairs seen both ways
    /// the quote matched the unit price paid every time — so this is not
    /// weaker evidence, just cheaper. Counted apart because a purchase also
    /// proves the item was in stock and affordable, and a quote does not.
    #[serde(default)]
    pub quoted: u64,
    pub last_bought: i64,
}
