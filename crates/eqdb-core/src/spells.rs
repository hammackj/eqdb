//! Making a spell record readable.
//!
//! The client's spell file is numbers. A spell is "resist 2, target 5, skill
//! 24, effect slot 1 SPA 0 base -3 calc 101 max 5", and turning that into
//! "Fire, single target, Evocation, 3 to 5 damage" is what this module does.
//!
//! # Two kinds of knowledge, kept apart
//!
//! Some of the translation is **certain**: the numbers were checked against
//! spells whose behaviour is already known, several of them, and they agreed.
//! Those get names.
//!
//! The rest is **not**. There are 434 distinct spell affects in this file and
//! nobody outside the studio has a complete list. Guessing at one is worse
//! than useless — a page that says "Invisibility" where the game means
//! something else is a page that cannot be checked — so an affect this
//! module does not know is rendered as its number and nothing more. The same
//! goes for target types and skills.
//!
//! # A client tooltip shows two numbers, and only one is the spell's
//!
//! Where a character modifies a spell, the client prints the spell's value
//! and then the character's in brackets:
//!
//! ```text
//! Mana: 203 (135)          alternate advancement and focus reduce the cost
//! Cast: 3 sec (0.59)       and the cast time
//! Range: 200 (230)         and extend the range
//! Duration: 0:36 (0:42)    and the duration
//! ```
//!
//! **The bracketed figure is the observer, not the spell.** It is different
//! for every character and belongs with levels and AA purchases among the
//! things this project leaves behind. Any transcription from a screenshot
//! takes the first number.
//!
//! It is a quieter trap than it looks, because the effect text has no
//! brackets to warn you: a description reading "causes 13 damage" has already
//! had that character's modifiers applied to it. Two bard songs read at rank
//! IV print more damage than their base records hold, and that is what it is
//! — a bard with instruments and AA — rather than anything about spell ranks.
//!
//! # The description is the better source anyway
//!
//! The game ships an English sentence for 35,624 of these spells, and it
//! comes with the placeholders already in it:
//!
//! ```text
//! Creates a ball of fire that burns your target, doing between #1 and @1 damage.
//! Infuses your target with the spirit of the wolf, increasing their movement speed for %z.
//! ```
//!
//! `#1` is the first slot's base value, `@1` its maximum, `%z` the duration.
//! Filling those in gives the studio's own words with this spell's own
//! numbers, which beats any sentence assembled out of an affect table. So the
//! description leads, and the decoded slots sit underneath it as the detail
//! for anyone who wants to check the arithmetic.

use serde::{Deserialize, Serialize};

/// A tick is six seconds. Every duration in the file is counted in them.
pub const TICK_SECONDS: u32 = 6;

/// Icons are laid out 6 across in a 256×256 sheet, 40 pixels square.
pub const ICON_PIXELS: u32 = 40;
pub const ICONS_PER_ROW: u32 = 6;
pub const ICONS_PER_SHEET: u32 = ICONS_PER_ROW * ICONS_PER_ROW;

/// Where an icon lives: which sheet, and where on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconSlot {
    /// 1-based, matching the file names the extractor writes.
    pub sheet: u32,
    pub row: u32,
    pub col: u32,
}

impl IconSlot {
    pub fn of(icon: u32) -> IconSlot {
        let slot = icon % ICONS_PER_SHEET;
        IconSlot {
            sheet: icon / ICONS_PER_SHEET + 1,
            row: slot / ICONS_PER_ROW,
            col: slot % ICONS_PER_ROW,
        }
    }

    /// The CSS offset that puts this icon in a 40×40 window.
    pub fn offset(&self) -> (i32, i32) {
        (
            -((self.col * ICON_PIXELS) as i32),
            -((self.row * ICON_PIXELS) as i32),
        )
    }
}

/// How long a spell lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duration {
    /// Nothing to wear off.
    Instant,
    /// Until dispelled or zoned.
    Permanent,
    /// The cap. Most formulas scale with the caster's level and stop here,
    /// so this is what the spell reaches rather than what it always is —
    /// which is why it reads as "up to".
    UpTo { ticks: u32 },
}

/// The formulas the file uses for "this never expires".
///
/// Everything else scales with level and stops at the recorded cap. The
/// scaling formulas are not reimplemented here: doing so would need the
/// caster's level, which is a fact about a player rather than about a spell,
/// and the cap is the part that belongs on a reference page.
const PERMANENT_FORMULAS: &[i64] = &[50, 51];

pub fn duration(formula: i64, ticks: i64) -> Duration {
    if PERMANENT_FORMULAS.contains(&formula) {
        return Duration::Permanent;
    }
    if ticks <= 0 {
        return Duration::Instant;
    }
    Duration::UpTo {
        ticks: ticks as u32,
    }
}

impl Duration {
    /// Human text — "up to 3m 30s" rather than "35 ticks".
    ///
    /// Every part that is not zero is printed. An earlier version rounded to
    /// the largest unit, which turned Burrowing Scarab's 35 ticks into "3m"
    /// where the client's own tooltip says `for up to 0:03:30`. Half a minute
    /// of a damage-over-time spell is not a rounding error, and the whole
    /// point of substituting `%z` into the game's sentence is that the result
    /// should be the sentence the game would have written.
    pub fn text(&self) -> String {
        match self {
            Duration::Instant => "instant".to_string(),
            Duration::Permanent => "permanent".to_string(),
            Duration::UpTo { ticks } => {
                let secs = ticks * TICK_SECONDS;
                let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
                let mut out = String::from("up to");
                if h > 0 {
                    out.push_str(&format!(" {h}h"));
                }
                if m > 0 {
                    out.push_str(&format!(" {m}m"));
                }
                if s > 0 {
                    out.push_str(&format!(" {s}s"));
                }
                out
            }
        }
    }
}

/// Cast, recovery and recast are all stored in milliseconds.
pub fn seconds(ms: i64) -> String {
    if ms <= 0 {
        return "—".to_string();
    }
    if ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

// ------------------------------------------------------------------ tables
//
// Each of these returns `None` for a value nobody has confirmed, and the
// caller prints the number instead. Adding a name here is a claim, so a name
// only appears once several spells whose behaviour is known agreed on it.

/// Which resistance a spell is checked against.
///
/// Verified across seven elements: Burst of Flame 2, Frost Bolt 3, Shock of
/// Lightning 1, Envenomed Bolt and Poison Bolt 4, Disease Cloud 5.
pub fn resist(v: i64) -> Option<&'static str> {
    Some(match v {
        0 => "unresistable",
        1 => "magic",
        2 => "fire",
        3 => "cold",
        4 => "poison",
        5 => "disease",
        6 => "chromatic",
        7 => "prismatic",
        _ => return None,
    })
}

/// Who a spell can be aimed at.
///
/// Named where the members of the group make it unambiguous — target 6 is
/// Gate and Summon Corpse, target 13 is Lifetap and Siphon Life, target 10 is
/// Dismiss Undead and Banish Undead. The dozen rarer ones are left as
/// numbers.
pub fn target(v: i64) -> Option<&'static str> {
    Some(match v {
        1 => "line of sight",
        2 => "area, players",
        3 => "group",
        4 => "point blank area",
        5 => "single",
        6 => "self",
        8 => "targeted area",
        9 => "animal",
        10 => "undead",
        11 => "summoned",
        13 => "life tap",
        14 => "pet",
        15 => "corpse",
        16 => "plant",
        41 => "group",
        42 => "free target",
        _ => return None,
    })
}

