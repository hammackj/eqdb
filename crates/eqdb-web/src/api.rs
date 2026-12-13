//! Spell data as JSON, for a consumer that renders its own tooltip.
//!
//! The embed route hands back a finished card, which is the wrong shape for
//! hammackj.com: it bakes tooltips into the page at build time and promises
//! in its privacy policy that viewing a page fetches nothing off-domain. An
//! iframe would break that promise, so it wants the numbers and will draw
//! them itself.
//!
//! Two decisions run through everything here.
//!
//! **Coded values carry both halves.** `resisted_by`, `target`, `skill` and
//! `duration` are numbers in the database and words on the page. Sending only
//! the number makes every consumer reimplement a mapping they cannot check;
//! sending only the word makes the value unusable for anything but printing.
//! Each arrives as `{code, name}`, so a consumer can render `name` verbatim
//! and still switch on `code`.
//!
//! **The icon is described, not rendered.** The page emits a CSS declaration
//! with a URL in it. A consumer that self-hosts would have to unpick that
//! string, so the sheet, the file and the offsets come as fields.

use eqdb_core::store::quoted;
use eqdb_core::spells;
use eqdb_core::store::SpellPage;
use serde::Serialize;

/// A number the database stores and a word the site prints for it.
///
/// `name` is null where the code is one nothing has a word for, which is
/// commoner in the data than it ought to be and is not worth inventing text
/// to cover.
#[derive(Serialize)]
pub struct Coded {
    pub code: i64,
    pub name: Option<&'static str>,
}

impl Coded {
    fn new(code: i64, name: Option<&'static str>) -> Coded {
        Coded { code, name }
    }
}

/// A time, in the unit stored and in the words the page uses.
#[derive(Serialize)]
pub struct Timing {
    pub ms: i64,
    pub text: String,
}

impl Timing {
    fn new(ms: i64) -> Timing {
        Timing { ms, text: spells::seconds(ms) }
    }
}

#[derive(Serialize)]
pub struct DurationJson {
    /// Ticks as stored. Zero for instant and for permanent alike, which is
    /// why `kind` is here rather than left to be inferred from it.
    pub ticks: i64,
    /// `instant`, `permanent` or `up_to`.
    pub kind: &'static str,
    pub text: String,
}

/// Enough to fetch the sheet and cut the icon out of it.
///
/// `x` and `y` are the CSS `background-position` a 40x40 window needs, so
/// they are negative or zero. A consumer mirroring the sheets rewrites
/// `path` against its own host and uses the rest unchanged.
#[derive(Serialize)]
pub struct IconJson {
    pub id: u32,
    pub sheet: u32,
    pub file: String,
    pub path: String,
    pub x: i32,
    pub y: i32,
    pub size: u32,
}

impl IconJson {
    fn new(icon: u32) -> IconJson {
        let slot = spells::IconSlot::of(icon);
        let (x, y) = slot.offset();
        let file = format!("{:02}.png", slot.sheet);
        IconJson {
            id: icon,
            sheet: slot.sheet,
            path: format!("/static/spells/spells/{file}"),
            file,
            x,
            y,
            size: 40,
        }
    }
}

#[derive(Serialize)]
pub struct ClassJson {
    pub class: String,
    pub level: i64,
}

#[derive(Serialize)]
pub struct EffectJson {
    pub slot: i64,
    pub spa: i64,
    /// What the slot does, where there is a word for it.
    pub affect: Option<&'static str>,
    pub base: i64,
    pub base2: i64,
    pub max: i64,
}

#[derive(Serialize)]
pub struct ReagentJson {
    pub item_id: u32,
    /// The item's name where an inventory dump has taught eqdb the id, null
    /// where it has not. A consumer showing the bare number is doing the same
    /// thing the site does.
    pub item: Option<String>,
    pub count: u32,
    /// A focus item is required and handed back; a reagent is consumed.
    pub consumed: bool,
}