/// The casting skill a spell trains.
///
/// The five spell schools were each confirmed against a spell known to belong
/// to it: Alteration on Spirit of Wolf and Gate, Conjuration on Summon Corpse,
/// Divination on Invisibility, Evocation on Burst of Flame, Abjuration on the
/// ward line. Skill 98 is by far the most common value and marks a row that
/// trains no casting skill at all — a discipline, a song, an item click.
///
/// The two instrument skills came later and from a better source: the client's
/// own spell tooltip names them. Denon's Disruptive Discord reads "Skill:
/// Brass Instruments" against a 12, and Chords of Dissonance reads "Skill:
/// Stringed Instruments" against a 49. Conjuration was confirmed a second time
/// the same way, on Venom of the Snake.
/// What a spell trains or attacks with.
///
/// All 77, from EQEmu's table by way of Amerzel's eql-info. The nine this
/// held before were worked out one at a time against spells whose behaviour
/// was known, and every one of them agrees with the full table — which is the
/// reason for trusting the other 68 rather than only hoping.
///
/// Named in this file's house style: an acronym keeps its case, a word does
/// not. 21 is "dragon punch" and also tail rake, depending who is casting;
/// the client has one name for the skill and so does this.
pub fn skill(v: i64) -> Option<&'static str> {
    Some(match v {
        0 => "1H blunt",
        1 => "1H slashing",
        2 => "2H blunt",
        3 => "2H slashing",
        4 => "abjuration",
        5 => "alteration",
        6 => "apply poison",
        7 => "archery",
        8 => "backstab",
        9 => "bind wound",
        10 => "bash",
        11 => "block",
        12 => "brass instruments",
        13 => "channeling",
        14 => "conjuration",
        15 => "defense",
        16 => "disarm",
        17 => "disarm traps",
        18 => "divination",
        19 => "dodge",
        20 => "double attack",
        21 => "dragon punch",
        22 => "dual wield",
        23 => "eagle strike",
        24 => "evocation",
        25 => "feign death",
        26 => "flying kick",
        27 => "forage",
        28 => "hand to hand",
        29 => "hide",
        30 => "kick",
        31 => "meditate",
        32 => "mend",
        33 => "offense",
        34 => "parry",
        35 => "pick lock",
        36 => "1H piercing",
        37 => "riposte",
        38 => "round kick",
        39 => "safe fall",
        40 => "sense heading",
        41 => "singing",
        42 => "sneak",
        43 => "specialize abjuration",
        44 => "specialize alteration",
        45 => "specialize conjuration",
        46 => "specialize divination",
        47 => "specialize evocation",
        48 => "pick pockets",
        49 => "stringed instruments",
        50 => "swimming",
        51 => "throwing",
        52 => "tiger claw",
        53 => "tracking",
        54 => "wind instruments",
        55 => "fishing",
        56 => "make poison",
        57 => "tinkering",
        58 => "research",
        59 => "alchemy",
        60 => "baking",
        61 => "tailoring",
        62 => "sense traps",
        63 => "blacksmithing",
        64 => "fletching",
        65 => "brewing",
        66 => "alcohol tolerance",
        67 => "begging",
        68 => "jewelry making",
        69 => "pottery",
        70 => "percussion instruments",
        71 => "intimidation",
        72 => "berserking",
        73 => "taunt",
        74 => "frenzy",
        75 => "remove traps",
        76 => "triple attack",
        _ => return None,
    })
}