#[derive(Serialize)]
pub struct SpellJson {
    pub id: u32,
    pub name: String,
    /// The game's own sentence with this spell's numbers substituted in —
    /// the same string the tooltip shows, not the raw template.
    pub description: String,
    pub classes: Vec<ClassJson>,
    /// The lowest level any class casts it at, ignoring the values that are
    /// not levels. Null when no class can cast it at a level at all.
    pub min_level: Option<i64>,
    pub mana: i64,
    /// Endurance it costs. A discipline spends this instead of mana.
    pub endurance: i64,
    /// 1 for a discipline, 2 for the abilities beside them, 0 for a spell.
    pub discipline: i64,
    pub cast_time: Timing,
    pub recovery: Timing,
    pub recast: Timing,
    pub duration: DurationJson,
    pub range: i64,
    pub aoe_range: i64,
    pub target: Coded,
    pub resisted_by: Coded,
    pub skill: Coded,
    pub icon: IconJson,
    pub gem_icon: IconJson,
    pub effects: Vec<EffectJson>,
    pub reagents: Vec<ReagentJson>,
    /// What the client prints when it lands, wears off, and so on.
    pub messages: std::collections::BTreeMap<String, String>,
    /// The progression this belongs to. Null for a spell in no line.
    pub line: Option<LineJson>,
}

/// A spell line: the ranks a spell sits among, and their order.
///
/// `id` is the client's rank-group number. Not the `line` column, which
/// looks like the right one and groups 2,083 unrelated spells under its
/// commonest value.
#[derive(Serialize)]
pub struct LineJson {
    pub id: String,
    pub spells: Vec<LineMember>,
}

#[derive(Serialize)]
pub struct LineMember {
    pub id: u32,
    pub name: String,
    /// The lowest level any class learns it at. Zero where none does.
    pub min_level: i64,
}

/// Levels at or above this are not levels. See `NOT_A_LEVEL` in the store:
/// players stop at 130 and the column then jumps to 250 and 254 for the
/// abilities a class has without ever learning them.
const NOT_A_LEVEL: i64 = 250;

impl SpellJson {
    pub fn of(p: &SpellPage) -> SpellJson {
        let dur = spells::duration(p.duration_formula, p.duration_ticks);
        SpellJson {
            id: p.id,
            name: p.name.clone(),
            description: spells::render_named(&p.description, &p.effects, dur, &p.refs, quoted(p), &p.named),
            classes: p
                .classes
                .iter()
                .map(|(class, level)| ClassJson { class: class.clone(), level: *level })
                .collect(),
            min_level: p
                .classes
                .iter()
                .map(|(_, lv)| *lv)
                .filter(|lv| *lv > 0 && *lv < NOT_A_LEVEL)
                .min(),
            mana: p.mana,
            endurance: p.endurance,
            discipline: p.discipline,
            cast_time: Timing::new(p.cast_ms),
            recovery: Timing::new(p.recovery_ms),
            recast: Timing::new(p.recast_ms),
            duration: DurationJson {
                ticks: p.duration_ticks,
                kind: match dur {
                    spells::Duration::Instant => "instant",
                    spells::Duration::Permanent => "permanent",
                    spells::Duration::UpTo { .. } => "up_to",
                },
                text: dur.text(),
            },
            range: p.range,
            aoe_range: p.aoe_range,
            target: Coded::new(p.target, spells::target(p.target)),
            resisted_by: Coded::new(p.resist, spells::resist(p.resist)),
            skill: Coded::new(p.skill, spells::skill(p.skill)),
            icon: IconJson::new(p.icon),
            gem_icon: IconJson::new(p.gem_icon),
            effects: p
                .effects
                .iter()
                .map(|e| EffectJson {
                    slot: e.slot,
                    spa: e.spa,
                    affect: spells::affect(e.spa),
                    base: e.base,
                    base2: e.base2,
                    max: e.max,
                })
                .collect(),
            reagents: p
                .reagents
                .iter()
                .zip(p.reagent_names.iter().chain(std::iter::repeat(&None)))
                .map(|(r, name)| ReagentJson {
                    item_id: r.item_id,
                    item: name.clone(),
                    count: r.count,
                    consumed: r.consumed,
                })
                .collect(),
            messages: p.messages.clone(),
            line: if p.upgrade_of == 0 {
                None
            } else {
                Some(LineJson {
                    id: p.upgrade_of.to_string(),
                    spells: p
                        .line_members
                        .iter()
                        .map(|(id, name, level)| LineMember {
                            id: *id,
                            name: name.clone(),
                            min_level: *level,
                        })
                        .collect(),
                })
            },
        }
    }
}