/// What one effect slot does.
///
/// All 528 the client uses, which is the difference between an effect table
/// that reads and one with `spa 374` in it. 49 of these were worked out here
/// one at a time against spells whose behaviour was known and are kept
/// verbatim; the rest come from EQEmu's table by way of Amerzel's eql-info.
///
/// The two agree everywhere they overlap. Every apparent difference was this
/// file's wording against EQEmu's identifier for the same mechanic — "pacify"
/// against NpcAggro, "damage absorption" against Stoneskin — and not a
/// disagreement about what the number means.
///
/// The borrowed names are EQEmu's identifiers with the camel case opened out,
/// so `FocusDamageAmtCrit` reads "focus damage amount critical". That is
/// mechanical rather than edited, and it shows: the long tail is closer to a
/// label than to English. Better a clumsy true name than a number, and better
/// than a fluent one somebody invented.
pub fn affect(spa: i64) -> Option<&'static str> {
    Some(match spa {
        0 => "hit points",
        1 => "armour class",
        2 => "attack",
        3 => "movement speed",
        4 => "strength",
        5 => "dexterity",
        6 => "agility",
        7 => "stamina",
        8 => "intelligence",
        9 => "wisdom",
        10 => "c h a",
        11 => "attack speed",
        12 => "invisibility",
        13 => "see invisible",
        14 => "water breathing",
        15 => "mana",
        16 => "NPC frenzy",
        17 => "NPC awareness",
        18 => "pacify",
        19 => "NPC faction",
        20 => "blindness",
        21 => "stun",
        22 => "charm",
        23 => "fear",
        24 => "fatigue",
        25 => "bind affinity",
        26 => "gate",
        27 => "dispel magic",
        28 => "invisibility to undead",
        29 => "invisibility to animals",
        30 => "NPC aggro radius",
        31 => "enthrall",
        32 => "summon item",
        33 => "summon pet",
        34 => "confuse",
        35 => "disease counter",
        36 => "poison counter",
        37 => "detect hostile",
        38 => "detect magic",
        39 => "no twincast",
        40 => "invulnerability",
        41 => "banish",
        42 => "shadow step",
        43 => "berserk",
        44 => "lycanthropy",
        45 => "vampirism",
        46 => "fire resistance",
        47 => "cold resistance",
        48 => "poison resistance",
        49 => "disease resistance",
        50 => "magic resistance",
        51 => "detect traps",
        52 => "detect undead",
        53 => "detect summoned",
        54 => "detect animals",
        55 => "damage absorption",
        56 => "true north",
        57 => "levitate",
        58 => "illusion",
        59 => "damage shield",
        60 => "transfer item",
        61 => "item lore",
        62 => "item identify",
        63 => "NPC wipe hate list",
        64 => "spin stun",
        65 => "infravision",
        66 => "ultravision",
        67 => "eye of zomm",
        68 => "reclaim energy",
        69 => "maximum hit points",
        70 => "corpse bomb",
        71 => "create undead",
        72 => "preserve corpse",
        73 => "bind sight",
        74 => "feign death",
        75 => "ventriloquism",
        76 => "sentinel",
        77 => "locate corpse",
        78 => "spell shield",
        79 => "hit points, once",
        80 => "enchant light",
        81 => "resurrect",
        82 => "summon target",
        83 => "teleport",
        84 => "HP NPC only",
        85 => "add proc",
        86 => "NPC help radius",
        87 => "magnification",
        88 => "evacuate",
        89 => "height",
        90 => "ignore pet",
        91 => "summon corpse",
        92 => "hate",
        93 => "weather control",
        94 => "silence",
        95 => "sacrifice",
        96 => "silence",
        97 => "maximum mana",
        98 => "bard haste",
        99 => "root",
        100 => "healing over time",
        101 => "completeheal",
        102 => "pet fearless",
        103 => "call pet",
        104 => "translocate",
        105 => "NPC anti gate",
        106 => "beastlord pet",
        107 => "alter pet level",
        108 => "familiar",
        109 => "create item in bag",
        110 => "archery",
        111 => "resist all",
        112 => "fizzle skill",
        113 => "summon mount",
        114 => "modify hate",
        115 => "cornucopia",
        116 => "curse counter",
        117 => "hit magic",
        118 => "amplification",
        119 => "attack speed maximum",
        120 => "healmod",
        121 => "ironmaiden",
        122 => "reduceskill",
        123 => "immunity",
        124 => "focus damage modifier",
        125 => "focus heal modifier",
        126 => "focus resist modifier",
        127 => "focus cast time modifier",
        128 => "focus duration modifier",
        129 => "focus range modifier",
        130 => "focus hate modifier",
        131 => "focus reagent modifier",
        132 => "focus manacost modifier",
        133 => "focus stuntime modifier",
        134 => "focus level maximum",
        135 => "focus resist type",
        136 => "focus target type",
        137 => "focus which SPA",
        138 => "focus beneficial",
        139 => "focus which spell",
        140 => "focus duration minimum",
        141 => "focus instant only",
        142 => "focus level minimum",
        143 => "focus casttime minimum",
        144 => "focus casttime maximum",
        145 => "NPC portal warder banish",
        146 => "portal locations",
        147 => "percent heal",
        148 => "stacking block",
        149 => "strip virtual slot",
        150 => "divine intervention",
        151 => "pocket pet",
        152 => "pet swarm",
        153 => "health balance",
        154 => "cancel negative magic",
        155 => "pop resurrect",
        156 => "mirror",
        157 => "feedback",
        158 => "reflect",
        159 => "modify all stats",
        160 => "change sobriety",
        161 => "spell guard",
        162 => "melee guard",
        163 => "absorb hit",
        164 => "object sense trap",
        165 => "object disarm trap",
        166 => "object picklock",
        167 => "focus pet",
        168 => "defensive",
        169 => "critical melee",
        170 => "critical spell",
        171 => "crippling blow",
        172 => "evasion",
        173 => "riposte",
        174 => "dodge",
        175 => "parry",
        176 => "dual wield",
        177 => "double attack",
        178 => "melee lifetap",
        179 => "puretone",
        180 => "sanctification",
        181 => "fearless",
        182 => "hundred hands",
        183 => "skill increase chance",
        184 => "accuracy",
        185 => "skill damage modifier",
        186 => "minimum damage done modifier",
        187 => "mana balance",
        188 => "block",
        189 => "endurance",
        190 => "increase maximum endurance",
        191 => "amnesia",
        192 => "hate over time",
        193 => "skill attack",
        194 => "fade",
        195 => "stun resist",
        196 => "strikethrough1",
        197 => "skill damage taken",
        198 => "instant endurance",
        199 => "taunt",
        200 => "proc chance",
        201 => "range ability",
        202 => "illusion others",
        203 => "mass group buff",
        204 => "group fear immunity",
        205 => "rampage",
        206 => "AE taunt",
        207 => "flesh to bone",
        208 => "purge poison",
        209 => "cancel beneficial",
        210 => "shield caster",
        211 => "destructive force",
        212 => "focus frenzied devastation",
        213 => "pet percent maximum HP",
        214 => "HP maximum HP",
        215 => "pet percent avoidance",
        216 => "melee accuracy",
        217 => "headshot",
        218 => "pet critical melee",
        219 => "slay undead",
        220 => "increase skill damage",
        221 => "reduce weight",
        222 => "block behind",
        223 => "double riposte",
        224 => "add riposte",
        225 => "give double attack",
        226 => "2H bash",
        227 => "reduce skill timer",
        228 => "acrobatics",
        229 => "cast through stun",
        230 => "extended shielding",
        231 => "bash chance",
        232 => "divine save",
        233 => "metabolism",
        234 => "poison mastery",
        235 => "focus channeling",
        236 => "free pet",
        237 => "pet affinity",
        238 => "perm illusion",
        239 => "stonewall",
        240 => "string unbreakable",
        241 => "improve reclaim energy",
        242 => "increase change memwipe",
        243 => "enhanced charm",
        244 => "enhanced root",
        245 => "trap circumvention",
        246 => "increase air supply",
        247 => "increase maximum skill",
        248 => "extra specialization",
        249 => "offhand minimum weapon damage",
        250 => "increase proc chance",
        251 => "endless quiver",
        252 => "backstab front",
        253 => "chaotic stab",
        254 => "nospell",
        255 => "shielding duration modifier",
        256 => "shroud of stealth",
        257 => "give pet hold",
        258 => "triple backstab",
        259 => "AC limit modifier",
        260 => "add instrument modifier",
        261 => "song modifier cap",
        262 => "increase stat cap",
        263 => "tradeskill mastery",
        264 => "reduce AA timer",
        265 => "no fizzle",
        266 => "add2h attack chance",
        267 => "add pet commands",
        268 => "alchemy fail rate",
        269 => "first aid",
        270 => "extend song range",
        271 => "base run modifier",
        272 => "increase casting level",
        273 => "dotcrit",
        274 => "healcrit",
        275 => "mendcrit",
        276 => "dual wield amount",
        277 => "extra DI chance",
        278 => "finishing blow",
        279 => "flurry",
        280 => "pet flurry",
        281 => "pet feign",
        282 => "increase bandage amount",
        283 => "Wu attack",
        284 => "improve LOH",
        285 => "nimble evasion",
        286 => "focus damage amount",
        287 => "focus duration amount",
        288 => "add proc hit",
        289 => "doom effect",
        290 => "increase run speed cap",
        291 => "purify",
        292 => "strikethrough",
        293 => "stun resist2",
        294 => "spell critical chance",
        295 => "reduce special timer",
        296 => "focus damage modifier detrimental",
        297 => "focus damage amount detrimental",
        298 => "tiny companion",
        299 => "wake dead",
        300 => "doppelganger",
        301 => "increase range damage",
        302 => "focus damage modifier critical",
        303 => "focus damage amount critical",
        304 => "secondary riposte modifier",
        305 => "damage shield modifier",
        306 => "weak dead2",
        307 => "appraisal",
        308 => "zone suspend minion",
        309 => "teleport casters bindpoint",
        310 => "focus reuse timer",
        311 => "focus combat skill",
        312 => "observer",
        313 => "forage master",
        314 => "improved invisibility",
        315 => "improved invisibility undead",
        316 => "improved invisibility animals",
        317 => "increase worn HP regen cap",
        318 => "increase worn mana regen cap",
        319 => "critical HP regen",
        320 => "shield block chance",
        321 => "reduce target hate",
        322 => "gate starting city",
        323 => "defensive proc",
        324 => "HP for mana",
        325 => "no break AE sneak",
        326 => "add spell slots",
        327 => "add buff slots",
        328 => "increase negative HP limit",
        329 => "mana absorb percent damage",
        330 => "critical attack modifier",
        331 => "fail alchemy item recovery",
        332 => "summon to corpse",
        333 => "doom rune effect",
        334 => "no move HP",
        335 => "focused immunity",
        336 => "illusionary target",
        337 => "increase experience modifier",
        338 => "expedient recovery",
        339 => "focus casting proc",
        340 => "chance spell",
        341 => "worn attack cap",
        342 => "no panic",
        343 => "spell interrupt",
        344 => "item channeling",
        345 => "assassinate maximum level",
        346 => "headshot maximum level",
        347 => "double ranged attack",
        348 => "focus mana minimum",
        349 => "increase shield damage",
        350 => "manaburn",
        351 => "spawn interactive object",
        352 => "increase trap count",
        353 => "increase SoI count",
        354 => "deactivate all traps",
        355 => "learn trap",
        356 => "change trigger type",
        357 => "focus mute",
        358 => "instant mana",
        359 => "passive sense trap",
        360 => "proc on kill shot",
        361 => "proc on death",
        362 => "potion belt",
        363 => "bandolier",
        364 => "add triple attack chance",
        365 => "proc on spell kill shot",
        366 => "group shielding",
        367 => "modify body type",
        368 => "modify faction",
        369 => "corruption",
        370 => "resist corruption",
        371 => "slow",
        372 => "grant foraging",
        373 => "doom always",
        374 => "trigger spell",
        375 => "critical dot damage modifier",
        376 => "fling",
        377 => "doom entity",
        378 => "resist other SPA",
        379 => "directional teleport",
        380 => "explosive knockback",
        381 => "fling toward",
        382 => "suppression",
        383 => "focus casting proc normalized",
        384 => "fling at",
        385 => "focus which group",
        386 => "doom dispeller",
        387 => "doom dispellee",
        388 => "summon all corpses",
        389 => "refresh spell timer",
        390 => "lockout spell timer",
        391 => "focus mana maximum",
        392 => "focus heal amount",
        393 => "focus heal modifier beneficial",
        394 => "focus heal amount beneficial",
        395 => "focus heal modifier critical",
        396 => "focus heal amount critical",
        397 => "add pet AC",
        398 => "focus swarm pet duration",
        399 => "focus twincast chance",
        400 => "healburn",
        401 => "mana ignite",
        402 => "endurance ignite",
        403 => "focus spell class",
        404 => "focus spell subclass",
        405 => "staff block chance",
        406 => "doom limit use",
        407 => "doom focus used",
        408 => "limit HP",
        409 => "limit mana",
        410 => "limit endurance",
        411 => "focus limit class",
        412 => "focus limit race",
        413 => "focus base effects",
        414 => "focus limit skill",
        415 => "focus limit item class",
        416 => "a c2",
        417 => "mana2",
        418 => "focus increase skill dmg2",
        419 => "proc effect2",
        420 => "focus limit use",
        421 => "focus limit use amount",
        422 => "focus limit use minimum",
        423 => "focus limit use type",
        424 => "gravitate",
        425 => "fly",
        426 => "add extended target slots",
        427 => "skill proc",
        428 => "proc skill modifier",
        429 => "skill proc success",
        430 => "post effect",
        431 => "post effect data",
        432 => "expand maximum active trophy benefits",
        433 => "add normalized skill minimum damage amount",
        434 => "add normalized skill minimum damage amt2",
        435 => "fragile defense",
        436 => "freeze buff timer",
        437 => "teleport to anchor",
        438 => "translocate to anchor",
        439 => "assassinate",
        440 => "finishing blow maximum",
        441 => "distance removal",
        442 => "require target doom",
        443 => "require caster doom",
        444 => "improved taunt",
        445 => "add merc slot",
        446 => "stacker a",
        447 => "stacker b",
        448 => "stacker c",
        449 => "stacker d",
        450 => "dot guard",
        451 => "melee threshold guard",
        452 => "spell threshold guard",
        453 => "melee threshold doom",
        454 => "spell threshold doom",
        455 => "add hate percent",
        456 => "add hate over time percent",
        457 => "resource tap",
        458 => "faction modifier",
        459 => "skill damage mod2",
        460 => "override not focusable",
        461 => "focus damage mod2",
        462 => "focus damage amt2",
        463 => "shield",
        464 => "PC pet rampage",
        465 => "PC pet AE rampage",
        466 => "PC pet flurry",
        467 => "damage shield mitigation amount",
        468 => "damage shield mitigation percent",
        469 => "chance best in spell group",
        470 => "trigger best in spell group",
        471 => "double melee attacks",
        472 => "AA buy next rank",
        473 => "double backstab front",
        474 => "pet melee critical damage modifier",
        475 => "trigger spell non item",
        476 => "weapon stance",
        477 => "hatelist to top",
        478 => "hatelist to tail",
        479 => "focus limit minimum value",
        480 => "focus limit maximum value",
        481 => "focus cast spell on land",
        482 => "skill base damage modifier",
        483 => "focus incoming damage modifier",
        484 => "focus incoming damage amount",
        485 => "focus limit caster class",
        486 => "focus limit same caster",
        487 => "extend tradeskill cap",
        488 => "defender melee force percent",
        489 => "worn endurance regen cap",
        490 => "focus minimum reuse time",
        491 => "focus maximum reuse time",
        492 => "focus endurance minimum",
        493 => "focus endurance maximum",
        494 => "pet add attack",
        495 => "focus duration maximum",
        496 => "critical melee damage modifier maximum",
        497 => "focus cast proc no bypass",
        498 => "add extra primary attack percent",
        499 => "add extra secondary attack percent",
        500 => "focus cast time mod2",
        501 => "focus cast time amount",
        502 => "fearstun",
        503 => "melee damage position modifier",
        504 => "melee damage position amount",
        505 => "damage taken position modifier",
        506 => "damage taken position amount",
        507 => "amplify modifier",
        508 => "amplify amount",
        509 => "health transfer",
        510 => "focus resist incoming",
        511 => "focus timer minimum",
        512 => "proc timer modifier",
        513 => "mana maximum",
        514 => "endurance maximum",
        515 => "AC avoidance maximum",
        516 => "AC mitigation maximum",
        517 => "attack offense maximum",
        518 => "attack accuracy maximum",
        519 => "luck amount",
        520 => "luck percent",
        521 => "endurance absorb percent damage",
        522 => "instant mana percent",
        523 => "instant endurance percent",
        524 => "duration HP percent",
        525 => "duration mana percent",
        526 => "duration endurance percent",
        537 => "promised renewal trigger",
        _ => return None,
    })
}

// -------------------------------------------------- items that carry spells
//
// A spell reaches a character two ways, and both leave a trace in data eqdb
// already has. Somebody scribes it from a scroll, whose name is the spell's
// with a word in front; or an item does it for them, and its tooltip names
// the spell in an effect line.

/// The prefixes a scroll's name carries.
///
/// A bard's are songs and a caster's are spells, and the client writes the
/// distinction into the item name. `Tome:` is included because the item
/// naming is not perfectly consistent; a prefix that never matches anything
/// costs nothing.
const SCROLL_PREFIXES: &[&str] = &["Spell:", "Song:", "Tome:", "Scroll:"];

/// The spell an item scribes, from its name alone.
///
/// `Song: Cassindra's Chorus of Clarity` teaches Cassindra's Chorus of
/// Clarity, and that is the whole of the evidence — nothing in a log or a
/// tooltip states the link, so the name is all there is. It is enough: of 308
/// such items in the test data, 300 name a spell that exists.
pub fn scroll_of(item: &str) -> Option<&str> {
    let name = item.trim();
    for prefix in SCROLL_PREFIXES {
        if let Some(rest) = name.strip_prefix(prefix) {
            let spell = rest.trim();
            if !spell.is_empty() {
                return Some(spell);
            }
        }
    }
    None
}

/// How an item casts the spell in its tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectKind {
    /// Fires by itself when you hit something.
    Combat,
    /// You activate it.
    Click,
    /// You activate it, and it runs out.
    Charge,
    /// Always on while the item is worn.
    Worn,
    /// Modifies the spells you cast rather than casting one.
    Focus,
}

impl EffectKind {
    pub fn label(self) -> &'static str {
        match self {
            EffectKind::Combat => "proc",
            EffectKind::Click => "click",
            EffectKind::Charge => "charge",
            EffectKind::Worn => "worn",
            EffectKind::Focus => "focus",
        }
    }

    fn parse(word: &str) -> Option<EffectKind> {
        Some(match word {
            "Combat" => EffectKind::Combat,
            "Click" => EffectKind::Click,
            "Charge" => EffectKind::Charge,
            "Worn" => EffectKind::Worn,
            "Focus" => EffectKind::Focus,
            _ => return None,
        })
    }
}

/// A spell an item casts, as a tooltip states it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemEffect {
    pub kind: EffectKind,
    /// The spell's name, with the tooltip's qualifiers stripped off.
    pub spell: String,
    /// Everything the tooltip said after the name — a level requirement, a
    /// cast time, a cooldown. Kept verbatim rather than parsed into fields,
    /// because it is the part that varies most and matters least.
    pub detail: String,
}

/// Read an effect line off a tooltip.
///
/// The shapes, all of them observed:
///
/// ```text
/// Combat Effect: Fury of the Chosen
/// Combat Effect: Earthquake (Req Level 45)
/// Click Effect: Pillage Enchantment (Must Equip), cast 4.0s, cooldown 240s
/// Charge Effect: Locate Corpse, instant cast
/// Focus Effect: Reanimation Haste I
/// Worn Effect: Enduring Breath
/// ```
///
/// The name ends at the first bracket or comma, both of which introduce a
/// qualifier rather than part of the name. That is a rule about the client's
/// formatting and could be wrong for a spell with a comma in its name, which
/// is why the remainder is kept instead of discarded — a mis-split is then
/// visible on the page rather than silent.
pub fn parse_effect(line: &str) -> Option<ItemEffect> {
    let (head, rest) = line.split_once(':')?;
    let kind = EffectKind::parse(head.trim().strip_suffix("Effect")?.trim())?;
    let rest = rest.trim();
    let cut = rest.find(['(', ',']).unwrap_or(rest.len());
    let (spell, detail) = rest.split_at(cut);
    let spell = spell.trim();
    if spell.is_empty() {
        return None;
    }
    Some(ItemEffect {
        kind,
        spell: spell.to_string(),
        detail: detail.trim().trim_start_matches(',').trim().to_string(),
    })
}

// --------------------------------------------------------------- spell ranks
//
// EverQuest Legends upgrades spells the way it upgrades gear. The client
// writes the rank into the name — `Chords of Dissonance IV`, `Venom of the
// Snake III` — and, exactly as with an item's `+4`, **the rank is not in the
// game's data files.** All four ranked spells seen so far appear in
// `spells_us.txt` under their base name and nothing else.
//
// # What the rank does is not known
//
// Only one observation constrains it, and it constrains it oddly: Venom of
// the Snake **III** printed mana 203, range 200, duration 0:36, 33 damage
// initially and 220 at most — which is the base record's every value,
// unchanged. Whatever the rank altered, it was nothing the tooltip showed.
//
// The same tooltip also read "Stacking Group Rank: 3", matching the III in
// the name. That may mean the numeral is a position in a spell line rather
// than an upgrade level, or that upgrading raises the stacking rank so a
// weaker copy cannot overwrite a stronger one. One spell cannot tell those
// apart.
//
// The two bard songs seen at rank IV do print more damage than their base
// records hold, but a song's damage moves with instrument modifiers and the
// singer's level, and both were read off one character. That is not evidence
// about ranks.
//
// So nothing here scales anything. What it does is make a ranked name find
// its spell, which is worth doing on its own: until now `Chords of
// Dissonance IV` matched nothing at all.

/// The roman numerals a rank suffix can use, largest first so that `IV`
/// matches before `I`.
const RANKS: &[(&str, u8)] = &[
    ("X", 10),
    ("IX", 9),
    ("VIII", 8),
    ("VII", 7),
    ("VI", 6),
    ("V", 5),
    ("IV", 4),
    ("III", 3),
    ("II", 2),
    ("I", 1),
];