/// What a name lookup answers with.
///
/// Always a list, even for one hit and even for none, so a consumer writes
/// one code path. A name is routinely several spells — every rank carries the
/// base name — and picking a winner here would be this host deciding which
/// rank a guide meant.
#[derive(Serialize)]
pub struct Matches {
    pub name: String,
    pub count: usize,
    pub matches: Vec<SpellJson>,
}


/// An item, as the hover card needs it.
///
/// Only what the card draws. The item page carries the evidence — who saw
/// it, where, on which server — and a hover is not the place for that.
#[derive(Serialize)]
pub struct ItemJson {
    pub name: String,
    pub id: i64,
    pub lore: String,
    /// Ordered as the client's own window orders them, so a reader comparing
    /// the two is not hunting.
    pub stats: Vec<StatLine>,
    pub effects: Vec<EffectLink>,
    pub flags: Vec<&'static str>,
    pub req_level: i64,
    pub rec_level: i64,
    /// Tenths of a stone, as stored. The card divides.
    pub weight: i64,
    /// How many items share this name, when more than one does.
    ///
    /// Null for the ordinary case. A name is not an item -- 3,516 catalogue
    /// names belong to two or more, and this payload can only carry one
    /// `stats`, so it says how many it is choosing from rather than implying
    /// there was nothing to choose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub also_named: Option<usize>,
}

#[derive(Serialize)]
pub struct StatLine {
    pub label: &'static str,
    pub value: i64,
    /// The heroic half, where the stat has one.
    pub heroic: Option<i64>,
}

#[derive(Serialize)]
pub struct EffectLink {
    pub kind: String,
    pub spell_id: i64,
    pub spell: String,
}

impl ItemJson {
    pub fn of(k: &eqdb_core::store::CatalogueEntry) -> ItemJson {
        Self::one_of(k, 1)
    }

    /// The same, saying how many items the name stands for.
    pub fn one_of(k: &eqdb_core::store::CatalogueEntry, sharing: usize) -> ItemJson {
        const ORDER: [(&str, &str); 20] = [
            ("ac", "AC"), ("hp", "HP"), ("mana", "Mana"), ("endurance", "Endurance"),
            ("str", "STR"), ("sta", "STA"), ("agi", "AGI"), ("dex", "DEX"),
            ("wis", "WIS"), ("int", "INT"), ("cha", "CHA"),
            ("magic", "Magic"), ("fire", "Fire"), ("cold", "Cold"),
            ("disease", "Disease"), ("poison", "Poison"), ("corruption", "Corrupt"),
            ("attack", "Attack"), ("hp_regen", "HP regen"), ("mana_regen", "Mana regen"),
        ];
        let mut stats = Vec::new();
        for (field, label) in ORDER {
            // A zero base is not stored, so a stat that is heroic alone has
            // only its heroic key. Either half is enough to earn the line.
            let base = k.stats.get(field).copied();
            let heroic = k.stats.get(&format!("heroic_{field}")).copied();
            if base.is_some() || heroic.is_some() {
                stats.push(StatLine { label, value: base.unwrap_or(0), heroic });
            }
        }
        let mut flags = Vec::new();
        if k.no_drop {
            flags.push("NO DROP");
            if k.no_drop_fv {
                flags.push("NO DROP on Firiona Vie");
            }
        }
        if k.no_rent { flags.push("NO RENT"); }
        if k.magic { flags.push("magic"); }
        if k.attunable { flags.push("attunable"); }
        if k.prestige { flags.push("prestige"); }
        if k.heirloom { flags.push("heirloom"); }

        ItemJson {
            name: k.name.clone(),
            id: k.id,
            lore: k.lore.clone(),
            stats,
            effects: k
                .effects
                .iter()
                .map(|(kind, id, spell)| EffectLink {
                    kind: kind.clone(),
                    spell_id: *id,
                    spell: spell.clone(),
                })
                .collect(),
            flags,
            req_level: k.req_level,
            rec_level: k.rec_level,
            weight: k.weight,
            also_named: (sharing > 1).then_some(sharing),
        }
    }
}