/// Split a rank suffix off a spell name.
///
/// Returns the name unchanged with `None` when there is no suffix.
///
/// **Only safe as a fallback.** Classic EverQuest's own rank system writes
/// `Rk. II` into names that really are in the file, and plenty of real spell
/// names could end in a letter that reads as a numeral. The caller therefore
/// looks the full name up first and only strips when that finds nothing, so a
/// name the file knows is never second-guessed.
pub fn split_rank(name: &str) -> (&str, Option<u8>) {
    let trimmed = name.trim_end();
    let Some((head, tail)) = trimmed.rsplit_once(' ') else {
        return (trimmed, None);
    };
    let head = head.trim_end();
    // "Rk. II" is classic EverQuest's rank, part of a name the file holds.
    // Stripping the numeral would leave a "Rk." nobody can look up.
    if head.is_empty() || head.ends_with("Rk.") {
        return (trimmed, None);
    }
    match RANKS.iter().find(|(r, _)| *r == tail) {
        Some((_, n)) => (head, Some(*n)),
        None => (trimmed, None),
    }
}

/// A punctuation-insensitive form of a spell name.
///
/// Item names and spell names are transcribed by different hands and drift
/// apart on apostrophes and abbreviations: the item is `Song: Angstlichs
/// Appalling Screech` and the spell is `Angstlich's Appalling Screech`.
///
/// **This is a fallback, and only safe where it is unambiguous.** Collapsing
/// punctuation merges 102 pairs of genuinely different spell names — Frost
/// Bolt and Frostbolt among them — so a loose key that covers more than one
/// real name must never be used to link anything. The caller enforces that;
/// this only computes the key.
pub fn loose_key(name: &str) -> String {
    let expanded = name.to_lowercase().replace("vs.", "versus");
    expanded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

// ----------------------------------------------------------- descriptions

/// One effect slot, as the file records it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Effect {
    pub slot: i64,
    pub spa: i64,
    pub base: i64,
    pub base2: i64,
    /// The scaling formula. Not applied here — it needs a caster level, and
    /// a spell page describes the spell rather than anybody casting it.
    pub calc: i64,
    pub max: i64,
}

impl Effect {
    pub fn name(&self) -> String {
        match affect(self.spa) {
            Some(n) => n.to_string(),
            // Say plainly that it is unknown rather than leaving a bare
            // number that could be mistaken for a decoded name.
            None => format!("effect {}", self.spa),
        }
    }

    pub fn known(&self) -> bool {
        affect(self.spa).is_some()
    }
}

/// Fill a description's placeholders from the spell's own numbers.
///
/// The game writes `#1` for the first slot's base value, `@1` for its
/// maximum and `%z` for the duration. Substituting them is what turns a
/// template into this spell's sentence:
///
/// ```text
/// doing between #1 and @1 damage   ->   doing between 3 and 5 damage
/// ```
///
/// Magnitudes are printed unsigned. The file stores damage as a negative
/// number because that is what it does to hit points, but the sentence
/// around it already says "damage", and "between -3 and -5" reads as a
/// mistake.
///
/// A placeholder whose slot does not exist is left exactly as written. A
/// description that still shows `#3` is visibly a template that could not be
/// filled, which is a better failure than a confident `0`.
/// Another spell, named inside this one's description.
///
/// A description can talk about a spell it triggers — "triggers *46243%N
/// which reduces movement speed by *46243#1% for *46243%Z" — and every token
/// after the `*46243` reads off that spell rather than this one. Rendering it
/// needs the other spell's name, effects and duration, so they come in
/// together.
/// A name the description asks for by id, behind a tag saying what kind of
/// thing the id belongs to.
///
/// The client writes `{45}#12` for "the faction whose id is in slot 12" and
/// `{44}150401` for an item id written out. The tag is the table to look in:
///
/// | tag | what the id is | reads as |
/// |-----|----------------|----------|
/// | 27  | a spell line   | "any spell in the Nurturing Growth line" |
/// | 44  | an item        | "requires, but does not consume, an Axe of the Vindicator" |
/// | 45  | a faction      | "reduces your faction with Shades of Alra" |
///
/// Two more tags exist and are not resolved here. `{11}` is a race and there
/// is no race table to look it up in; twelve illusion spells carry it. `{39}`
/// is something else again -- 121 spells write `{39}@3` where the slot holds
/// 260, 265, 266 and the sentence wants a count of nearby creatures, which
/// those are not. The rest of `{39}` is the `%Q` and `%C` trailer, which is
/// dropped before any of this runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The tag, as the description writes it between braces.
    pub tag: u32,
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct SpellRef {
    pub id: u32,
    pub name: String,
    pub effects: Vec<Effect>,
    pub duration_formula: i64,
    pub duration_ticks: i64,
    /// How far the area effect reaches, quoted as `%J`. On a reference more
    /// often than not: "all group members within a *$7%J foot radius" is
    /// asking for the *triggered* spell's radius, not this one's.
    pub aoe_range: i64,
}

/// The numbers a description quotes that are not effect slots.
///
/// Four columns the client keeps beside the spell rather than in a slot, each
/// with a token that reads it: the recourse it casts back, the hate it adds,
/// how many hits it lasts and how many it can strike.
#[derive(Debug, Clone, Copy, Default)]
pub struct Quoted {
    pub recourse: i64,
    pub hate: i64,
    /// A second hate number, quoted as `%M`. Separate from `hate`: a spell
    /// that has one usually reads zero for the other.
    pub bonus_hate: i64,
    /// How long an area effect has to find its targets, in milliseconds,
    /// quoted as `%i` by a sentence that says seconds.
    pub aoe_duration: i64,
    pub hit_number: i64,
    pub max_targets: i64,
    pub skill: i64,
    /// How far an area effect reaches, in feet, quoted as `%J` -- and as
    /// `%j` by the two spells that say "in a radius of %j around the
    /// caster". Nothing distinguishes the two but the case.
    pub aoe_range: i64,
}

pub fn render(description: &str, effects: &[Effect], duration: Duration) -> String {
    render_with_skill(description, effects, duration, &[], -1)
}

/// Render with references resolved, but no skill to hand.
pub fn render_with(
    description: &str,
    effects: &[Effect],
    duration: Duration,
    refs: &[SpellRef],
) -> String {
    render_with_skill(description, effects, duration, refs, -1)
}

/// Render, resolving references to other spells where they can be resolved.
///
/// `refs` is whatever the caller managed to look up. A reference to a spell
/// that is not there is left as it was written rather than blanked: the
/// sentence stays readable and the unresolved marker is visible, which is
/// preferable to "triggers  which reduces movement speed by %".
pub fn render_with_skill(
    description: &str,
    effects: &[Effect],
    duration: Duration,
    refs: &[SpellRef],
    skill_code: i64,
) -> String {
    render_full(
        description,
        effects,
        duration,
        refs,
        Quoted { skill: skill_code, ..Default::default() },
    )
}

/// Render with everything a sentence can quote.
pub fn render_full(
    description: &str,
    effects: &[Effect],
    duration: Duration,
    refs: &[SpellRef],
    q: Quoted,
) -> String {
    render_named(description, effects, duration, refs, q, &[])
}