/// A quest, as the hover card needs it.
///
/// A summary and not the page. The page carries the walkthrough — every step,
/// the dialogue, the notes — and a hover that reproduced it would be a second
/// page floating over the first. This is what somebody wants before deciding
/// to click: who gives it, where, what it wants, and what it pays.
#[derive(Serialize)]
pub struct QuestJson {
    pub name: String,
    pub giver: String,
    pub zone: String,
    /// Empty means any class, which is what the quest data means by it.
    pub classes: Vec<String>,
    /// What it pays, or empty. The reason the card exists.
    pub reward: String,
    /// Items it asks for.
    pub items: Vec<String>,
    /// How many steps the walkthrough has. The steps themselves are the
    /// page's business; the count is what says whether there is one.
    pub steps: usize,
    /// Whether the game tracks it as a task rather than as a conversation.
    pub task: bool,
    pub weekly: bool,
}

impl QuestJson {
    pub fn of(q: &eqdb_core::store::QuestView) -> QuestJson {
        QuestJson {
            name: q.name.clone(),
            giver: q.giver.clone(),
            zone: q.zone.clone(),
            classes: q.classes.clone(),
            reward: q.reward.clone(),
            items: q.items.clone(),
            steps: q.steps.len(),
            task: q.task,
            weekly: q.weekly,
        }
    }
}

/// An alternate advancement ability, whole.
///
/// Unlike the quest card above this is the page's own content rather than a
/// summary of it, because the interesting part of an AA is the ladder: the
/// difference between rank 1 and rank 12 is the reason a reader looked it up,
/// and no single sentence carries it. So every rank comes back with its own
/// cost and its own wording.
#[derive(Serialize)]
pub struct AaJson {
    pub name: String,
    /// "General", "Archetype", "Class", "Special" or "Focus". Empty for an
    /// ability no catalogue has placed.
    pub category: String,
    /// The expansion it arrived in, where the AA window said so.
    pub expansion: String,
    pub classes: Vec<String>,
    pub ranks: u32,
    pub description: String,
    pub requirements: String,
    /// The game's own id. Null where no client dump has supplied one, which
    /// is why this is not the key the API is addressed by.
    pub ability_id: Option<u32>,
    /// The command to put on a hotkey, or null for a passive ability. A
    /// passive has an id too and `/alt act` on one does nothing, so printing
    /// it would be an instruction that fails.
    pub alt_act: Option<String>,
    /// False for an ability seen in play that no catalogue lists.
    pub in_catalogue: bool,
    pub rows: Vec<AaRankJson>,
}

/// One rank of one ability.
#[derive(Serialize)]
pub struct AaRankJson {
    pub rank: u32,
    /// What this rank alone costs. Null is a price nobody has established,
    /// which is emphatically not free -- zero is a real cost and means the
    /// rank is granted rather than bought.
    pub cost: Option<u32>,
    /// The catalogue's running total through this rank, null as soon as any
    /// earlier rank's price is unknown. A total cannot be summed across a
    /// gap.
    pub total: Option<u32>,
    /// What this rank does, in the client's words. Empty where the dump has
    /// not reached this rank.
    pub description: String,
}

impl AaJson {
    pub fn of(p: &eqdb_core::store::AaPage) -> AaJson {
        AaJson {
            name: p.name.clone(),
            category: p.category.clone(),
            expansion: p.expansion.clone(),
            classes: p.classes.clone(),
            ranks: p.ranks,
            description: p.description.clone(),
            requirements: p.requirements.clone(),
            ability_id: p.ability_id,
            alt_act: p
                .ability_id
                .filter(|_| eqdb_core::aa::activated(&p.rank_descriptions))
                .map(|id| format!("/alt act {id}")),
            in_catalogue: p.in_catalogue,
            rows: p
                .rows
                .iter()
                .map(|r| AaRankJson {
                    rank: r.rank,
                    cost: r.cost,
                    total: r.cumulative,
                    description: p
                        .rank_descriptions
                        .get(r.rank.saturating_sub(1) as usize)
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect(),
        }
    }
}