/// Render, and put a name to the ids the sentence tags.
///
/// `named` is whatever the caller managed to look up, on the same terms as
/// `refs`: an id that is not in it stays as it was written, because
/// "requires, but does not consume, an {44}150401" is a sentence a reader
/// can still get something out of, and "requires, but does not consume, an"
/// is not.
pub fn render_named(
    description: &str,
    effects: &[Effect],
    duration: Duration,
    refs: &[SpellRef],
    q: Quoted,
    named: &[Named],
) -> String {
    if description.is_empty() {
        return String::new();
    }
    // `{39}%Q` is not prose. All 155 spells carrying it write exactly that,
    // always last and always after the closing full stop, and %Q never
    // appears without it. The client does not put it on screen and neither
    // does this; it is dropped rather than rendered as the litter it would
    // otherwise be on 154 castable spells.
    //
    // `{39}%C` is the same trailer with a different letter: 90 spells carry
    // it, all 90 end with it, and %C never appears without the `{39}` in
    // front. Same treatment, for the same reason.
    let mut description = description;
    for tail in ["}%Q", "}%C"] {
        description = match description.rfind(tail) {
            Some(at) if description[at + 3..].trim().is_empty() => description[..at]
                .rfind('{')
                .map(|open| description[..open].trim_end())
                .unwrap_or(description),
            _ => description,
        };
    }
    let mut out = String::with_capacity(description.len());
    let mut chars = description.chars().peekable();
    // The spell the next token talks about. Set by `*<id>` and cleared after
    // the token it governs, because the client writes the marker again for
    // every token: "*46243%N ... *46243#1% ... *46243%Z".
    let mut subject: Option<&SpellRef> = None;
    while let Some(c) = chars.next() {
        // `*` names the spell the following token reads from. The id is
        // usually not written out: `*$3` means "the spell whose id is in
        // effect slot 3", which is where a trigger keeps it. Only 26 spells
        // write a literal id against 9,724 that point at a slot.
        //
        // The slot is read off *this* spell, since it is this spell's
        // description doing the pointing.
        if c == '*' {
            let mut consumed = String::from("*");
            let id = match chars.peek() {
                Some(d) if d.is_ascii_digit() => Some(take_digits(&mut chars, &mut consumed)),
                // `*%R` is the recourse — the spell cast back on the caster.
                // "Triggers *%R%N, which will heal your group for *%R#6."
                Some('%') => {
                    chars.next();
                    consumed.push('%');
                    match chars.peek() {
                        Some('R') => {
                            chars.next();
                            consumed.push('R');
                            u32::try_from(q.recourse).ok().filter(|n| *n > 0)
                        }
                        _ => None,
                    }
                }
                Some('#') | Some('$') | Some('@') => {
                    let which = *chars.peek().unwrap();
                    chars.next();
                    consumed.push(which);
                    let n = take_digits(&mut chars, &mut consumed);
                    slot(effects, n as i64).map(|e| match which {
                        '#' => e.base,
                        '@' => if e.max == 0 { e.base } else { e.max },
                        _ => e.base2,
                    } as u32)
                }
                _ => None,
            };
            match id.and_then(|n| refs.iter().find(|r| r.id == n)) {
                Some(r) => subject = Some(r),
                // Left exactly as written. A sentence with a visible marker
                // in it is easier to make sense of than one with a hole.
                None => out.push_str(&consumed),
            }
            continue;
        }
        let (eff, dur) = match subject {
            Some(r) => (r.effects.as_slice(), duration_of(r)),
            None => (effects, duration),
        };
        match c {
            '#' | '@' | '$' => {
                let mut digits = String::new();
                while let Some(d) = chars.peek() {
                    if d.is_ascii_digit() {
                        digits.push(*d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                match digits.parse::<i64>().ok().and_then(|n| slot(eff, n)) {
                    Some(e) => {
                        let v = match c {
                            '#' => e.base,
                            '@' => {
                                // A slot with no cap does not grow, so its
                                // maximum is its base.
                                if e.max == 0 {
                                    e.base
                                } else {
                                    e.max
                                }
                            }
                            _ => e.base2,
                        };
                        out.push_str(&v.abs().to_string());
                    }
                    None => {
                        out.push(c);
                        out.push_str(&digits);
                    }
                }
            }
            '%' => match chars.peek() {
                // Lowercase z is this spell's duration; uppercase Z is the
                // subject's. With no subject they mean the same thing.
                Some('z') | Some('Z') => {
                    chars.next();
                    out.push_str(dur.text().trim_start_matches("up to "));
                }
                // The subject's name. Only meaningful after a `*<id>`; with
                // no subject there is nothing to name, so it is left alone.
                // The skill the attack trains. "Performs a %S skill attack"
                // is 700 spells, and reads as nonsense without it.
                Some('S') => {
                    chars.next();
                    match skill(q.skill) {
                        Some(n) => out.push_str(n),
                        None => out.push_str("%S"),
                    }
                }
                // Hate is stored negative — the sentence says "reduces the
                // target's hatred by %H points" and supplies the direction.
                Some('H') => {
                    chars.next();
                    push_num(&mut out, q.hate.abs(), "%H");
                }
                Some('M') => {
                    chars.next();
                    push_num(&mut out, q.bonus_hate.abs(), "%M");
                }
                // The sentence supplies the word "seconds", so this supplies
                // only the number: 7500ms reads 7.5, and 3000ms reads 3
                // rather than 3.0.
                Some('i') => {
                    chars.next();
                    if q.aoe_duration > 0 {
                        let secs = q.aoe_duration as f64 / 1000.0;
                        if (secs.fract()).abs() < f64::EPSILON {
                            out.push_str(&format!("{}", secs as i64));
                        } else {
                            out.push_str(&format!("{secs}"));
                        }
                    } else {
                        out.push_str("%i");
                    }
                }
                Some('L') => {
                    chars.next();
                    push_num(&mut out, q.hit_number, "%L");
                }
                Some('T') => {
                    chars.next();
                    push_num(&mut out, q.max_targets, "%T");
                }
                // `%N` and `%n` are one token in two cases. Falsified
                // Death triggers `*$5%n` and slot 5 holds 46935, which is
                // Evader's Invisibility; Hobble of Spirits triggers `*#4%n`
                // and slot 4 holds Hobble of Spirits Snare I. Whatever the
                // client means by the case, it names the same spell.
                Some('N') | Some('n') => {
                    let c = chars.next();
                    match subject {
                        Some(r) => out.push_str(&r.name),
                        None => {
                            out.push('%');
                            out.extend(c);
                        }
                    }
                }
                // The radius of the area effect, in feet. Reads off the
                // referenced spell where there is one, because that is what
                // the sentence is describing: "all group members within a
                // *$7%J foot radius" is the triggered spell's reach.
                Some('J') | Some('j') => {
                    let c = chars.next();
                    let n = subject.map(|r| r.aoe_range).unwrap_or(q.aoe_range);
                    if n > 0 {
                        out.push_str(&n.to_string());
                    } else {
                        out.push('%');
                        out.extend(c);
                    }
                }
                // As `%L`. One spell writes it lowercase -- "up to %l
                // incoming hits" against "for up to %L hits" -- and means
                // the same column.
                Some('l') => {
                    chars.next();
                    push_num(&mut out, q.hit_number, "%l");
                }
                _ => out.push('%'),
            },
            _ => out.push(c),
        }
        // A marker governs one token, then the sentence is about this spell
        // again.
        if matches!(c, '#' | '@' | '$' | '%') {
            subject = None;
        }
    }
    put_names(&out, named)
}

/// Replace `{tag}id` with the name that id belongs to.
///
/// Done after the slots are filled rather than during, because the id is
/// usually not written out: the description says `{45}#12` and the number
/// only exists once slot 12 has been read. By this point the text says
/// `{45}1791` and the tag and the id are side by side.
///
/// A pair that is not in `named` is left exactly as it was. That covers both
/// the tags nothing here resolves and an id whose row this database does not
/// hold, and in either case the sentence keeps its number rather than losing
/// the clause.
fn put_names(s: &str, named: &[Named]) -> String {
    if named.is_empty() || !s.contains('{') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let parsed = rest[1..].find('}').and_then(|close| {
            let tag: u32 = rest[1..close + 1].parse().ok()?;
            let after = &rest[close + 2..];
            let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0 {
                return None;
            }
            let id: i64 = after[..digits].parse().ok()?;
            let n = named.iter().find(|n| n.tag == tag && n.id == id)?;
            Some((n.name.as_str(), close + 2 + digits))
        });
        match parsed {
            Some((name, used)) => {
                out.push_str(name);
                rest = &rest[used..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Read a run of digits, remembering what was consumed in case the reference
/// turns out not to resolve and has to be written back out unchanged.
fn take_digits(
    chars: &mut std::iter::Peekable<std::str::Chars>,
    consumed: &mut String,
) -> u32 {
    let mut digits = String::new();
    while let Some(d) = chars.peek() {
        if d.is_ascii_digit() {
            digits.push(*d);
            consumed.push(*d);
            chars.next();
        } else {
            break;
        }
    }
    digits.parse().unwrap_or(0)
}

/// A number the sentence wants, or the token back if there is none.
///
/// Zero is "not set" for all of these — a spell that strikes nobody and
/// lasts no hits is not a spell — so it leaves the marker rather than
/// claiming a limit of nought.
fn push_num(out: &mut String, v: i64, token: &str) {
    if v > 0 {
        out.push_str(&v.to_string());
    } else {
        out.push_str(token);
    }
}

fn duration_of(r: &SpellRef) -> Duration {
    duration(r.duration_formula, r.duration_ticks)
}

fn slot(effects: &[Effect], n: i64) -> Option<&Effect> {
    effects.iter().find(|e| e.slot == n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eff(slot: i64, spa: i64, base: i64, max: i64) -> Effect {
        Effect {
            slot,
            spa,
            base,
            base2: 0,
            calc: 101,
            max,
        }
    }

    #[test]
    fn the_sentence_quotes_the_columns_beside_the_spell() {
        // Roar of Thunder I, Wrath of the Wild I and Pogonip, verbatim.
        let q = Quoted { hate: -2500, hit_number: 5, max_targets: 4, ..Default::default() };
        let got = render_full(
            "reduces hatred by %H points, a shield for up to %L hits, \
             dissipates after damaging %T creatures.",
            &[], Duration::Instant, &[], q,
        );
        // Hate is stored negative and the sentence supplies the direction.
        assert!(got.contains("by 2500 points"), "{got}");
        assert!(got.contains("up to 5 hits"), "{got}");
        assert!(got.contains("damaging 4 creatures"), "{got}");
    }

    #[test]
    fn an_unset_column_leaves_its_token_alone() {
        // Zero means "not set" for all of these. A spell that strikes nobody
        // and lasts no hits is not a spell, so the marker stays rather than
        // the sentence claiming a limit of nought.
        let got = render_full(
            "hatred by %H, up to %L hits, %T creatures.",
            &[], Duration::Instant, &[], Quoted::default(),
        );
        assert_eq!(got, "hatred by %H, up to %L hits, %T creatures.");
    }

    #[test]
    fn a_recourse_is_named_when_it_is_to_hand() {
        // Zevfeer's Theft of Vitae: *%R is the spell cast back on the caster,
        // which lives in its own column rather than in an effect slot.
        let recourse = SpellRef {
            id: 2481,
            name: "Zevfeer's Theft of Vitae Recourse".into(),
            effects: vec![eff(6, 0, 80, 0)],
            duration_formula: 0,
            duration_ticks: 0,
            aoe_range: 0,
        };
        let q = Quoted { recourse: 2481, ..Default::default() };
        let got = render_full(
            "Triggers *%R%N, which will heal your group for *%R#6 hit points.",
            &[], Duration::Instant, &[recourse], q,
        );
        assert_eq!(
            got,
            "Triggers Zevfeer's Theft of Vitae Recourse, which will heal your \
             group for 80 hit points."
                .replace("             ", " ")
                .replace("  ", " ")
        );
    }

    /// `%n` names the spell a marker points at, exactly as `%N` does.
    ///
    /// Hobble of Spirits is the case that settles it: slot 4 holds 3280, and
    /// spell 3280 is "Hobble of Spirits Snare I". Whatever the client means
    /// by the lower case, it is not a different spell.
    #[test]
    fn a_lower_case_n_names_a_spell_too() {
        let snare = SpellRef {
            id: 3280,
            name: "Hobble of Spirits Snare I".into(),
            effects: vec![],
            duration_formula: 0,
            duration_ticks: 0,
            aoe_range: 0,
        };
        let got = render_full(
            "Allows your warder a chance to trigger *#4%n while melee attacking.",
            &[eff(4, 85, 3280, 150)], Duration::Instant, &[snare], Quoted::default(),
        );
        assert_eq!(
            got,
            "Allows your warder a chance to trigger Hobble of Spirits Snare I \
             while melee attacking."
                .replace("             ", " ")
        );
        // And with nothing to point at, the token stays rather than leaving
        // a gap where a spell name should be.
        let bare = render_full(
            "triggers *#4%n.", &[], Duration::Instant, &[], Quoted::default());
        assert_eq!(bare, "triggers *#4%n.");
    }

    /// `%J` is how far the area effect reaches, in feet.
    #[test]
    fn a_radius_is_quoted_in_feet() {
        // Heroic Bound I, verbatim, with its own 40-foot radius.
        let q = Quoted { aoe_range: 40, max_targets: 8, ..Default::default() };
        assert_eq!(
            render_full("up to %T opponents within a %J foot radius.",
                        &[], Duration::Instant, &[], q),
            "up to 8 opponents within a 40 foot radius."
        );
        // On a marker it is the *referenced* spell's reach: "all group
        // members within a *$7%J foot radius" is asking about the spell
        // being cast on them, which reaches 600 feet where this one does not
        // reach at all.
        let blessed = SpellRef {
            id: 3557,
            name: "Apex of the Pathfinders I".into(),
            effects: vec![],
            duration_formula: 0,
            duration_ticks: 0,
            aoe_range: 600,
        };
        assert_eq!(
            render_full(
                "all group members within a *$7%J foot radius.",
                // `$7` is slot 7's *second* value, which is where a trigger
                // keeps the id of the spell it casts.
                &[Effect { slot: 7, spa: 470, base: 0, base2: 3557, calc: 101, max: 0 }],
                Duration::Instant, &[blessed], Quoted::default()),
            "all group members within a 600 foot radius."
        );
    }

    /// `{39}%C` is the same trailer as `{39}%Q`, and goes the same way.
    ///
    /// All 90 spells carrying it write it last, after the closing full stop,
    /// and `%C` never appears without the `{39}` in front of it.
    #[test]
    fn the_trailer_is_dropped_whichever_letter_it_ends_in() {
        for tail in ["{39}%Q", "{39}%C"] {
            assert_eq!(
                render_full(&format!("increasing their hatred by 27036. {tail}"),
                            &[], Duration::Instant, &[], Quoted::default()),
                "increasing their hatred by 27036."
            );
        }
    }

    /// `{tag}id` is replaced by the name that id belongs to -- and left alone
    /// when nothing can name it, which is the more common case.
    #[test]
    fn a_tagged_id_is_given_its_name() {
        let named = vec![
            Named { tag: 44, id: 150401, name: "Axe of the Vindicator".into() },
            Named { tag: 45, id: 1791, name: "Shades of Alra".into() },
        ];
        // Written out, as Axe of Derakor writes it.
        assert_eq!(
            render_named("Requires, but does not consume, an {44}150401.",
                         &[], Duration::Instant, &[], Quoted::default(), &named),
            "Requires, but does not consume, an Axe of the Vindicator."
        );
        // Or held in a slot, as Agents of Light holds it -- the id only
        // exists once slot 12 has been read, which is why this runs after.
        assert_eq!(
            render_named("reduces your faction with {45}#12 by $12 points.",
                         &[eff(12, 368, 1791, 0)], Duration::Instant, &[],
                         Quoted::default(), &named),
            "reduces your faction with Shades of Alra by 0 points."
        );
        // A tag nothing resolves keeps its number. `{11}` is a race and
        // there is no race table; twelve illusion spells rely on this.
        assert_eq!(
            render_named("Transforms you into a {11}#1.", &[eff(1, 58, 137, 3)],
                         Duration::Instant, &[], Quoted::default(), &named),
            "Transforms you into a {11}137."
        );
        // As does an id that is simply not held -- 76 spells summon an item
        // the catalogue does not carry.
        assert_eq!(
            render_named("Summons an {44}17281.", &[], Duration::Instant, &[],
                         Quoted::default(), &named),
            "Summons an {44}17281."
        );
    }

    #[test]
    fn a_description_can_talk_about_another_spell() {
        // Knee Strike IX, verbatim: every token after a marker reads off the
        // snare it triggers, not off the strike itself.
        let snare = SpellRef {
            id: 46243,
            name: "Knee Strike Snare I".into(),
            effects: vec![eff(1, 3, -50, 0)],
            duration_formula: 3,
            duration_ticks: 2,
            aoe_range: 0,
        };
        let strike = [eff(4, 193, 275, 0)];
        let got = render_with(
            "Performs an attack with a base damage of #4, and triggers \
             *46243%N which reduces movement speed by *46243#1% for *46243%Z.",
            &strike,
            duration(3, 10),
            &[snare],
        );
        assert!(got.contains("base damage of 275"), "own slot: {got}");
        assert!(got.contains("triggers Knee Strike Snare I"), "name: {got}");
        assert!(got.contains("movement speed by 50%"), "subject slot: {got}");
        assert!(!got.contains('*'), "a marker survived: {got}");
        // And the subject does not leak past the token it governs.
        assert!(got.contains("base damage of 275"));
    }

    #[test]
    fn a_reference_to_a_spell_we_do_not_have_is_left_as_written() {
        // Better a visible marker than a sentence with a hole in it.
        let got = render_with("Inflicts *61386%N on your target.", &[], Duration::Instant, &[]);
        assert_eq!(got, "Inflicts *61386%N on your target.");
    }

    #[test]
    fn a_bare_percent_n_is_not_invented() {
        // With no subject there is no spell to name.
        let got = render_with("Adds %N to the target.", &[], Duration::Instant, &[]);
        assert_eq!(got, "Adds %N to the target.");
    }

    #[test]
    fn an_icon_lands_on_the_right_sheet_and_square() {
        // Verified against the pictures: icon 4 is the boot on the first
        // sheet, and Spirit of Wolf uses it.
        assert_eq!(IconSlot::of(4), IconSlot { sheet: 1, row: 0, col: 4 });
        // Icon 109 is on the fourth sheet, second square.
        assert_eq!(IconSlot::of(109), IconSlot { sheet: 4, row: 0, col: 1 });
        // The last square of a sheet, and the first of the next.
        assert_eq!(IconSlot::of(35), IconSlot { sheet: 1, row: 5, col: 5 });
        assert_eq!(IconSlot::of(36), IconSlot { sheet: 2, row: 0, col: 0 });
        assert_eq!(IconSlot::of(0).offset(), (0, 0));
        assert_eq!(IconSlot::of(7).offset(), (-40, -40));
    }

    #[test]
    fn damage_reads_unsigned_in_a_sentence_that_says_damage() {
        // Burst of Flame, exactly as the game writes it.
        let e = vec![eff(1, 0, -3, 5)];
        let got = render(
            "Creates a ball of fire that burns your target, doing between #1 and @1 damage.",
            &e,
            Duration::Instant,
        );
        assert_eq!(
            got,
            "Creates a ball of fire that burns your target, doing between 3 and 5 damage."
        );
    }

    #[test]
    fn a_duration_placeholder_reads_as_a_duration() {
        let e = vec![eff(1, 3, 30, 55)];
        let got = render(
            "Infuses your target with the spirit of the wolf, increasing their \
             movement speed for %z.",
            &e,
            duration(3, 360),
        );
        assert!(got.ends_with("movement speed for 36m."), "{got}");
    }

    #[test]
    fn a_placeholder_with_no_slot_is_left_visible() {
        // Better a template nobody filled than a confident zero.
        let got = render("heals #1 and also #7 somehow", &[eff(1, 0, 40, 40)], Duration::Instant);
        assert_eq!(got, "heals 40 and also #7 somehow");
    }

    #[test]
    fn a_slot_with_no_cap_does_not_grow() {
        let e = vec![eff(1, 0, 40, 0)];
        assert_eq!(render("#1 to @1", &e, Duration::Instant), "40 to 40");
    }

    #[test]
    fn durations_read_in_the_units_a_person_would_use() {
        assert_eq!(duration(0, 0).text(), "instant");
        assert_eq!(duration(50, 0).text(), "permanent");
        assert_eq!(duration(3, 5).text(), "up to 30s");
        assert_eq!(duration(3, 360).text(), "up to 36m");
        assert_eq!(duration(3, 600).text(), "up to 1h");
        assert_eq!(duration(3, 700).text(), "up to 1h 10m");
    }

    #[test]
    fn a_part_minute_is_not_rounded_away() {
        // Burrowing Scarab, 35 ticks. The client's own tooltip reads
        // "for up to 0:03:30", and this used to print "up to 3m".
        assert_eq!(duration(6, 35).text(), "up to 3m 30s");
        assert_eq!(duration(3, 11).text(), "up to 1m 6s");
        assert_eq!(duration(3, 601).text(), "up to 1h 6s");
    }

    #[test]
    fn an_unknown_affect_says_so_rather_than_guessing() {
        assert_eq!(eff(1, 3, 30, 55).name(), "movement speed");
        assert!(eff(1, 3, 30, 55).known());
        // 470 used to be unknown here and is TriggerBestInSpellGroup. The
        // table reaches 537 now, so the number that stands for "not in any
        // table" has to come from past the end of it — 529 is one of five the
        // client uses and EQEmu does not name, 23 slots between them.
        let unknown = eff(1, 529, 1, 0);
        assert_eq!(unknown.name(), "effect 529");
        assert!(!unknown.known());
    }

    #[test]
    fn an_undecoded_table_value_returns_nothing_rather_than_a_guess() {
        assert_eq!(resist(2), Some("fire"));
        assert_eq!(resist(9), None);
        assert_eq!(skill(24), Some("evocation"));
        // Both named off the client's own tooltip rather than inferred.
        assert_eq!(skill(12), Some("brass instruments"));
        assert_eq!(skill(49), Some("stringed instruments"));
        assert_eq!(skill(98), None);
        assert_eq!(target(6), Some("self"));
        assert_eq!(target(56), None);
    }

    #[test]
    fn a_scroll_names_the_spell_it_teaches() {
        assert_eq!(
            scroll_of("Song: Cassindra's Chorus of Clarity"),
            Some("Cassindra's Chorus of Clarity")
        );
        assert_eq!(scroll_of("Spell: Burst of Flame"), Some("Burst of Flame"));
        // An ordinary item teaches nothing, and neither does a bare prefix.
        assert_eq!(scroll_of("Fine Steel Dagger"), None);
        assert_eq!(scroll_of("Spell:"), None);
        assert_eq!(scroll_of("Spell:   "), None);
    }

    #[test]
    fn every_observed_effect_shape_parses() {
        let e = parse_effect("Combat Effect: Fury of the Chosen").unwrap();
        assert_eq!(e.kind, EffectKind::Combat);
        assert_eq!(e.spell, "Fury of the Chosen");
        assert_eq!(e.detail, "");

        let e = parse_effect("Combat Effect: Earthquake (Req Level 45)").unwrap();
        assert_eq!(e.spell, "Earthquake");
        assert_eq!(e.detail, "(Req Level 45)");

        let e = parse_effect(
            "Click Effect: Pillage Enchantment (Must Equip), cast 4.0s, cooldown 240s",
        )
        .unwrap();
        assert_eq!(e.kind, EffectKind::Click);
        assert_eq!(e.spell, "Pillage Enchantment");
        assert_eq!(e.detail, "(Must Equip), cast 4.0s, cooldown 240s");

        let e = parse_effect("Charge Effect: Locate Corpse, instant cast").unwrap();
        assert_eq!(e.kind, EffectKind::Charge);
        assert_eq!(e.spell, "Locate Corpse");
        assert_eq!(e.detail, "instant cast");

        assert_eq!(
            parse_effect("Focus Effect: Reanimation Haste I").unwrap().kind,
            EffectKind::Focus
        );
        assert_eq!(
            parse_effect("Worn Effect: Enduring Breath").unwrap().kind,
            EffectKind::Worn
        );
    }

    #[test]
    fn a_line_that_is_not_an_effect_is_not_one() {
        // Ordinary tooltip lines share the colon and must not be mistaken
        // for effects.
        assert_eq!(parse_effect("Size Cap: LARGE"), None);
        assert_eq!(parse_effect("Container: CLOSED"), None);
        assert_eq!(parse_effect("Fits in slot types: (Focus Exaltation)"), None);
        assert_eq!(parse_effect("no colon here"), None);
    }

    #[test]
    fn a_loose_key_forgives_punctuation_but_not_spelling() {
        assert_eq!(loose_key("Angstlich's Appalling Screech"),
                   loose_key("Angstlichs Appalling Screech"));
        assert_eq!(loose_key("Invisibility vs. Animals"),
                   loose_key("Invisibility Versus Animals"));
        // The reason it can only ever be a fallback: these are two spells.
        assert_eq!(loose_key("Frost Bolt"), loose_key("Frostbolt"));
    }

    #[test]
    fn a_rank_suffix_comes_off_a_spell_name() {
        assert_eq!(split_rank("Chords of Dissonance IV"), ("Chords of Dissonance", Some(4)));
        assert_eq!(split_rank("Venom of the Snake III"), ("Venom of the Snake", Some(3)));
        assert_eq!(split_rank("Something X"), ("Something", Some(10)));
    }

    #[test]
    fn an_unranked_name_is_left_alone() {
        assert_eq!(split_rank("Burrowing Scarab"), ("Burrowing Scarab", None));
        assert_eq!(split_rank("Gate"), ("Gate", None));
        assert_eq!(split_rank(""), ("", None));
    }

    #[test]
    fn classic_everquests_own_ranks_are_not_touched() {
        // "Cure Corruption Rk. II" is a name the spell file really holds.
        // Stripping the numeral would leave a dangling "Rk." matching nothing.
        assert_eq!(
            split_rank("Cure Corruption Rk. II"),
            ("Cure Corruption Rk. II", None)
        );
    }

    #[test]
    fn a_word_that_merely_looks_like_a_numeral_is_still_stripped() {
        // "I" and "V" are legitimate roman numerals, so a name ending in one
        // is ambiguous and this splits it. That is why the caller only ever
        // reaches for this after an exact lookup has already failed: a real
        // spell called "Mark V" is found before the question comes up.
        assert_eq!(split_rank("Mark V"), ("Mark", Some(5)));
    }
}
