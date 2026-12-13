//! Every page the site serves.
//!
//! The pages are written to be readable about their own limits. A drop count
//! is shown beside the kills it was drawn from and labelled as a floor; a
//! creature's health median disappears when it cannot honestly be computed;
//! a recipe whose inputs were never recorded says so rather than rendering as
//! a recipe that takes nothing. Wherever a number would look more complete
//! than it is, the page spends a line saying what is missing instead.

use eqdb_core::store::quoted;
use eqdb_core::fmt;
use eqdb_core::items;
use eqdb_core::aa::Agreement;
use eqdb_core::store::{
    AaPage, AaSummary, CatalogueEntry, ContributorRecord, CreaturePage, FactionEdge, FactionFacts, FactionRow,
    FactionSummary,
    AchievementView, ChestDrop, ItemAchievement, Hit, ItemPage, NpcSpot, QuestView, RecipeView, Sections, SpellPage,
    NpcQuestStep, NpcSpawnSpot, SpellRow, SpellSort, TaskKill, TaskLocation, TurnInRow,
    ZonePage, ZoneSummary,
};
use eqdb_core::quests;
use eqdb_core::spells;
use maud::{html, Markup, PreEscaped, DOCTYPE};

// ------------------------------------------------------------------- helpers

pub fn enc(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// Slug to the key it addresses, for every kind of page that has one.
///
/// Filled once at startup, for the same reason `ZONE_SHORTNAMES` below is:
/// the set only changes when a bundle is ingested, and `eqdb-ingest` is a
/// separate binary, so there is nothing this process could invalidate.
///
/// Derived rather than stored. A `slug` column would be a second copy of
/// something the name already determines, and a table is only worth that risk
/// when the derivation is expensive. 140,720 keys is a few megabytes and a
/// second of startup, which it is not.
static SLUGS: std::sync::OnceLock<
    std::collections::HashMap<(&'static str, String), String>,
> = std::sync::OnceLock::new();

/// Teach the router the slugs. Called once, before serving.
pub fn learn_slugs(keys: Vec<(&'static str, String)>) {
    let _ = SLUGS.set(
        keys.into_iter()
            .map(|(kind, key)| ((kind, eqdb_core::slug(&key)), key))
            .collect(),
    );
}

/// What a path segment addresses, if it addresses anything.
///
/// Returns the key, which every page function then treats exactly as it
/// treats a name: `key()` is idempotent over its own output, so nothing
/// downstream has to know a slug was involved.
///
/// `None` where the segment is not a slug this kind knows, and the caller
/// falls back to using it as a name. That fallback is what keeps a link
/// somebody wrote down by hand working, and what keeps the eighteen items
/// that lose a slug clash reachable.
pub fn from_slug(kind: &'static str, segment: &str) -> Option<String> {
    SLUGS.get()?.get(&(kind, segment.to_string())).cloned()
}

/// The address for a page of `kind` named `name`.
///
/// Falls back to the encoded name when the slug index has not been filled —
/// which is every unit test, none of which call `learn_slugs` — and when the
/// name has no page of that kind, where the encoded form is no worse than
/// what was there before.
fn url(kind: &'static str, prefix: &str, name: &str) -> String {
    let s = eqdb_core::slug(name);
    if !s.is_empty() && SLUGS.get().is_some_and(|m| m.contains_key(&(kind, s.clone()))) {
        return format!("{prefix}/{s}");
    }
    format!("{prefix}/{}", enc(name))
}

pub fn item_url(name: &str) -> String {
    // The grade is not part of an item's address; `base_key` is what says so,
    // and on EverQuest it is `key` by another name.
    url("item", "/item", &eqdb_core::store::base_key(name))
}

pub fn npc_url(name: &str) -> String {
    url("npc", "/npc", name)
}

/// Display name to the client's own shortname, for the games that have any.
///
/// Filled once at startup. The pairs are learned from logs and only change
/// when a bundle is ingested, which this process does not do — eqdb-ingest is
/// a separate binary — so there is nothing to invalidate.
static ZONE_SHORTNAMES: std::sync::OnceLock<
    std::collections::HashMap<String, String>,
> = std::sync::OnceLock::new();

/// Teach the URL builder the shortnames. Called once, before serving.
pub fn learn_zone_shortnames(rows: Vec<(String, String)>) {
    let _ = ZONE_SHORTNAMES.set(
        rows.into_iter()
            .map(|(zone, short)| (zone.to_lowercase(), short))
            .collect(),
    );
}

/// A zone's URL, by shortname where one is known.
///
/// `/zone/gukbottom` rather than `/zone/The%20Ruins%20of%20Old%20Guk`. The
/// shortname is
/// what the client calls the zone and what its map file is named, and it
/// survives being pasted into a chat window, which the encoded form does not.
///
/// Falls back to the display name, because shortnames are learned from logs
/// and most zones have none. Both forms resolve, so an old link still works
/// and a page whose shortname is learned later simply starts linking better.
pub fn zone_url(name: &str) -> String {
    if let Some(map) = ZONE_SHORTNAMES.get() {
        if let Some(short) = map.get(&name.to_lowercase()) {
            return url("zone", "/zone", short);
        }
    }
    url("zone", "/zone", name)
}

pub fn skill_url(name: &str) -> String {
    url("skill", "/skill", name)
}

/// A quest's address: `/quests/fof/queen_of_thorns`, under the short name of
/// its expansion, or `/quest/…` for one no expansion claims.
pub fn quest_url(q: &QuestView) -> String {
    let plain = url("quest", "/quest", &q.name);
    if q.expansion.is_empty() {
        return plain;
    }
    let tail = plain.trim_start_matches("/quest/");
    format!("/quests/{}/{}", eqdb_core::store::expansion_code(&q.expansion), tail)
}

pub fn faction_url(name: &str) -> String {
    url("faction", "/faction", name)
}

pub fn aa_url(name: &str) -> String {
    // Always the slug: the AA pages match on it directly, and a merged
    // "Item:" family's name is not a row the slug index is built from.
    let s = eqdb_core::slug(name);
    if s.is_empty() { url("aa", "/aa", name) } else { format!("/aa/{s}") }
}

/// Nothing to show, said in words rather than as an empty table.
fn empty(what: &str) -> Markup {
    html! { p.empty { (what) } }
}

// -------------------------------------------------------------------- layout

/// The sections a game can offer, in the order they appear in the bar.
const SECTIONS: &[(&str, &str)] = &[
    ("servers", "Servers"),
    ("expansions", "Expansions"),
    ("items", "Items"),
    ("zones", "Zones"),
    ("skills", "Tradeskills"),
    ("quests", "Quests"),
    ("spells", "Spells"),
    ("aa", "AAs"),
    ("achievements", "Achievements"),
    ("events", "Events"),
    ("factions", "Factions"),
    // Last, and after the sections it is about. A patch is the record of
    // what the game did to everything above rather than a thing of its own.
    ("patches", "Patches"),
];

/// Which of an item page's blocks are held back rather than genuinely empty.
///
/// The difference is the whole point. "No drop of this item has been
/// observed" is a claim about the world, and it is false when the drops are
/// merely locked — the page would be asserting an absence the database can
/// see is not there. A held-back block is absent instead, which claims
/// nothing, and is what the release list means everywhere else.
#[derive(Default, Clone, Copy)]
pub struct Hidden {
    pub drops: bool,
    pub vendors: bool,
    pub recipes: bool,
}

/// Everything the chrome needs: which section you are in, and what the site
/// has to offer.
///
/// It used to carry the game and a roster of every other one, for a version
/// switcher that let you ask the same question of EverQuest Legends. That
/// lives at eqldb now, and this site holds one game — so the switcher is a
/// link to somewhere else, in the footer, rather than a control in the bar.
pub struct Chrome<'a> {
    /// URL segment of the section being viewed, `""` for the front page.
    pub section: &'a str,
    pub sections: &'a Sections,
}

/// The stylesheet's address, versioned by its content.
///
/// The sheet is cached for a day under one URL, so a change to it reached
/// nobody who had loaded a page since -- the patch-page tiles were shrunk
/// and a reader still saw them full width. A hash of the sheet in the query
/// makes every change a new URL; the route ignores the query.
fn css_url() -> &'static str {
    use sha2::{Digest, Sha256};
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| {
        let h = Sha256::digest(crate::style::css().as_bytes());
        let v: String = h[..6].iter().map(|b| format!("{b:02x}")).collect();
        format!("/static/app.css?v={v}")
    })
}

pub fn layout(title: &str, chrome: &Chrome, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " | eqdb" }
                link rel="stylesheet" href=(css_url());
            }
            body {
                // Says plainly what the site is. Everything here is assembled
                // from logs somebody actually parsed, so the gaps are not
                // oversights to apologise for -- they are zones nobody has
                // played yet, and a reader who does not know that will read an
                // empty table as "nothing drops here".
                aside #notice .banner role="status" {
                    span {
                        strong { "Under construction." }
                        " Data is still being collected, so some pages are thin. Check back \
                         as it grows."
                    }
                    button type="button" aria-label="Dismiss this notice" { "×" }
                }
                script { (PreEscaped(NOTICE_JS)) }
                script { (PreEscaped(HOVER_JS)) }
                script { (PreEscaped(COPY_JS)) }

                header.top {
                    a.brand href="/" { "eqdb" }

                    nav {
                        // Only sections that actually hold something. An
                        // empty one is absent rather than greyed out.
                        @for (key, label) in SECTIONS {
                            @if chrome.sections.has(key) {
                                @let on = chrome.section == *key;
                                a href={ "/" (key) }
                                  style=(if on { "color:var(--text);font-weight:600" } else { "" }) {
                                    (label)
                                }
                            }
                        }
                        a href="/about" { "About the data" }
                    }
                    @if chrome.sections.searchable() {
                        form action={ "/search" } method="get" {
                            input type="search" name="q"
                                  placeholder="search…"
                                  autocomplete="off";
                            button type="submit" { "Search" }
                        }
                    }
                }
                main { (body) }
                (site_footer())
            }
        }
    }
}

/// One social link. The paths are the brands' own marks, the same ones
/// eqrng.com carries, so the two sites are recognisably a pair.
fn social(href: &str, title: &str, path: &str) -> Markup {
    html! {
        a href=(href) target="_blank" rel="noopener noreferrer" title=(title) aria-label=(title) {
            svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" {
                path d=(path) {}
            }
        }
    }
}

/// The site footer, built to match eqrng.com's: who made it, where else to
/// find them, and whose trademark this is all about.
///
/// The Daybreak line is the part that matters and is not decoration. Every
/// name, number and icon on this site came out of their game, and a reader
/// arriving from a search result should not have to wonder whether this is
/// an official site. It says plainly that it is not.
fn site_footer() -> Markup {
    const YOUTUBE: &str = "M23.498 6.186a3.016 3.016 0 0 0-2.122-2.136C19.505 3.545 12 3.545 12 3.545s-7.505 0-9.377.505A3.017 3.017 0 0 0 .502 6.186C0 8.07 0 12 0 12s0 3.93.502 5.814a3.016 3.016 0 0 0 2.122 2.136c1.871.505 9.376.505 9.376.505s7.505 0 9.377-.505a3.015 3.015 0 0 0 2.122-2.136C24 15.93 24 12 24 12s0-3.93-.502-5.814zM9.545 15.568V8.432L15.818 12l-6.273 3.568z";
    const GITHUB: &str = "M12 0c-6.626 0-12 5.373-12 12 0 5.302 3.438 9.8 8.207 11.387.599.111.793-.261.793-.577v-2.234c-3.338.726-4.033-1.416-4.033-1.416-.546-1.387-1.333-1.756-1.333-1.756-1.089-.745.083-.729.083-.729 1.205.084 1.839 1.237 1.839 1.237 1.07 1.834 2.807 1.304 3.492.997.107-.775.418-1.305.762-1.604-2.665-.305-5.467-1.334-5.467-5.931 0-1.311.469-2.381 1.236-3.221-.124-.303-.535-1.524.117-3.176 0 0 1.008-.322 3.301 1.23.957-.266 1.983-.399 3.003-.404 1.02.005 2.047.138 3.006.404 2.291-1.552 3.297-1.23 3.297-1.23.653 1.653.242 2.874.118 3.176.77.84 1.235 1.911 1.235 3.221 0 4.609-2.807 5.624-5.479 5.921.43.372.823 1.102.823 2.222v3.293c0 .319.192.694.801.576 4.765-1.589 8.199-6.086 8.199-11.386 0-6.627-5.373-12-12-12z";
    const TWITTER: &str = "M23.953 4.57a10 10 0 01-2.825.775 4.958 4.958 0 002.163-2.723c-.951.555-2.005.959-3.127 1.184a4.92 4.92 0 00-8.384 4.482C7.69 8.095 4.067 6.13 1.64 3.162a4.822 4.822 0 00-.666 2.475c0 1.71.87 3.213 2.188 4.096a4.904 4.904 0 01-2.228-.616v.06a4.923 4.923 0 003.946 4.827 4.996 4.996 0 01-2.212.085 4.936 4.936 0 004.604 3.417 9.867 9.867 0 01-6.102 2.105c-.39 0-.779-.023-1.17-.067a13.995 13.995 0 007.557 2.209c9.053 0 13.998-7.496 13.998-13.985 0-.21 0-.42-.015-.63A9.935 9.935 0 0024 4.59z";
    const LINKEDIN: &str = "M20.447 20.452h-3.554v-5.569c0-1.328-.027-3.037-1.852-3.037-1.853 0-2.136 1.445-2.136 2.939v5.667H9.351V9h3.414v1.561h.046c.477-.9 1.637-1.85 3.37-1.85 3.601 0 4.267 2.37 4.267 5.455v6.286zM5.337 7.433c-1.144 0-2.063-.926-2.063-2.065 0-1.138.92-2.063 2.063-2.063 1.14 0 2.064.925 2.064 2.063 0 1.139-.925 2.065-2.064 2.065zm1.782 13.019H3.555V9h3.564v11.452zM22.225 0H1.771C.792 0 0 .774 0 1.729v20.542C0 23.227.792 24 1.771 24h20.451C23.2 24 24 23.227 24 22.271V1.729C24 .774 23.2 0 22.222 0h.003z";
    const TWITCH: &str = "M11.571 4.714h1.715v5.143H11.57zm4.715 0H18v5.143h-1.714zM6 0L1.714 4.286v15.428h5.143V24l4.286-4.286h3.428L22.286 12V0zm14.571 11.143l-3.428 3.428h-3.429l-3 3v-3H6.857V1.714h13.714Z";
    const KOFI: &str = "M23.881 8.948c-.773-4.085-4.859-4.593-4.859-4.593H.723c-.604 0-.679.798-.679.798s-.082 7.324-.033 11.596c.048 4.272-.001 3.041-.001 3.041s-.073.798.531.798c.604 0 3.056.026 3.056.026s1.723 4.247 7.652 3.502c5.929-.746 6.698-5.255 6.698-5.255l3.674-.009s4.056-.318 3.781-4.357c-.118-1.665-1.058-3.006-2.541-3.647 1.284-.536 2.523-1.683 2.12-3.9zm-5.734 6.771h-2.591s-.851 3.05-4.63 3.364c-3.778.314-4.811-2.632-4.811-2.632V6.707h9.598s3.017.314 3.17 3.15c.094 1.775-.959 3.105-2.736 3.862z";

    html! {
        footer {
            // One row, not a grid of three stubs. The columns were the shape
            // eqrng.com uses because that footer has a site's worth of links
            // to organise; this one has five, and three headed columns to
            // hold five links is most of a screen of chrome under every page.
            .foot-top {
                nav.foot-links {
                    strong { "eqdb" }
                    a href="/" { "Home" }
                    a href="/about" { "About the data" }
                    a href="/privacy" { "Privacy" }
                    // The other game is a different site now, not a tab here.
                    a href="https://eqldb.hammackj.com" { "eqldb.hammackj.com" }
                    a href="https://hammackj.com" { "hammackj.com" }
                    a href="https://eqrng.com" { "EQRng.com" }
                }
                .foot-social {
                    (social("https://youtube.com/@hammackj", "YouTube", YOUTUBE))
                    (social("https://github.com/hammackj", "GitHub", GITHUB))
                    (social("https://twitter.com/hammackj", "Twitter", TWITTER))
                    (social("https://linkedin.com/in/hammackj", "LinkedIn", LINKEDIN))
                    (social("https://twitch.tv/hammackj", "Twitch", TWITCH))
                    (social("https://ko-fi.com/hammackj", "Ko-fi", KOFI))
                }
            }

            .foot-bar {
                span {
                    "© 2026 eqdb " (env!("CARGO_PKG_VERSION")) " · "
                    a href="https://hammackj.com" rel="noopener noreferrer" { "hammackj" }
                }
            }

            p.foot-legal {
                a href="https://www.everquest.com" rel="noopener noreferrer" { "EverQuest" }
                " is a registered trademark of "
                a href="https://www.daybreakgames.com" rel="noopener noreferrer" { "Daybreak Game Company LLC" }
                ". eqdb is not affiliated with Daybreak Game Company, LLC or its subsidiaries. \
                 Game data and artwork are theirs, shown here for reference on a site that \
                 carries no advertising and sells nothing."
            }
        }
    }
}

// ---------------------------------------------------------------------- pages

/// The front page: what the site holds, and the ways in.
///
/// There used to be two of these, `/` picking a game and `/g` showing the one
/// you picked. There is one game, so this is both — the counts and the lists
/// that were the game page, then the census and who contributed, which were
/// the site page.
/// What is newest in each open section, for the home page. Empty lists are
/// sections that are closed or hold nothing.
#[derive(Default)]
pub struct Newest {
    /// Highest item ids: the game numbers items as it adds them.
    pub items: Vec<String>,
    /// Most recently updated quests.
    pub quests: Vec<QuestView>,
    /// (recipe id, product, skill), by the product's item id.
    pub recipes: Vec<(String, String, String)>,
    /// (spell id, name, patch date) for spells the latest patches added.
    pub spells: Vec<(u32, String, String)>,
    /// (date, spells added, spells changed), newest first.
    pub patches: Vec<(String, usize, usize)>,
}

pub fn index(
    sections: &Sections,
    zones: &[ZoneSummary],
    skills: &[(String, i64)],
    newest: &Newest,
    people: &[ContributorRecord],
    events: Option<Markup>,
) -> Markup {
    let quests = &newest.quests;
    html! {
        h1 { "EverQuest" }

        // What is on in the game right now comes first: it is the one thing
        // here that changes from day to day.
        @if let Some(ev) = events { (ev) }

        @if sections.is_empty() {
            (empty("Nothing on file for this game yet."))
        } @else {
            // Every count is a way in. They were plain boxes, so a reader
            // looking at "258 AAs" had nothing to click and the only door on
            // the page was a sentence underneath about spells.
            .cards {
                @for (n, label, section) in [
                    (sections.items, "Items", "items"),
                    (sections.creatures, "Creatures", ""),
                    (sections.zones, "Zones", "zones"),
                    (sections.recipes, "Recipes", "skills"),
                    (sections.quests, "Quests", "quests"),
                    (sections.aa, "AAs", "aa"),
                    (sections.achievements, "Achievements", "achievements"),
                    (sections.factions, "Factions", "factions"),
                    (sections.spells, "Spells", "spells"),
                    (sections.patches, "Patches", "patches"),
                ] {
                    @if n > 0 {
                        // Creatures have no list page of their own; they are
                        // reached through a zone. That one stays a box.
                        @if section.is_empty() {
                            .card { .n { (fmt::count(n as u64)) } .l { (label) } }
                        } @else {
                            a.card href={ "/" (section) } {
                                .n { (fmt::count(n as u64)) } .l { (label) }
                            }
                        }
                    }
                }
            }
        }

        @if !newest.items.is_empty() {
            h2 { "Recently added items" }
            ul.cols {
                @for name in &newest.items {
                    li { a href=(item_url(name)) { (name) } }
                }
            }
            p { a href="/items" { "all items →" } }
        }

        @let others = !quests.is_empty() || !newest.recipes.is_empty()
            || !newest.spells.is_empty() || !newest.patches.is_empty();
        @if others {
            .newest {
                @if !quests.is_empty() {
                    section {
                        h2 { "Recently added quests" }
                        ul {
                            @for q in quests {
                                li {
                                    a href=(quest_url(q)) { (q.name) }
                                    @if !q.zone.is_empty() { br; span.unknown { (q.zone) } }
                                }
                            }
                        }
                        p { a href="/quests" { "all quests →" } }
                    }
                }
                @if !newest.recipes.is_empty() {
                    section {
                        h2 { "Recently added recipes" }
                        ul {
                            @for (id, product, skill) in &newest.recipes {
                                li {
                                    a href={ "/recipe/" (enc(id)) } { (product) }
                                    br; span.unknown { (skill) }
                                }
                            }
                        }
                        p { a href="/skills" { "all tradeskills →" } }
                    }
                }
                @if !newest.spells.is_empty() {
                    section {
                        h2 { "Newest spells" }
                        ul {
                            @for (id, name, date) in &newest.spells {
                                li {
                                    a href=(spell_url(*id)) { (name) }
                                    br; span.unknown { "added " (date) }
                                }
                            }
                        }
                        p { a href="/spells" { "all spells →" } }
                    }
                }
                @if !newest.patches.is_empty() {
                    section {
                        h2 { "Latest patches" }
                        ul {
                            @for (date, added, changed) in &newest.patches {
                                li {
                                    a href=(format!("/patch/{}", enc(date))) { (date) }
                                    br; span.unknown {
                                        (added) " spells added, " (changed) " changed"
                                    }
                                }
                            }
                        }
                        p { a href="/patches" { "all patches →" } }
                    }
                }
            }
        }

        @if !zones.is_empty() {
            h2 { "Zones" }
            ul {
                @for z in zones.iter().take(20) {
                    li {
                        a href=(zone_url(&z.name)) { (z.name) }
                        " " span.unknown { "(" (zone_extent(z)) ")" }
                    }
                }
            }
            @if zones.len() > 20 {
                p { a href={ "/zones" } { "all " (zones.len()) " zones →" } }
            }
        }

        @if !skills.is_empty() {
            h2 { "Tradeskills" }
            ul {
                @for (name, n) in skills {
                    li {
                        a href=(skill_url(name)) { (name) }
                        " " span.unknown { "(" (fmt::count(*n as u64)) " recipes)" }
                    }
                }
            }
        }

        @if !people.is_empty() {
            h2 { "Who contributed" }
            .wrap {
                table {
                    thead { tr {
                        th { "Contributor" } th { "Since" } th { "Last update" } th { "By" }
                    } }
                    tbody {
                        @for c in people.iter().take(10) {
                            tr {
                                td { (c.contributor) }
                                td { (fmt::date(c.first_at)) }
                                td { (fmt::datetime(c.last_at)) }
                                td.unknown { (c.generator) }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn search(q: &str, hits: &[Hit]) -> Markup {
    html! {
        h1 { "Search" }
        p.sub { (hits.len()) " result" @if hits.len() != 1 { "s" } " for “" (q) "”" }

        @if hits.is_empty() {
            (empty("Nothing found by that name."))
        } @else {
            .wrap {
                table {
                    thead { tr { th { "Name" } th { "Kind" } th.num { "Seen" } } }
                    tbody {
                        @for h in hits {
                            tr {
                                td {
                                    @match h.kind.as_str() {
                                        "item" => a href=(item_url(&h.name)) { (h.name) },
                                        "creature" => a href=(npc_url(&h.name)) { (h.name) },
                                        "zone" => a href=(zone_url(&h.name)) { (h.name) },
                                        _ => (h.name),
                                    }
                                }
                                td { span.tag { (h.kind) } }
                                td.num { (fmt::count(h.weight.max(0) as u64)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The achievements an item counts toward, with the rest of each set.
fn item_achievement_block(item: &str, achs: &[ItemAchievement]) -> Markup {
    html! {
        @if !achs.is_empty() {
            h2 { "Achievements" }
            @for a in achs {
                @let collection = a.path.iter().any(|p| p == "Collections");
                p {
                    a href={ "/achievements?q=" (enc(&a.name)) } { (a.name) }
                    " " span.unknown {
                        "(" @if collection { "collection, " }
                        @if let Some(top) = a.path.first() { (top) ", " }
                        (a.points) " pts)"
                    }
                    @if !a.description.is_empty() { br; span.unknown { (a.description) } }
                }
                ul.achsteps {
                    @for st in &a.steps {
                        li {
                            @if st.eq_ignore_ascii_case(item) { b { (st) } }
                            @else if collection { a href=(item_url(st)) { (st) } }
                            @else { (st) }
                        }
                    }
                }
            }
        }
    }
}

pub fn item(p: &ItemPage, known: &[CatalogueEntry], hidden: Hidden, spots: &[NpcSpot],
    achs: &[ItemAchievement]) -> Markup {
    html! {
        h1 { (p.name) }
        @let tribute = eqdb_core::items::is_tribute(&p.name);
        p.sub {
            @if tribute {
                span.tag { "Tribute benefit" }
            }
            @if p.is_tool {
                " · " span.tag { "tool" }
                span.unknown { "returned after combining" }
            }
        }

        // One card, not two, for one item. An item somebody here photographed
        // shows that reading; one nobody has shows the catalogue's. Rendering
        // both put two tooltips of the same item on the page disagreeing
        // about nothing, and the reading is the one this site can vouch for.
        @let effects: &[(String, i64, String)] =
            known.first().map(|k| k.effects.as_slice()).unwrap_or(&[]);
        @if p.facts.is_empty() {
            // But every item the name stands for, because they are not one
            // item. The game reissues an item at a higher tier and keeps the
            // name: 3,516 names in the catalogue belong to two or more, and
            // showing only the lowest id presented the oldest one's stats as
            // the answer to a question about the newest.
            @if known.len() > 1 {
                // How many versions is a page rather than a wall. 91% of the
                // shared names have three or fewer, and the tail is quest
                // items: 82 different things are called "Tattered Note".
                @let most = 6;
                h2 { "Stats" }
                p.sub {
                    (known.len()) " different items share this name."
                    @if known.len() > most {
                        " Showing the first " (most) "."
                    }
                }
                @for k in known.iter().take(most) { (catalogue_version(k)) }
            } @else if let Some(k) = known.first() {
                (catalogue_block(k))
            }
        } @else {
            @for f in &p.facts { (item_facts_block(f, effects)) }
            @if known.len() > 1 {
                p.sub {
                    span.unknown {
                        (known.len()) " items share this name. The one above is the one seen here."
                    }
                }
            }
        }

        (item_achievement_block(&p.name, achs))

        @if !hidden.drops && !(tribute && p.sources.is_empty()) {
        h2 { "Dropped by" }
        @if p.sources.is_empty() {
            (empty("No drop of this item has been observed."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Creature" }
                        th { "Zones" }
                        th.num { "Times looted" }
                        th.num { "Items" }
                        th.num { "Kills on file" }
                        th.num { "Rate" }
                        th { "Last seen" }
                    } }
                    tbody {
                        @for s in &p.sources {
                            tr {
                                td { a href=(npc_url(&s.npc)) { (s.npc) } }
                                td {
                                    @for z in &s.zones {
                                        a.tag href=(zone_url(z)) { (z) }
                                    }
                                    @if s.zones.is_empty() { "" }
                                }
                                td.num { (fmt::count(s.looted)) }
                                td.num { (fmt::count(s.quantity)) }
                                td.num {
                                    @if s.kills == 0 { "" }
                                    @else { (fmt::count(s.kills)) }
                                }
                                td.num { span.floor { (fmt::drop_floor(s.looted, s.kills)) } }
                                td { (fmt::date(s.last_seen)) }
                            }
                        }
                    }
                }
            }
        }

        }

        @if !hidden.vendors && !(tribute && p.vendors.is_empty()) {
        h2 { "Sold by" }
        @if p.vendors.is_empty() {
            (empty("No merchant has been seen selling this."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Merchant" }
                        th { "Zone" } th.num { "Price" }
                        th.num { "Bought" } th.num { "Quoted" } th { "Last seen" }
                    } }
                    tbody {
                        @for v in &p.vendors {
                            tr {
                                td {
                                    (v.merchant)
                                    @if let Some(w) = npc_where(spots, &v.merchant, &v.zone, false) {
                                        br; (w)
                                    }
                                }
                                td {
                                    @if v.zone.is_empty() { span.unknown { "unrecorded" } }
                                    @else { a href=(zone_url(&v.zone)) { (v.zone) } }
                                }
                                td.num { span.coin { (fmt::copper(v.unit_copper)) } }
                                td.num { @if v.bought == 0 { "" }
                                         @else { (fmt::count(v.bought)) } }
                                td.num { @if v.quoted == 0 { "" }
                                         @else { (fmt::count(v.quoted)) } }
                                td { (fmt::date(v.last_bought)) }
                            }
                        }
                    }
                }
            }
        }

        }

        @if !hidden.recipes {
        h2 { "Made by" }
        @if p.made_by.is_empty() {
            (empty("No recipe on file produces this."))
        } @else {
            @for r in &p.made_by { (recipe_block(r, false)) }
        }

        h2 { "Used in" }
        @if p.used_in.is_empty() {
            (empty("No recipe on file takes this as an input."))
        } @else {
            @for r in &p.used_in { (recipe_block(r, true)) }
        }
        }

        @if !p.seen_made_by.is_empty() {
            h2 { "Seen being made" }
            @for r in &p.seen_made_by { (observed_block(r, false)) }
        }

        @if !p.seen_used_in.is_empty() {
            h2 { "Seen going into" }
            @for r in &p.seen_used_in { (observed_block(r, true)) }
        }

        @if !p.wanted_by.is_empty() {
            h2 { "Wanted for" }
            ul {
                @for q in &p.wanted_by {
                    li {
                        a href=(quest_url(q)) { (quests::split(&q.name).title) }
                        @if !q.giver.is_empty() { " " span.unknown { "(" (q.giver) ")" } }
                    }
                }
            }
        }

        @if let Some((spell, id, rank)) = &p.teaches {
            h2 { "Scribes" }
            p {
                @match id {
                    Some(id) => {
                        a href=(spell_url(*id)) { (spell) }
                        @if let Some(r) = rank {
                            " " span.unknown { "(rank " (r) ")" }
                        }
                    },
                    // The name says which spell, but no spell on file answers
                    // to it. Shown as text rather than dropped: an unmatched
                    // name is usually a transcription difference worth
                    // noticing, not an absence.
                    None => span.unknown { (spell) " (no spell found by that name)" },
                }
            }
        }

        @if !p.spells.is_empty() {
            h2 { "What it casts" }
            .wrap {
                table {
                    thead { tr { th { "How" } th { "Spell" } th { "Detail" } } }
                    tbody {
                        @for e in &p.spells {
                            tr {
                                td { span.tag { (e.kind) } }
                                td {
                                    @match e.spell_id {
                                        Some(id) => a href=(spell_url(id)) { (e.spell) },
                                        None => span.unknown { (e.spell) },
                                    }
                                    @if e.rank.is_some() {
                                        " " span.tag { "upgraded" }
                                    }
                                }
                                td { @if e.detail.is_empty() { "" }
                                     @else { (e.detail) } }
                            }
                        }
                    }
                }
            }
        }

        @if !p.turnins.is_empty() { (turnin_block(&p.turnins, TurnInBy::Item)) }

    }
}


/// One recipe, rendered as a block rather than a table row because its inputs
/// are a list and its caveats are prose.
fn recipe_block(r: &RecipeView, show_product: bool) -> Markup {
    html! {
        .card style="min-width:100%;margin-bottom:10px" {
            div {
                @if show_product {
                    a href=(item_url(&r.product)) { strong { (r.product) } }
                    " "
                }
                a.tag href=(skill_url(&r.skill)) { (r.skill) }
                @if let Some(t) = r.trivial { span.tag { "trivial " (t) } }
                @if let Some(y) = r.yields { @if y > 1 { span.tag { "yields " (y) } } }
                @for c in &r.containers { span.tag { (c) } }
                @if r.contributors > 1 {
                    span.tag { (r.contributors) " contributors" }
                }
            }
            @if !r.has_components {
                p.unknown style="margin:8px 0 0" {
                    "Components for this recipe are not recorded yet."
                }
            } @else if r.components.is_empty() {
                p.unknown style="margin:8px 0 0" { "Recorded as taking no inputs." }
            } @else {
                ul style="margin:8px 0 0" {
                    @for c in &r.components {
                        li {
                            (c.qty) " × "
                            a href=(item_url(&c.item)) { (c.item) }
                            @if c.vendor { " " span.tag { "vendor" } }
                        }
                    }
                }
            }
            @for n in &r.notes {
                p.unknown style="margin:6px 0 0" { (n) }
            }
        }
    }
}

/// One item a creature drops.
///
/// It used to expand into the grades it was seen at — five grades of one
/// sword being one sword, and listing them flat buried everything else the
/// creature dropped under repetitions of a name. EverQuest does not grade
/// items, so there is one row and nothing to expand.
fn creature_drop_row(d: &eqdb_core::store::CreatureDrop, kills: u64) -> Markup {
    html! {
        .loot-row {
            span { a href=(item_url(&d.item)) { (d.item) } }
            span.num { (fmt::count(d.looted)) }
            span.num { (fmt::count(d.quantity)) }
            span { span.floor { (fmt::drop_floor(d.looted, kills)) } }
        }
    }
}

/// The item's tooltip, redrawn in the site's own style.
///
/// Recognisably the client's window — title bar, name, two columns of numbers
/// — without pretending to be a screenshot of one. Everything else on an item
/// page came out of a log; this came from somebody looking at the game, and
/// the block below it says so.
/// Wrap a spell's name inside the client's own sentence with a link to it.
///
/// The reading says "Effect: Wurmslayer's Guard (Worn)" and the catalogue
/// says that effect is spell 47969. Rather than print the sentence and then
/// repeat the name underneath as a link — which was two of the same thing,
/// one of them hoverable — the name is linked where it already sits.
///
/// Matched on the longest spell name that occurs in the line, so "Illusion:
/// Greater Jann" wins over a shorter name that happens to be inside it. A
/// line naming no known spell is printed unchanged.
/// Link the first thing in a sentence that the site has a page for.
///
/// Achievement components are prose the client wrote — "Get maximum faction
/// with New Sebilisian Expedition", "bypassed using a Race Unlock Token" —
/// with no field saying which faction or which item. The names are in the
/// text and nowhere else, so they are found in the text.
///
/// Longest match wins, as in `link_effect` and for the same reason: a
/// faction called "Guards" and one called "Guards of Qeynos" both occur in
/// the second, and linking the shorter one sends the reader somewhere real
/// but wrong.
///
/// `candidates` is only what the reader can actually reach — a section that
/// is held back contributes nothing, so this never renders a link into a 404.
/// Where `name` occurs in `text` as whole words, not inside a longer word.
fn find_words(text: &str, name: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = text[from..].find(name) {
        let at = from + i;
        let end = at + name.len();
        let before = text[..at].chars().next_back().map_or(true, |c| !c.is_alphanumeric());
        let after = text[end..].chars().next().map_or(true, |c| !c.is_alphanumeric());
        if before && after {
            return Some(at);
        }
        from = at + name.len().max(1);
        if from >= text.len() {
            break;
        }
    }
    None
}

fn link_named(text: &str, candidates: &[(String, String)]) -> Markup {
    // An item is linked only when it is the whole line: a collection's
    // steps are each one item's full name, and "Snapped Charcoal" is not
    // Charcoal. Achievements, quests and factions can sit inside a line.
    let hit = candidates
        .iter()
        .filter(|(name, url)| {
            !name.is_empty()
                && if url.starts_with("/item/") {
                    text.trim().eq_ignore_ascii_case(name)
                } else {
                    find_words(text, name).is_some()
                }
        })
        .max_by_key(|(name, _)| name.len());
    match hit {
        Some((name, url)) if url.starts_with("/item/") => {
            let t = text.trim();
            html! { a href=(url) { (t) } }
        }
        Some((name, url)) => {
            let at = find_words(text, name).unwrap_or(0);
            html! {
                (text[..at])
                a href=(url) { (name) }
                (text[at + name.len()..])
            }
        }
        None => html! { (text) },
    }
}

fn link_effect(text: &str, known: &[(String, i64, String)]) -> Markup {
    let hit = known
        .iter()
        .filter(|(_, _, spell)| !spell.is_empty() && text.contains(spell.as_str()))
        .max_by_key(|(_, _, spell)| spell.len());
    match hit {
        Some((_, id, spell)) => {
            let at = text.find(spell.as_str()).unwrap_or(0);
            html! {
                (text[..at])
                a href=(spell_url(*id as u32)) { (spell) }
                (text[at + spell.len()..])
            }
        }
        None => html! { (text) },
    }
}

fn item_facts_block(
    f: &eqdb_core::store::ItemFactsView,
    known: &[(String, i64, String)],
) -> Markup {
    html! {

        .tt {
            .tt-title { (f.item) }
            .tt-body {
                .tt-name { (f.item) }
                @if !f.flags.is_empty() { .tt-sub { (f.flags.join(", ")) } }
                @if !f.classes.is_empty() { .tt-sub { "Class: " (f.classes.join(" ")) } }
                @if !f.races.is_empty() { .tt-sub { "Race: " (f.races.join(" ")) } }
                @if !f.slot.is_empty() { .tt-sub { (f.slot) } }

                @if f.base_dmg.is_some() || !f.stats.is_empty() || f.weight.is_some() {
                    hr.tt-rule;
                    .tt-grid {
                        @if !f.size.is_empty() {
                            span.l { "Size:" } span.v { (f.size) }
                        }
                        @if let Some(d) = f.base_dmg {
                            span.l { "Base Dmg:" }
                            span.v { span.tt-num data-kind="dmg" data-base=(d) { (d) } }
                        }
                        @if let Some(w) = f.weight {
                            span.l { "Weight:" } span.v { (w) }
                        }
                        @if let Some(dl) = f.delay {
                            span.l { "Delay:" } span.v { (dl) }
                        }
                        @if !f.skill.is_empty() {
                            span.l { "Skill:" } span.v { (f.skill) }
                        }
                        @if let Some(db) = f.dmg_bon {
                            span.l { "Dmg Bon:" } span.v { (db) }
                        }
                        @if let (Some(d), Some(dl)) = (f.base_dmg, f.delay) {
                            @if dl > 0 {
                                span.l {} span.v {}
                                span.l { "Ratio:" }
                                span.v {
                                    span.tt-num data-kind="ratio" data-base=(d) data-delay=(dl) {
                                        (format!("{:.3}", d as f64 / dl as f64))
                                    }
                                }
                            }
                        }
                    }
                }

                @if !f.stats.is_empty() {
                    hr.tt-rule;
                    .tt-grid {
                        @for (name, value, heroic) in &f.stats {
                            span.l { (name) ":" }
                            span.v {
                                // Backstab damage does not scale at all.
                                // The +1 rapier could not tell a stat from a
                                // damage figure — both predict 5 from 5 — but
                                // the Shimmering Ruby Stiletto settles it:
                                // 10 at base and 10 at +3, where the damage
                                // rule would give 13 and the stat rule 13.
                                // Weight reduction and container capacity are
                                // left alone for the same reason: nothing has
                                // shown them moving with a grade.
                                @let fixed = { let l = name.to_lowercase();
                                    l.contains("backstab") || l.contains("capacity")
                                    || l.contains("weight") };
                                @let kind = if fixed { "fixed" } else { "stat" };
                                span.tt-num data-kind=(kind) data-base=(value) { (value) }
                                // EverQuest's second number on the same line.
                                // Shown beside the base rather than added to
                                // it: the client keeps them apart because
                                // they cap and stack differently, and summing
                                // them here would invent a figure the tooltip
                                // never showed.
                                @if let Some(h) = heroic {
                                    " " span.heroic title="heroic" { "+" (h) }
                                }
                            }
                        }
                    }
                }

                @if !f.augments.is_empty() {
                    hr.tt-rule;
                    .tt-sub style="color:var(--faint)" { "Slotted when photographed:" }
                    @for a in &f.augments {
                        .tt-sub {
                            (a.slot) " Exaltation: "
                            @if a.known {
                                a.tt-eff href=(item_url(&a.item)) { (a.item) }
                            } @else {
                                span.tt-eff { (a.item) }
                            }
                        }
                    }
                }

                @if !f.effects.is_empty() {
                    hr.tt-rule;
                    @for e in &f.effects {
                        div.tt-eff {
                            (link_effect(&e.text, known))
                            @if let Some(src) = &e.from {
                                span.unknown { " (from " (src) ")" }
                            }
                        }
                    }
                }

                @if let Some(v) = f.value_copper {
                    hr.tt-rule;
                    .tt-sub {
                        "Value: "
                        @if v == 0 { "absolutely nothing" } @else { (fmt::copper(v)) }
                    }
                }
            }
        }

        @if !f.lore.is_empty() {
            h3 style="font-size:15px;color:var(--dim);margin:16px 0 6px" { "Lore" }
            blockquote style="margin:0;padding:10px 14px;border-left:3px solid var(--line);background:var(--panel-2);border-radius:0 4px 4px 0;font-style:italic;max-width:min(460px,100%)" {
                (f.lore)
            }
        }

        // The transcribed window text is not printed. It was the same
        // sentences the card above already lays out as fields, quoted back
        // underneath. It is still on the row: an item whose window says
        // something the fields cannot hold is the reason to bring it back,
        // and the text is there when that turns up.

        // The reading's own provenance — which screenshot, which server,
        // whether "Unmodified" was ticked, and the damage-over-delay check —
        // is on the row and is deliberately not printed. It was several
        // paragraphs under every item and buried the numbers somebody came
        // for. `item_facts` still holds all of it.
    }
}

/// A recipe reconstructed from combines.
///
/// Rendered unlike a book recipe on purpose. A book states the recipe; this
/// reports what went in across however many combines the client described,
/// and the difference between `combines` and `costed` is how much of that is
/// actually attested. A fractional quantity is left fractional: it is the
/// footprint of partial observation, and rounding it would state a recipe
/// nobody has established.
fn observed_block(r: &eqdb_core::store::ObservedView, show_product: bool) -> Markup {
    html! {
        .card style="min-width:100%;margin-bottom:10px" {
            div {
                @if show_product {
                    a href=(item_url(&r.product)) { strong { (r.product) } }
                    " "
                }
                @if !r.skill.is_empty() {
                    a.tag href=(skill_url(&r.skill)) { (r.skill) }
                }
                span.tag { (fmt::count(r.combines)) " combines" }
                @if r.successes + r.failures > 0 {
                    span.tag {
                        (fmt::count(r.successes)) " made · " (fmt::count(r.failures)) " failed"
                    }
                }
                @if r.basis == "recipe" { span.tag { "from the recipe book" } }
                @if r.contributors > 1 { span.tag { (r.contributors) " contributors" } }
            }

            @if r.components.is_empty() {
                p.unknown style="margin:8px 0 0" { "Nothing was seen going in." }
            } @else {
                ul style="margin:8px 0 0" {
                    @for c in &r.components {
                        li {
                            (quantity(c.per_combine)) " × "
                            a href=(item_url(&c.item)) { (c.item) }
                        }
                    }
                }
            }


            @if !r.unpriced.is_empty() {
                p.unknown style="margin:6px 0 0" {
                    "Never bought, so never priced: "
                    @for (i, u) in r.unpriced.iter().enumerate() {
                        @if i > 0 { ", " }
                        a href=(item_url(u)) { (u) }
                    }
                }
            }
        }
    }
}

/// A per-combine count: whole where the observations agreed, two decimals
/// where they did not.
fn quantity(n: f64) -> String {
    if (n - n.round()).abs() < 0.001 {
        format!("{:.0}", n)
    } else {
        format!("{n:.2}")
    }
}

/// The quest steps a creature counts for or is named by.
fn creature_quests(steps: &[NpcQuestStep], quests: &[QuestView]) -> Markup {
    html! {
        @if !steps.is_empty() {
            h2 { "Quests" }
            ul {
                @for st in steps {
                    @let v = quests.iter().find(|v| v.name.eq_ignore_ascii_case(&st.quest));
                    li {
                        @if let Some(v) = v { a href=(quest_url(v)) { (st.quest) } } @else { (st.quest) }
                        ", step " (st.step)
                        @if let Some(t) = v.and_then(|v| v.steps.get(st.step as usize - 1)) {
                            ": " (t)
                        }
                        @if st.role == "kill" {
                            " " span.unknown { "(counts for this step, " (st.kills) " killed)" }
                        }
                    }
                }
            }
        }
    }
}

/// "Level 127–128 (127 ×39, 128 ×79)", per zone when it spawns in several:
/// the levels the game sent for it, which is what con would say.
/// The game's spawn levels per zone, each zone named and linked. With
/// `with_level` false (the page already gives a level from /con) only the
/// zones are listed.
fn npc_level_line(levels: &[eqdb_core::store::NpcLevel], with_level: bool) -> Markup {
    let mut zones: Vec<&str> = levels.iter().map(|l| l.zone_short.as_str()).collect();
    zones.dedup();
    let name = |z: &str| -> String {
        levels.iter().find(|l| l.zone_short == z && !l.zone.is_empty())
            .map(|l| l.zone.clone()).unwrap_or_else(|| z.to_string())
    };
    html! {
        @if !with_level && !zones.is_empty() {
            p.sub {
                "Found in "
                @for (i, z) in zones.iter().enumerate() {
                    @if i > 0 { ", " }
                    @let n = name(z);
                    a href=(zone_url(&n)) { (n) }
                }
            }
        }
        @if with_level {
            @for z in &zones {
                @let mine: Vec<eqdb_core::store::NpcLevel> =
                    levels.iter().filter(|l| l.zone_short == *z).cloned().collect();
                @if let Some(r) = eqdb_core::store::level_range(&mine) {
                    p.sub {
                        "Level " (r)
                        @let n = name(z);
                        " in " a href=(zone_url(&n)) { (n) }
                        @if mine.len() > 1 {
                            " " span.unknown {
                                "("
                                @for (i, l) in mine.iter().enumerate() {
                                    @if i > 0 { ", " }
                                    (l.level) " ×" (l.seen)
                                }
                                " spawns seen)"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A page for a creature or NPC known only because a quest names it.
pub fn creature_stub(name: &str, steps: &[NpcQuestStep], quests: &[QuestView],
    levels: &[eqdb_core::store::NpcLevel]) -> Markup {
    html! {
        h1 { (name) }
        (npc_level_line(levels, true))
        (creature_quests(steps, quests))
    }
}

pub fn creature(p: &CreaturePage, steps: &[NpcQuestStep], quests: &[QuestView],
    levels: &[eqdb_core::store::NpcLevel]) -> Markup {
    // One heading per zone with its spawn points behind it. Five separate
    // "Befallen" entries is what the rows literally say and reads as a
    // stutter; the zone is the fact worth repeating once.
    let mut spots: Vec<(&str, Vec<&eqdb_core::store::CreatureSpot>)> = Vec::new();
    for s in &p.spots {
        match spots.last_mut() {
            Some((z, group)) if *z == s.zone => group.push(s),
            _ => spots.push((&s.zone, vec![s])),
        }
    }
    html! {
        h1 {
            (p.name)
            @if p.considered.as_ref().is_some_and(|c| c.rare) {
                " " span.tag style="border-color:var(--gold);color:var(--gold)" { "rare" }
            }
        }
        p.sub {
            @if let Some(c) = &p.considered {
                @if !c.levels.is_empty() {
                    "Level "
                    @for (i, l) in c.levels.iter().enumerate() {
                        @if i > 0 { span.unknown { " / " } }
                        (l.level)
                        @if c.levels.len() > 1 { span.unknown { " ×" (l.times) } }
                    }
                    " · "
                }
            }
        }
        (npc_level_line(levels, p.considered.as_ref().is_none_or(|c| c.levels.is_empty())))

        @if !spots.is_empty() {
            p.sub.spots {
                "Seen standing in "
                @for (i, (zone, points)) in spots.iter().enumerate() {
                    @if i > 0 { "; " }
                    a href=(zone_url(zone)) {
                        (zone)
                    }
                    " at "
                    @for (j, s) in points.iter().enumerate() {
                        @if j > 0 { " · " }
                        span.loc { "/loc " (eqdb_core::store::loc_text(s.x, s.y, s.z)) }
                    }
                }
                @if p.spots.len() > spots.len() {
                    ". One /loc per spawn point."
                }
            }
        }

        @if !p.faction.is_empty() { (faction_block(&p.faction, true)) }
        @if !p.turnins.is_empty() { (turnin_block(&p.turnins, TurnInBy::Npc)) }

        (creature_quests(steps, quests))

        h2 { "Where it was met" }
        @if p.places.is_empty() {
            (empty("No location recorded for this creature yet."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Place" }
                        th.num { "Kills" }
                        th.num { "Killed you" }
                        th.num { "Health" }
                        th.num { "Biggest hit" }
                        th { "Last seen" }
                    } }
                    tbody {
                        @for c in &p.places {
                            tr {
                                td { a href=(zone_url(&c.zone)) {
                                    (fmt::place(&c.zone, &c.mode, c.difficulty)) } }
                                td.num { (fmt::count(c.kills)) }
                                td.num { (fmt::count(c.deaths_to_it)) }
                                td.num {
                                    @if c.health_samples == 0 { "" }
                                    @else {
                                        (fmt::count(c.health_min)) "–" (fmt::count(c.health_max))
                                        @if let Some(m) = c.health_median {
                                            " " span.unknown { "(median " (fmt::count(m)) ")" }
                                        } @else {
                                            ""
                                        }
                                    }
                                }
                                td.num { @if c.max_hit == 0 { "" }
                                         @else { (fmt::count(c.max_hit)) } }
                                td { (fmt::date(c.last_seen)) }
                            }
                        }
                    }
                }
            }
        }

        h2 { "What it drops" }
        @if p.difficulties.len() > 1 {
            .cards style="gap:8px;margin:10px 0 14px" {
                @let all = if p.difficulty.is_none() { "tag active" } else { "tag" };
                a.(all) href=(npc_url(&p.name)) style="padding:6px 12px" {
                    "All tiers"
                }
                @for d in &p.difficulties {
                    @let on = p.difficulty == Some(*d);
                    @let cls = if on { "tag active" } else { "tag" };
                    a.(cls) href={ (npc_url(&p.name)) "?d=" (d) }
                      style="padding:6px 12px" { "d" (d) }
                }
            }
        }

        @if p.drops.is_empty() {
            @if p.difficulty.is_some() {
                (empty("Nothing looted from this creature at that difficulty."))
            } @else {
                (empty("Nothing has been looted from this creature."))
            }
        } @else {
            .loot-head {
                span { "Item" }
                span.num { "Times looted" }
                span.num { "Items" }
                span { "Rate" }
            }
            @for d in &p.drops { (creature_drop_row(d, p.kills)) }
        }

        h2 { "How it fights" }
        @if p.melee.is_empty() {
            (empty("No melee has been recorded against this creature."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Against" } th.num { "Level" } th { "Stance" }
                        th.num { "Swings" } th.num { "Hits" } th.num { "Landed" }
                        th.num { "Damage" } th.num { "Biggest hit" }
                    } }
                    tbody {
                        @for m in &p.melee {
                            tr {
                                td { (m.character) }
                                td.num { (m.level) }
                                td { (m.stance) }
                                td.num { (fmt::count(m.swings)) }
                                td.num { (fmt::count(m.hits)) }
                                td.num {
                                    @if m.swings == 0 { "" }
                                    @else { (format!("{:.0}%", m.hits as f64 / m.swings as f64 * 100.0)) }
                                }
                                td.num { (fmt::count(m.damage)) }
                                td.num { (fmt::count(m.max_hit)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// How a mode and tier reads on its own.
fn tier_label(mode: &str, difficulty: u8) -> String {
    match mode {
        "open" => "open world".to_string(),
        m if difficulty > 0 => format!("{m} d{difficulty}"),
        m => m.to_string(),
    }
}

/// One creature in a zone, expanding to the difficulties it was met at.
///
/// A zone played at three tiers used to list the same ghoul knight three
/// times, so the column could not be read as "how many creatures are here".
/// The creature is the row now, and the tiers hang under it.
fn zone_creature_row(c: &eqdb_core::store::ZoneCreature) -> Markup {
    let health = |lo: u64, hi: u64| -> Markup {
        html! {
            @if hi == 0 { "" }
            @else { (fmt::count(lo)) "–" (fmt::count(hi)) }
        }
    };
    html! {
        @if c.tiers.len() <= 1 {
            .loot-row.zone-creatures {
                span { a href=(npc_url(&c.name)) { (c.name) } }
                span {
                    @match c.tiers.first() {
                        Some(t) if t.mode == "open" => span.unknown { "open world" },
                        Some(t) => span.tag { (tier_label(&t.mode, t.difficulty)) },
                        None => "",
                    }
                }
            }
        } @else {
            details.loot {
                summary.zone-creatures {
                    span { a href=(npc_url(&c.name)) { (c.name) } }
                    span.from { (c.tiers.len()) " difficulties" }
                }
                .loot-sources {
                    @for t in &c.tiers {
                        .loot-source.zone-creatures {
                            span { span.tag { (tier_label(&t.mode, t.difficulty)) } }
                            span.unknown {
                                (health(t.health_min, t.health_max))
                                @if t.max_hit > 0 { " · hits " (fmt::count(t.max_hit)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Hide the notice once somebody has read it, and remember that.
///
/// `localStorage` rather than a cookie: nothing here needs to reach the
/// server, and a dismissal is a fact about this browser rather than about the
/// data. Placed immediately after the banner so it runs before the rest of
/// the page paints, which keeps a dismissed notice from flashing on every
/// navigation.
///
/// With no script the notice simply stays. That is the right way for this one
/// to fail: it is a warning about the data being partial, and a warning that
/// quietly disappears when something breaks is worse than one that overstays.
/// Every script the site inlines, for the content security policy.
///
/// The policy names each one by hash, which is only possible because they are
/// all constants fixed at build time and none of them is a `<script src=>` or
/// an `onclick=`. Kept beside them so adding a script and forgetting the
/// policy is one edit rather than two files apart — a missed one does not
/// break a build, it silently stops running in a browser.
///
/// One of these does not currently render: the map needs an SVG in
/// `assets/maps`, which is eqldb's. It is named anyway. A policy that permits
/// a script the site does not send costs nothing; one that omits a script it
/// does send is a page that quietly stops working.
pub const INLINE_SCRIPTS: &[&str] =
    &[NOTICE_JS, HOVER_JS, COPY_JS, MAP_JS, LAYER_JS, crate::cal::LOCALTIME_JS];

const NOTICE_JS: &str = r#"
(function () {
  var el = document.getElementById('notice');
  if (!el) return;
  try {
    if (localStorage.getItem('eqdb-notice') === 'read') { el.hidden = true; return; }
  } catch (e) { /* private mode: show it, which is the safe direction */ }
  var b = el.querySelector('button');
  if (b) b.onclick = function () {
    el.hidden = true;
    try { localStorage.setItem('eqdb-notice', 'read'); } catch (e) {}
  };
})();
"#;

/// Hover a spell or item link, see the spell or item.
///
/// The thing that makes a database feel like a reference rather than a set of
/// pages: you never have to leave the one you are reading.
///
/// It used to build the cards too — four builders reading a JSON shape by
/// hand and concatenating strings, which was a second renderer for markup the
/// server already knew how to produce. `/api/card/{kind}/{key}` answers with
/// the fragment now, from the same maud that renders the page, so there is
/// one layout and one look rather than two that drift.
///
/// It had also been dead since the game left the URLs: the patterns matched
/// `/g/<game>/spell/123` and every link on the site had become `/spell/123`,
/// so nothing ever hovered.
///
/// Deliberately narrow about when it runs. Only where the device actually
/// hovers — a phone reports every tap as a hover and would fire this on the
/// way to following the link. Only after a moment, so crossing a list of
/// sixty links does not fetch sixty spells. Each key is fetched once, misses
/// included. With no script the links are links, which is what they were
/// before this existed.
const HOVER_JS: &str = r#"
(function () {
  if (!window.matchMedia || !matchMedia('(hover: hover)').matches) return;
  if (!window.fetch) return;

  // The kinds that have a card, keyed by the shape of their own page's
  // address. The captured group is the key `/api/card` takes, which is the
  // page's own slug, already encoded in the href, so it is passed through as
  // it stands rather than encoded twice. Encoding it again turns an
  // apostrophe into %2527 and fetches nothing.
  var KINDS = [
    ['spell', /^\/spell\/(\d+)$/],
    ['item',  /^\/item\/(.+)$/],
    ['aa',    /^\/aa\/([^\/?#]+)(\?[^#]*)?$/]
  ];

  var cache = new Map();
  var box = null, timer = null, token = 0, anchor = null;

  function hide() {
    clearTimeout(timer);
    token++;
    anchor = null;
    if (box) { box.hidden = true; box.innerHTML = ''; }
  }

  function place(a) {
    var r = a.getBoundingClientRect();
    var sx = window.pageXOffset, sy = window.pageYOffset;
    box.hidden = false;
    var w = box.offsetWidth, h = box.offsetHeight;
    // Below and left-aligned by default; flipped when that would run off.
    var x = r.left + sx;
    var y = r.bottom + sy + 6;
    if (x + w > sx + document.documentElement.clientWidth - 8) {
      x = sx + document.documentElement.clientWidth - w - 8;
    }
    if (r.bottom + h + 12 > document.documentElement.clientHeight) {
      y = r.top + sy - h - 6;
    }
    box.style.left = Math.max(sx + 4, x) + 'px';
    box.style.top = Math.max(sy + 4, y) + 'px';
  }

  function show(a, url, key) {
    var mine = ++token;
    function draw(html) {
      if (mine !== token || anchor !== a) return;
      // An empty fragment is a card with nothing to say: a 404, a locked
      // section, or an item nobody has stats for. Drawing an empty box would
      // read as "still loading", so nothing is drawn at all.
      if (!html) return;
      if (!box) {
        box = document.createElement('div');
        box.className = 'tt-float';
        box.hidden = true;
        document.body.appendChild(box);
      }
      // The server's own markup, from the same maud that renders the page.
      box.innerHTML = html;
      place(a);
    }
    if (cache.has(key)) { draw(cache.get(key)); return; }
    fetch(url)
      .then(function (r) { return r.ok ? r.text() : ''; })
      .then(function (html) {
        // A miss is cached too. Hovering back and forth across a link the
        // site has no card for should ask once, not once per pass.
        cache.set(key, html);
        draw(html);
      })
      .catch(function () { /* a tooltip that cannot load is not an error */ });
  }

  function enter(e) {
    var a = e.target.closest ? e.target.closest('a[href]') : null;
    if (!a) return;
    var href = a.getAttribute('href') || '';
    var url = null, key = null;
    for (var i = 0; i < KINDS.length; i++) {
      var m = KINDS[i][1].exec(href);
      if (m) {
        key = KINDS[i][0] + ':' + m[1] + (m[2] || '');
        url = '/api/card/' + KINDS[i][0] + '/' + m[1] + (m[2] || '');
        break;
      }
    }
    if (!url) return;
    anchor = a;
    clearTimeout(timer);
    timer = setTimeout(function () { show(a, url, key); }, 120);
  }

  document.addEventListener('mouseover', enter);
  document.addEventListener('focusin', enter);
  document.addEventListener('mouseout', function (e) {
    var a = e.target.closest ? e.target.closest('a[href]') : null;
    if (a && a === anchor) hide();
  });
  document.addEventListener('focusout', hide);
  document.addEventListener('keydown', function (e) { if (e.key === 'Escape') hide(); });
  window.addEventListener('scroll', hide, { passive: true });
})();
"#;

/// Click the command, get the command.
///
/// Somebody reading an AA page wants that text in a hotkey, and selecting a
/// short string with a mouse is fiddly enough that most people mistype it
/// instead. Falls back to doing nothing where the clipboard is unavailable —
/// the text is on the page either way and can still be selected by hand.
const COPY_JS: &str = r#"
(function () {
  document.addEventListener('click', function (e) {
    var el = e.target.closest ? e.target.closest('[data-copy]') : null;
    if (!el || !navigator.clipboard) return;
    navigator.clipboard.writeText(el.getAttribute('data-copy')).then(function () {
      var was = el.getAttribute('data-said') || el.textContent;
      el.setAttribute('data-said', was);
      el.textContent = 'copied';
      setTimeout(function () { el.textContent = was; }, 900);
    }, function () { /* denied: the text is still on the page */ });
  });
})();
"#;

const MAP_JS: &str = r#"
(function () {
  var fig = document.querySelector('.zonemap');
  if (!fig) return;
  var svg = fig.querySelector('svg');
  if (!svg || !svg.getAttribute('viewBox')) return;

  var home = svg.getAttribute('viewBox').trim().split(/\s+/).map(Number);
  var vb = home.slice();
  // --zs: how far out the view is, so labels drawn in map units can stay
  // one size on screen (see task_map).
  var apply = function () {
    svg.setAttribute('viewBox', vb.join(' '));
    svg.style.setProperty('--zs', vb[2] / home[2]);
    fig.classList.toggle('near', vb[2] / home[2] < 0.3);
  };

  // Screen point -> map point, using the viewBox in force right now.
  var at = function (e) {
    var r = svg.getBoundingClientRect();
    return [vb[0] + (e.clientX - r.left) / r.width * vb[2],
            vb[1] + (e.clientY - r.top) / r.height * vb[3]];
  };

  // Scale about a fixed map point, so the thing under the cursor stays under
  // it. Bounded: 4x out is enough to see a zone's neighbours in the padding,
  // and 200x in is past the point where the source geometry has any more to
  // give -- coordinates were rounded to whole map units on export.
  var zoom = function (f, cx, cy) {
    var w = vb[2] * f;
    if (w > home[2] * 4 || w < home[2] / 200) return;
    vb[0] = cx - (cx - vb[0]) * f;
    vb[1] = cy - (cy - vb[1]) * f;
    vb[2] = w;
    vb[3] = vb[3] * f;
    apply();
  };

  svg.addEventListener('wheel', function (e) {
    e.preventDefault();
    var p = at(e);
    zoom(e.deltaY > 0 ? 1.2 : 1 / 1.2, p[0], p[1]);
  }, { passive: false });

  // Drag to pan. `moved` exists so that a drag which happens to start on a
  // marker does not also follow its link on release -- otherwise panning
  // across a crowded city navigates away mid-gesture.
  var from = null, moved = 0;
  svg.addEventListener('pointerdown', function (e) {
    if (e.button !== 0) return;
    from = at(e); moved = 0;
    svg.setPointerCapture(e.pointerId);
    fig.classList.add('grabbing');
  });
  svg.addEventListener('pointermove', function (e) {
    if (!from) return;
    var p = at(e);
    moved += Math.abs(p[0] - from[0]) + Math.abs(p[1] - from[1]);
    vb[0] -= p[0] - from[0];
    vb[1] -= p[1] - from[1];
    apply();
  });
  var release = function (e) {
    if (!from) return;
    from = null;
    fig.classList.remove('grabbing');
    if (moved > vb[2] / 100) {
      svg.addEventListener('click', function once(c) {
        c.preventDefault(); c.stopPropagation();
        svg.removeEventListener('click', once, true);
      }, true);
    }
  };
  svg.addEventListener('pointerup', release);
  svg.addEventListener('pointercancel', release);

  var bar = fig.parentNode.querySelector('.mapctl');
  if (!bar) return;
  bar.querySelector('[data-in]').onclick = function () {
    zoom(1 / 1.5, vb[0] + vb[2] / 2, vb[1] + vb[3] / 2);
  };
  bar.querySelector('[data-out]').onclick = function () {
    zoom(1.5, vb[0] + vb[2] / 2, vb[1] + vb[3] / 2);
  };
  bar.querySelector('[data-reset]').onclick = function () {
    vb = home.slice(); apply();
  };

  // One checkbox per elevation the exporter kept. Built from the SVG rather
  // than passed in, so a zone with 30 layers and one with 3 need no different
  // handling anywhere.
  var paths = svg.querySelectorAll('path[data-layer]');
  if (paths.length < 2) return;
  var box = bar.querySelector('.maplayers');
  var seen = {};
  paths.forEach(function (p) { seen[p.getAttribute('data-layer')] = p; });
  var keys = Object.keys(seen).sort(function (a, b) { return a - b; });
  keys.forEach(function (k) {
    var lab = document.createElement('label');
    var cb = document.createElement('input');
    cb.type = 'checkbox'; cb.checked = true;
    cb.onchange = function () {
      seen[k].style.display = cb.checked ? '' : 'none';
    };
    lab.appendChild(cb);
    lab.appendChild(document.createTextNode(seen[k].getAttribute('data-z')));
    box.appendChild(lab);
  });
  box.hidden = false;
})();
"#;

/// How big a marker should be, in the map's own units.
///
/// The SVG's viewBox is in EQ map coordinates, so a fixed radius would be a
/// speck in Nektulos Forest and cover a room in Befallen. Scaling to the
/// figure keeps a marker the same size *on screen* whatever the zone
/// measures, which is the thing that actually has to stay readable.
fn marker_radius(view_box: &str) -> f64 {
    let span = view_box
        .split_whitespace()
        .skip(2)
        .filter_map(|n| n.parse::<f64>().ok())
        .fold(0.0_f64, f64::max);
    // 1/110th of the long edge lands around 6px on an 800px figure. Floored
    // so a tiny indoor zone still gets something clickable.
    (span / 110.0).max(4.0)
}

fn view_box_of(svg: &str) -> Option<&str> {
    let rest = svg.split_once("viewBox=\"")?.1;
    rest.split_once('"').map(|(v, _)| v)
}

/// Where to draw each map label so none overlaps another or leaves the map:
/// beside its marker on the right, else the left, else below, else above;
/// the first that fits, in the order given. A label that fits nowhere goes on
/// the right anyway. Map units, with the font at `r * 1.5` as drawn at full
/// view; zoomed in, the text shrinks and only gets further apart.
fn place_labels(labels: &[(f64, f64, String)], r: f64, view_box: Option<&str>)
    -> Vec<(f64, f64, &'static str, String)> {
    let fs = r * 1.5;
    let vb: Vec<f64> = view_box.unwrap_or("").split_whitespace()
        .filter_map(|n| n.parse().ok()).collect();
    let inside = |b: &(f64, f64, f64, f64)| vb.len() < 4
        || (b.0 >= vb[0] && b.1 >= vb[1] && b.2 <= vb[0] + vb[2] && b.3 <= vb[1] + vb[3]);
    // The markers themselves are taken space too.
    let mut placed: Vec<(f64, f64, f64, f64)> = labels.iter()
        .map(|(x, y, _)| (x - r, y - r, x + r, y + r)).collect();
    let mut out = Vec::new();
    for (x, y, t) in labels {
        let t = t.strip_prefix("The ").unwrap_or(t).to_string();
        let w = t.chars().count() as f64 * fs * 0.58;
        let gap = r * 1.4;
        // (text x, baseline y, anchor, box)
        let tries = [
            (x + gap, y + fs * 0.35, "start", (x + gap, y - fs * 0.65, x + gap + w, y + fs * 0.45)),
            (x - gap, y + fs * 0.35, "end", (x - gap - w, y - fs * 0.65, x - gap, y + fs * 0.45)),
            (*x, y + gap + fs, "middle", (x - w / 2.0, y + gap, x + w / 2.0, y + gap + fs * 1.1)),
            (*x, y - gap, "middle", (x - w / 2.0, y - gap - fs, x + w / 2.0, y - gap + fs * 0.1)),
        ];
        let clear = |b: &(f64, f64, f64, f64)| inside(b) && !placed.iter()
            .any(|p| b.0 < p.2 && p.0 < b.2 && b.1 < p.3 && p.1 < b.3);
        let pick = tries.iter().find(|c| clear(&c.3))
            .or_else(|| tries.iter().find(|c| inside(&c.3)))
            .unwrap_or(&tries[0]);
        placed.push(pick.3);
        out.push((pick.0, pick.1, pick.2, t));
    }
    out
}

/// The zone's map with its markers laid over it.
///
/// The SVG arrives from eqmaps with a viewBox already in EQ map coordinates,
/// which is the whole reason this is a handful of lines rather than a
/// projection: a marker at map (x, y) is drawn at (x, y) and nothing else has
/// to agree about anything. EQ map space is already screen space — x
/// east-positive rightward, y south-positive downward — so nothing is flipped
/// on the way in. Negating y here, on the reflex that SVG y grows downward,
/// stands the zone on its head.
///
/// Markers are injected before the closing tag rather than drawn in a second
/// overlaid SVG, because two elements would have to be kept in registration
/// by CSS and would come apart the moment either was scaled.
/// `labels`: text drawn on the map beside a marker, (x, y, text) in map
/// coordinates: where each portal leads.
fn zone_map(p: &ZonePage, svg: &str, labels: &[(f64, f64, String)]) -> Markup {
    let Some((body, _)) = svg.rsplit_once("</svg>") else {
        return html! {};
    };
    let r = view_box_of(svg).map(marker_radius).unwrap_or(8.0);
    html! {
        figure.zonemap {
            (PreEscaped(body.to_string()))
            g.markers {
                @for m in &p.markers {
                    @let cls = format!("mk mk-{}", m.kind);
                    @if let Some(page) = &m.page {
                        a.(cls) href=(npc_url(page)) {
                            circle cx=(m.x) cy=(m.y) r=(format!("{r:.1}")) {
                                title { (m.name) }
                            }
                        }
                    } @else {
                        g.(cls) {
                            circle cx=(m.x) cy=(m.y) r=(format!("{r:.1}")) {
                                title { (m.name) }
                            }
                        }
                    }
                }
            }
            @if !labels.is_empty() {
                g.portals style=(format!("--fs: {:.1}px", r * 1.5)) {
                    @for (x, y, anchor, t) in place_labels(labels, r, view_box_of(svg)) {
                        text.pl x=(format!("{x:.0}")) y=(format!("{y:.0}")) text-anchor=(anchor)
                            fill="#00d2ff" { (t) }
                    }
                }
            }
            (PreEscaped("</svg>".to_string()))
        }
        .mapctl {
            .zoombar {
                button type="button" data-in title="Zoom in" { "+" }
                button type="button" data-out title="Zoom out" { "−" }
                button type="button" data-reset title="Fit the whole zone" { "Reset" }
                span.hint { "scroll to zoom, drag to pan" }
            }
            // Filled in from the SVG's own layers, and hidden until then so
            // a browser running no script never shows an empty control.
            .maplayers hidden { span.hint { "Elevations" } }
        }
        p.sub.mapkey {
            span.k.mk-npc {} " creature "
            span.k.mk-craft {} " crafting station "
            span.k.mk-zone {} " zone line or portal "
            ". Filled markers link to a page."
        }
        p.sub.mapcredit {
            "Map by "
            a href="https://github.com/hammackj/eq_maps" { "eqmaps" }
            "."
        }
        script { (PreEscaped(MAP_JS)) }
    }
}

/// Colours for the quests on a task map, one each, in the order the legend
/// lists them. Picked to stand apart on the dark map and from one another;
/// past twelve they repeat, and the legend's names still tell them apart.
const TASK_COLOURS: [&str; 12] =
    ["#ff6b6b", "#4dabf7", "#ffd43b", "#69db7c", "#da77f2", "#ff922b", "#3bc9db", "#f783ac",
     "#a9e34b", "#9775fa", "#e8e8e8", "#c08457"];

/// Points of one step closer than this (map units) share one label: the same
/// spot reached by two characters, not an area step. Anything farther keeps a
/// label of its own, so an ambush that came from two sides shows both.
const TASK_LABEL_MERGE: f64 = 120.0;

pub fn task_map_url(zone: &str) -> String {
    format!("{}/tasks", zone_url(zone))
}

/// A quest's letter on a zone's task map: A for the first in the legend.
fn task_letter(quests: &[&str], quest: &str) -> char {
    let i = quests.iter().position(|q| *q == quest).unwrap_or(0);
    (b'A' + (i % 26) as u8) as char
}

/// The quests among `pts`, in the order they are listed and coloured.
fn task_quests(pts: &[TaskLocation]) -> Vec<&str> {
    let mut qs: Vec<&str> = Vec::new();
    for p in pts {
        if !qs.contains(&p.quest.as_str()) {
            qs.push(&p.quest);
        }
    }
    qs
}

fn step_text<'a>(p: &'a TaskLocation, steps: Option<&'a [String]>) -> &'a str {
    if !p.text.is_empty() {
        return &p.text;
    }
    steps.and_then(|s| s.get(p.step as usize - 1)).map(|s| s.as_str()).unwrap_or("")
}

/// A zone map with task step locations on it, every point drawn and labelled.
///
/// `full` labels a point "<quest> — step N: <text>", for the zone's map of all
/// its tasks; otherwise just "N", for a quest's own page, where the list
/// beside it says what N is. Labels are drawn in map units but rescaled by
/// MAP_JS as the view zooms, so they stay one size on screen and zooming in
/// pulls a crowded patch apart.
fn task_map(svg: &str, pts: &[TaskLocation], full: bool, layers: &[KillLayer]) -> Markup {
    let Some((body, _)) = svg.rsplit_once("</svg>") else {
        return html! {};
    };
    let has_steps = !pts.is_empty();
    // The layer shown first: the step locations when there are any.
    let first = if has_steps { "steps".to_string() } else {
        layers.first().map(|l| format!("k{}", l.step)).unwrap_or_default()
    };
    let pts = &one_per_step(pts);
    let r = view_box_of(svg).map(marker_radius).unwrap_or(8.0) * 0.8;
    let quests = task_quests(pts);
    let colour = |q: &str| {
        let i = quests.iter().position(|x| *x == q).unwrap_or(0);
        TASK_COLOURS[i % TASK_COLOURS.len()]
    };
    // One label per cluster of a step's points.
    let mut labels: Vec<(&TaskLocation, String, String)> = Vec::new();
    let mut placed: Vec<(&str, u32, f64, f64)> = Vec::new();
    for p in pts {
        let near = placed.iter().any(|(q, st, x, y)| {
            *q == p.quest && *st == p.step && (x - p.x).hypot(y - p.y) < TASK_LABEL_MERGE
        });
        if near {
            continue;
        }
        placed.push((&p.quest, p.step, p.x, p.y));
        let (short, long) = if full {
            let t = step_text(p, None);
            let short = format!("{}{}", task_letter(&quests, &p.quest), p.step);
            let long = if t.is_empty() {
                format!("{}, step {}", p.quest, p.step)
            } else {
                format!("{}, step {}: {}", p.quest, p.step, t)
            };
            (short, long)
        } else {
            (p.step.to_string(), String::new())
        };
        labels.push((p, short, long));
    }
    html! {
        @if !layers.is_empty() {
            .layerbar {
                @if has_steps {
                    button type="button" data-show="steps" .on[first == "steps"] { "Step locations" }
                }
                @for l in layers {
                    @let id = format!("k{}", l.step);
                    button type="button" data-show=(id) .on[first == id] {
                        "Step " (l.step) ": " (l.target)
                    }
                }
            }
        }
        figure.zonemap.taskmap {
            (PreEscaped(body.to_string()))
            @for l in layers {
                @let id = format!("k{}", l.step);
                g.qlayer.qkill data-layer=(id) style=(format!("--r: {:.1}px; {}", r * 0.55,
                        if first == id { "" } else { "display: none" })) {
                    @for (i, c) in l.creatures.iter().enumerate() {
                        @let col = TASK_COLOURS[i % TASK_COLOURS.len()];
                        @for sp in c.spots.iter().filter(|s| s.how != "pop") {
                            circle.seen cx=(sp.x) cy=(sp.y) r=(format!("{:.1}", r * 0.55))
                                fill=(col) fill-opacity=(if sp.seen > 1 { "0.85" } else { "0.35" })
                                style=(format!("--k: {:.2}", spot_scale(sp.seen))) {
                                title { (c.npc) ", seen here " (sp.seen) "x (/loc "
                                    (eqdb_core::store::loc_text(sp.x, sp.y, sp.z)) ")" }
                            }
                        }
                        @for sp in c.spots.iter().filter(|s| s.how == "pop") {
                            circle.pop cx=(sp.x) cy=(sp.y) r=(format!("{:.1}", r * 0.55)) fill=(col)
                                style=(format!("--k: {:.2}", spot_scale(sp.seen).max(1.3))) {
                                title { (c.npc) ", spawn point (/loc "
                                    (eqdb_core::store::loc_text(sp.x, sp.y, sp.z)) ")" }
                            }
                        }
                        @for k in &c.kills {
                            circle.kill cx=(k.x) cy=(k.y) r=(format!("{:.1}", r * 0.55)) stroke=(col)
                                style="--k: 1.1" {
                                title { (c.npc) " killed here (/loc "
                                    (eqdb_core::store::loc_text(k.x, k.y, k.z)) ")" }
                            }
                        }
                    }
                }
            }
            g.qlayer.taskpts data-layer="steps"
                style=(format!("--fs: {:.0}px; --r: {r:.1}px; {}", r * 1.7,
                    if first == "steps" { "" } else { "display: none" })) {
                @for p in pts {
                    @let t = step_text(p, None);
                    circle cx=(p.x) cy=(p.y) r=(format!("{r:.1}")) fill=(colour(&p.quest)) {
                        title {
                            (p.quest) ", step " (p.step)
                            @if !t.is_empty() { ": " (t) }
                            " (/loc " (eqdb_core::store::loc_text(p.x, p.y, p.z)) ")"
                        }
                    }
                }
                @for (p, short, long) in &labels {
                    @let (x, y) = (format!("{:.0}", p.x), format!("{:.0}", p.y));
                    text.tl.tl-short x=(x) y=(y) fill=(colour(&p.quest)) { (short) }
                    @if !long.is_empty() {
                        text.tl.tl-full x=(x) y=(y) fill=(colour(&p.quest)) { (long) }
                    }
                }
            }
            (PreEscaped("</svg>".to_string()))
        }
        .mapctl {
            .zoombar {
                button type="button" data-in title="Zoom in" { "+" }
                button type="button" data-out title="Zoom out" { "−" }
                button type="button" data-reset title="Fit the whole zone" { "Reset" }
                span.hint {
                    @if full { "zoom in for each step's full label; " }
                    "hover a point for its /loc"
                }
            }
            .maplayers hidden { span.hint { "Elevations" } }
        }
        @for l in layers {
            @let id = format!("k{}", l.step);
            .qlegend data-layer=(id) hidden[first != id] {
                p.tasklegend {
                    @for (i, c) in l.creatures.iter().enumerate() {
                        span {
                            span.swatch style=(format!("background: {}", TASK_COLOURS[i % TASK_COLOURS.len()])) {}
                            " " (c.npc) " " span.unknown { "(" (c.count) " killed)" }
                        }
                    }
                }
                p.sub {
                    "Dots: where it was seen standing, bigger means more often, faint means once. "
                    "White ring: seen spawning there. Dark centre: killed there."
                }
            }
        }
        p.sub.mapcredit {
            "Map by "
            a href="https://github.com/hammackj/eq_maps" { "eqmaps" }
            "."
        }
        script { (PreEscaped(MAP_JS)) }
        @if !layers.is_empty() { script { (PreEscaped(LAYER_JS)) } }
    }
}

/// Switches a quest map between its step locations and each kill step's
/// creatures.
const LAYER_JS: &str = r#"
(function () {
  var bar = document.querySelector('.layerbar');
  if (!bar) return;
  bar.addEventListener('click', function (e) {
    var b = e.target.closest('[data-show]');
    if (!b) return;
    var id = b.getAttribute('data-show');
    bar.querySelectorAll('[data-show]').forEach(function (x) {
      x.classList.toggle('on', x === b);
    });
    document.querySelectorAll('.qlayer').forEach(function (g) {
      g.style.display = g.getAttribute('data-layer') === id ? '' : 'none';
    });
    document.querySelectorAll('.qlegend').forEach(function (p) {
      p.hidden = p.getAttribute('data-layer') !== id;
    });
  });
})();
"#;

/// A sighting's dot size: grows with how often it was seen, within reason.
fn spot_scale(seen: u32) -> f64 {
    (0.7 + 0.3 * (seen as f64).sqrt()).min(2.2)
}

/// One kill step on a quest map: the creatures that counted for it.
pub struct KillLayer {
    pub step: u32,
    pub target: String,
    pub creatures: Vec<KillCreature>,
}

pub struct KillCreature {
    pub npc: String,
    pub count: u32,
    pub kills: Vec<TaskKill>,
    pub spots: Vec<NpcSpawnSpot>,
}

/// Each kill step's creatures with how many kills counted, most first.
///
/// Two quests' kills can land in the same moment, so a creature can be
/// credited to a step it does not count for. One seen once beside one seen
/// three or more times is taken for that and left out.
pub fn kill_counts(kills: &[TaskKill]) -> Vec<(u32, String, Vec<(String, u32)>)> {
    let mut steps: Vec<u32> = kills.iter().map(|k| k.step).collect();
    steps.sort_unstable();
    steps.dedup();
    steps.into_iter().map(|st| {
        let mut by: Vec<(String, u32)> = Vec::new();
        let mut target = String::new();
        for k in kills.iter().filter(|k| k.step == st) {
            if target.is_empty() { target = k.target.clone(); }
            match by.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&k.npc)) {
                Some(e) => e.1 += 1,
                None => by.push((k.npc.clone(), 1)),
            }
        }
        let most = by.iter().map(|(_, n)| *n).max().unwrap_or(0);
        if most >= 3 {
            by.retain(|(_, n)| *n > 1);
        }
        by.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        (st, target, by)
    }).collect()
}

/// The steps among a quest's points, in order, once each.
fn steps_of(pts: &[&TaskLocation]) -> Vec<u32> {
    let mut v: Vec<u32> = pts.iter().map(|p| p.step).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// How exact a step's position is, by where it came from: the character's
/// own client, another of the player's clients, then the step's NPC.
fn from_rank(from: &str) -> u8 {
    match from { "own" => 0, "box" => 1, "npc" => 2, _ => 3 }
}

/// The one place shown for a step: the most exact source, then the place
/// seen most often, ties going to the one nearest the middle of them all.
fn best_of<'a>(pts: &[&'a TaskLocation]) -> Option<&'a TaskLocation> {
    let n = pts.len().max(1) as f64;
    let (cx, cy) = (pts.iter().map(|p| p.x).sum::<f64>() / n, pts.iter().map(|p| p.y).sum::<f64>() / n);
    pts.iter().copied().min_by(|a, b| {
        from_rank(&a.from).cmp(&from_rank(&b.from)).then(b.seen.cmp(&a.seen)).then_with(|| {
            (a.x - cx).hypot(a.y - cy).total_cmp(&(b.x - cx).hypot(b.y - cy))
        })
    })
}

/// One point per quest step, picked by `best_of`.
fn one_per_step(pts: &[TaskLocation]) -> Vec<TaskLocation> {
    let mut keys: Vec<(&str, u32)> = Vec::new();
    for p in pts {
        if !keys.contains(&(p.quest.as_str(), p.step)) {
            keys.push((&p.quest, p.step));
        }
    }
    keys.iter()
        .filter_map(|(q, st)| {
            let these: Vec<&TaskLocation> =
                pts.iter().filter(|p| p.quest == *q && p.step == *st).collect();
            best_of(&these).cloned()
        })
        .collect()
}

fn loc_list(pts: &[&TaskLocation]) -> Markup {
    html! {
        @if let Some(p) = best_of(pts) {
            span.whereis { span.loc { "/loc " (eqdb_core::store::loc_text(p.x, p.y, p.z)) } }
        }
    }
}

/// Every task step done in one zone, on its map, labelled, with the list.
pub fn zone_tasks(zone: &str, pts: &[TaskLocation], quests: &[QuestView], svg: Option<&str>)
    -> Markup {
    let qs = task_quests(pts);
    html! {
        p.sub { a href=(zone_url(zone)) { (zone) } }
        h1 { "Task steps in " (zone) }
        p.lead {
            "Where each step of " (qs.len()) " quests was done. Zoom in for full labels."
        }
        @if let Some(svg) = svg {
            (task_map(svg, pts, true, &[]))
            p.tasklegend {
                @for (i, q) in qs.iter().enumerate() {
                    span {
                        span.swatch style=(format!("background: {}", TASK_COLOURS[i % TASK_COLOURS.len()])) {}
                        " " b { (task_letter(&qs, q)) } " " (q)
                    }
                }
            }
        }
        @for (i, q) in qs.iter().enumerate() {
            @let mine: Vec<&TaskLocation> = pts.iter().filter(|p| p.quest == *q).collect();
            @let view = quests.iter().find(|v| v.name.eq_ignore_ascii_case(q));
            h2.taskq {
                span.swatch style=(format!("background: {}", TASK_COLOURS[i % TASK_COLOURS.len()])) {}
                " " span.unknown { (task_letter(&qs, q)) } " "
                @if let Some(v) = view { a href=(quest_url(v)) { (q) } } @else { (q) }
            }
            ol.tasksteps {
                @for st in steps_of(&mine) {
                    @let here: Vec<&TaskLocation> = mine.iter().copied().filter(|p| p.step == st).collect();
                    li value=(st) {
                        (step_text(here[0], view.map(|v| v.steps.as_slice())))
                        br;
                        (loc_list(&here))
                    }
                }
            }
        }
    }
}

/// How a zone connects to others, for its page.
pub struct ZoneLinks<'a> {
    pub points: &'a [eqdb_core::store::ZonePoint],
    pub doors: &'a [eqdb_core::store::ZoneDoor],
    pub teleports: &'a [eqdb_core::store::ZoneTeleport],
    /// The destinations eqdb has a page for.
    pub paged: &'a [String],
}

/// "Connects to": each zone the points lead to, with the portals that take
/// you there and where you arrive. A point with no door is a zone line, a
/// book or a spell's; the game does not say which.
fn zone_links(here: &str, l: &ZoneLinks) -> Markup {
    let mut dests: Vec<&str> = l.points.iter().map(|p| p.to_zone.as_str())
        .chain(l.doors.iter().map(|d| d.to_zone.as_str()))
        .chain(l.teleports.iter().map(|t| t.to_zone.as_str())).collect();
    dests.sort_unstable();
    dests.dedup();
    // The zone itself last: portals that move you within it.
    dests.sort_by_key(|d| *d == here);
    let arrive = |p: &eqdb_core::store::ZonePoint| format!("{:.0}, {:.0}, {:.0}", p.x, p.y, p.z);
    html! {
        @if !dests.is_empty() {
            h2 { "Connects to" }
            ul.links {
                @for d in &dests {
                    @let doors: Vec<_> = l.doors.iter().filter(|x| x.to_zone == *d).collect();
                    @let points: Vec<_> = l.points.iter().filter(|x| x.to_zone == *d).collect();
                    li {
                        @if *d == here {
                            "Elsewhere in this zone"
                        } @else if l.paged.iter().any(|z| z == d) {
                            a href=(zone_url(d)) { (d) }
                        } @else {
                            (d)
                        }
                        @for (i, door) in doors.iter().enumerate() {
                            (if i == 0 { " · " } else { "; " })
                            span.unknown { (door_kind(&door.model)) " at " }
                            span.loc { "/loc " (eqdb_core::store::loc_text(door.x, door.y, door.z)) }
                            @if let Some(p) = points.iter().find(|p| p.index == door.point) {
                                span.unknown { ", arriving at " }
                                span.loc { "/loc " (arrive(p)) }
                            }
                        }
                        @for t in l.teleports.iter().filter(|t| t.to_zone == *d) {
                            " · " span.unknown { "ask " } (t.npc)
                            @if !t.phrase.is_empty() {
                                span.unknown { " for " } "“" (t.phrase) "”"
                            }
                        }
                        @if doors.is_empty() && !points.is_empty() {
                            " · " span.unknown { "arriving at " }
                            @for (i, p) in points.iter().enumerate() {
                                @if i > 0 { "; " }
                                span.loc { "/loc " (arrive(p)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// What a door model is, in a word: the game names its models, it does not
/// kind them.
fn door_kind(model: &str) -> &'static str {
    let m = model.to_ascii_uppercase();
    if m.contains("SWITCH") || m.contains("LEVER") || m.contains("BUTTON") {
        "switch"
    } else if m.contains("BOOK") {
        "book"
    } else if m.contains("PORT") || m.contains("DISC") || m.contains("STONE") {
        "portal"
    } else if m.contains("GATE") {
        "gate"
    } else if m.contains("DOOR") {
        "door"
    } else {
        "portal"
    }
}

pub fn zone(p: &ZonePage, svg: Option<&str>, links: &ZoneLinks) -> Markup {
    html! {
        h1 { (p.name) }

        @if let Some(svg) = svg {
            h2 { "Map" }
            @let labels: Vec<(f64, f64, String)> = links.doors.iter()
                .filter(|d| d.to_zone != p.name)
                .map(|d| (d.x, d.y, d.to_zone.clone())).collect();
            (zone_map(p, svg, &labels))
        }

        (zone_links(&p.name, links))

        // Radio inputs rather than buttons: the whole site ships as one
        // binary with no script, and a checked radio can drive the panels
        // from CSS alone. They stay focusable — hidden with opacity, not
        // display:none — so arrow keys move between tabs the way they do in
        // any radio group.
        .tabs {
            input #zt-creatures type="radio" name="zonetab" checked;
            input #zt-loot type="radio" name="zonetab";
            .tabbar role="tablist" {
                label for="zt-creatures" {
                    "Creatures" @if !p.creatures.is_empty() { span.count { (p.creatures.len()) } }
                }
                label for="zt-loot" {
                    "Loot" @if !p.drops.is_empty() { span.count { (p.drops.len()) } }
                }
            }

            .panel.panel-creatures {
                @if p.creatures.is_empty() {
                    (empty("No creatures filed here."))
                } @else {
                    .loot-head.zone-creatures {
                        span { "Creature" }
                        span { "Where and how hard" }
                    }
                    @for c in &p.creatures { (zone_creature_row(c)) }
                }
            }

            .panel.panel-loot {
                @if p.drops.is_empty() {
                    (empty("Nothing has been looted here."))
                } @else {
                    .loot-head {
                        span { "Item" }
                        span.num { "Times looted" }
                        span.num { "Items" }
                        span { "From" }
                    }
                    @for d in &p.drops { (zone_loot_row(d)) }
                }
            }
        }

        @if p.task_points > 0 {
            p {
                a href=(task_map_url(&p.name)) { "Task step map" }
                " " span.unknown { "(" (p.task_points) " locations)" }
            }
        }

        @if !p.quests.is_empty() {
            h2 { "Quests given here" }
            ul {
                @for q in &p.quests {
                    li {
                        a href=(quest_url(q)) { (q.name) }
                        @if !q.giver.is_empty() { " " span.unknown { "(" (q.giver) ")" } }
                    }
                }
            }
        }

        @if !p.merchants.is_empty() {
            h2 { "Merchants" }
            @for m in &p.merchants {
                details.merchant {
                    summary {
                        (m.name) " " span.unknown { "(" (m.items.len()) " items seen for sale)" }
                    }
                    .wrap {
                        table {
                            thead { tr { th { "Item" } th.num { "Price" } } }
                            tbody {
                                @for i in &m.items {
                                    tr {
                                        td { a href=(item_url(&i.item)) { (i.item) } }
                                        td.num { span.coin { (fmt::copper(i.unit_copper as u64)) } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// What is actually known about a zone, in words, so a row of zeroes never
/// reads as "this zone is empty" when it means "nothing has profiled it yet".
fn zone_extent(z: &ZoneSummary) -> String {
    match (z.creatures, z.items) {
        (0, 0) => "no detail yet".to_string(),
        (0, i) => format!("{i} items looted here"),
        (c, 0) => format!("{c} creatures, {} kills", fmt::count(z.kills.max(0) as u64)),
        (c, i) => format!(
            "{c} creatures, {} kills, {i} items",
            fmt::count(z.kills.max(0) as u64)
        ),
    }
}

/// One item's line in a zone's loot, expanding to the creatures behind it.
///
/// A `<details>` rather than a scripted toggle: the disclosure is native, so
/// it works with JavaScript off, keyboard-operates for free, and the page
/// stays a document. An item with a single source is rendered flat instead —
/// there is nothing to reveal, and a control that opens to show one line the
/// summary could have held is a control that wastes a click.
fn zone_loot_row(d: &eqdb_core::store::ZoneLoot) -> Markup {
    let single = d.sources.len() == 1;
    html! {
        @if single {
            .loot-row {
                span { a href=(item_url(&d.item)) { (d.item) } }
                span.num { (fmt::count(d.looted)) }
                span.num { (fmt::count(d.quantity)) }
                span { a href=(npc_url(&d.sources[0].npc)) { (d.sources[0].npc) } }
            }
        } @else {
            details.loot {
                summary {
                    span { a href=(item_url(&d.item)) { (d.item) } }
                    span.num { (fmt::count(d.looted)) }
                    span.num { (fmt::count(d.quantity)) }
                    span.from { (d.sources.len()) " creatures" }
                }
                .loot-sources {
                    @for s in &d.sources {
                        .loot-source {
                            span { a href=(npc_url(&s.npc)) { (s.npc) } }
                            span.num { (fmt::count(s.looted)) }
                            span.num { (fmt::count(s.quantity)) }
                            span.unknown { (fmt::date(s.last_seen)) }
                        }
                    }
                }
            }
        }
    }
}

/// Which expansion a zone belongs to: its own entry in the expansion list,
/// earliest first, or else the zone its name is built on -- an instance
/// ("Plane of Love: Queen of Thorns") goes with the zone it copies
/// ("Amaranth, Plane of Love").
pub fn zone_expansion<'a>(zone: &str, index: &'a [(String, String, i64)])
    -> Option<(&'a str, i64)> {
    let exact = index.iter().filter(|(z, _, _)| z.eq_ignore_ascii_case(zone))
        .min_by_key(|(_, _, o)| *o);
    let pick = |f: &dyn Fn(&str) -> bool| {
        index.iter().filter(|(z, _, _)| f(z)).min_by_key(|(_, _, o)| *o)
    };
    // An instance is named for the zone it copies, give or take an article,
    // a plural or the zone's epithet: "Arcstone, Shattered Isle: Colossus"
    // copies "Arcstone, Shattered Isles"; "The Candlemaker's Workshop:
    // Invaders" copies "Candlemaker's Workshop"; "Gloomingdeep" is "The Mines
    // of Gloomingdeep".
    // Instances whose name for the zone they copy is not the client's, past
    // what the folding below can bridge: the Shattering of Ro missions are
    // "The Ruins of Relic: ..." and the zone is "Ruined Relic".
    const INSTANCE_OF: [(&str, &str); 1] = [("The Ruins of Relic", "Ruined Relic")];
    let head = zone.split(':').next().unwrap_or(zone).trim();
    let aliased = INSTANCE_OF.iter().find(|(i, _)| i.eq_ignore_ascii_case(head)).map(|(_, z)| *z);
    let zone = aliased.unwrap_or(zone);
    let exact = exact.or_else(|| aliased.and(index.iter().filter(|(z, _, _)| z.eq_ignore_ascii_case(zone))
        .min_by_key(|(_, _, o)| *o)));
    let base = zone_fold(zone.split(':').next().unwrap_or(zone));
    let core = zone_core(zone);
    let found = exact
        .or_else(|| pick(&|z| zone_core(z) == core))
        .or_else(|| pick(&|z| zone_fold(z) == base))
        .or_else(|| pick(&|z| {
            let f = zone_fold(z);
            base.len() >= 8 && f.len() >= 8 && (f.contains(&base) || base.contains(&f))
        }));
    found.map(|(_, e, o)| (e.as_str(), *o))
}

/// A zone name folded for matching: lower case, no leading "the", letters
/// and digits only, and each word's plural "s" dropped.
fn zone_fold(z: &str) -> String {
    let l = z.trim().to_lowercase();
    let l = l.strip_prefix("the ").unwrap_or(&l);
    l.split_whitespace()
        .map(|w| {
            let w: String = w.chars().filter(|c| c.is_alphanumeric()).collect();
            w.strip_suffix('s').filter(|x| x.len() > 2).map(str::to_string).unwrap_or(w)
        })
        .collect()
}

/// The zones on file, by expansion, newest first, with a search.
pub fn zone_list(zones: &[ZoneSummary], index: &[(String, String, i64)], q: &str) -> Markup {
    use std::collections::BTreeMap;
    let needle = q.trim().to_lowercase();
    let mut groups: BTreeMap<(i64, String), Vec<&ZoneSummary>> = BTreeMap::new();
    let mut shown = 0;
    for z in zones {
        let exp = zone_expansion(&z.name, index);
        let label = exp.map(|e| e.0).unwrap_or("");
        if !needle.is_empty() && !z.name.to_lowercase().contains(&needle)
            && !label.to_lowercase().contains(&needle) {
            continue;
        }
        shown += 1;
        let key = match exp { Some((e, o)) => (-o, e.to_string()), None => (i64::MAX, String::new()) };
        groups.entry(key).or_default().push(z);
    }
    for v in groups.values_mut() { v.sort_by(|a, b| a.name.cmp(&b.name)); }
    html! {
        h1 { "Zones" }
        @if !needle.is_empty() {
            p.sub { (shown) " matching “" (q) "” of " (zones.len()) }
        }
        form.filters action="/zones" method="get" {
            input type="search" name="q" value=(q) placeholder="zone or expansion…";
            " " button type="submit" { "Search" }
            @if !needle.is_empty() { " " a href="/zones" { "clear" } }
        }
        @if groups.len() > 1 {
            p.jump {
                @for ((_, exp), rows) in &groups {
                    a.tag href={ "#" (expansion_anchor(exp)) } {
                        @if exp.is_empty() { "Unplaced" } @else { (exp) }
                        " " span.unknown { (rows.len()) }
                    }
                    " "
                }
            }
        }
        @if zones.is_empty() {
            (empty("No zones yet."))
        } @else if shown == 0 {
            (empty("No zone matches that."))
        }
        @for ((_, exp), zones) in &groups {
            h2.expansion id=(expansion_anchor(exp)) {
                @if exp.is_empty() { "Unplaced" } @else { (exp) }
                " " span.unknown { (zones.len()) }
            }
            .wrap {
                table.zones {
                    thead { tr {
                        th { "Zone" } th.num { "Creatures" } th.num { "Items" }
                    } }
                    tbody {
                        @for z in zones {
                            tr {
                                td { a href=(zone_url(&z.name)) { (z.name) } }
                                td.num {
                                    @if z.creatures == 0 { "" }
                                    @else { (fmt::count(z.creatures as u64)) }
                                }
                                td.num {
                                    @if z.items == 0 { "" }
                                    @else { (fmt::count(z.items as u64)) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn skill_list(skills: &[(String, i64)]) -> Markup {
    html! {
        h1 { "Tradeskills" }
        @if skills.is_empty() {
            (empty("No recipes on file for this game."))
        } @else {
            .wrap {
                table {
                    thead { tr { th { "Skill" } th.num { "Recipes" } } }
                    tbody {
                        @for (name, n) in skills {
                            tr {
                                td { a href=(skill_url(name)) { (name) } }
                                td.num { (fmt::count(*n as u64)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A tradeskill's recipes as rows: product, trivial, yield and inputs. The
/// containers are left to the recipe's own page -- within one skill they are
/// the same handful on every row, and repeating them is most of the length.
fn recipe_table(rows: &[&RecipeView]) -> Markup {
    let mut rows: Vec<&&RecipeView> = rows.iter().collect();
    rows.sort_by(|a, b| a.trivial.cmp(&b.trivial).then_with(|| a.product.cmp(&b.product)));
    html! {
        .wrap {
            table.recipes {
                thead { tr {
                    th { "Makes" } th.num { "Trivial" } th.num { "Yield" } th { "Takes" }
                } }
                tbody {
                    @for r in rows {
                        tr {
                            td {
                                a href={ "/recipe/" (enc(&r.id)) } { (r.product) }
                                @for n in &r.notes { br; span.unknown { (n) } }
                            }
                            td.num {
                                @match r.trivial { Some(t) => (t), None => "" }
                            }
                            td.num {
                                @match r.yields {
                                    Some(y) if y > 1 => (y),
                                    _ => span.unknown { "1" },
                                }
                            }
                            td {
                                @if !r.has_components {
                                    span.unknown { "not recorded" }
                                } @else if r.components.is_empty() {
                                    span.unknown { "nothing" }
                                } @else {
                                    @for (i, c) in r.components.iter().enumerate() {
                                        @if i > 0 { ", " }
                                        @if c.qty > 1 { (c.qty) " × " }
                                        a href=(item_url(&c.item)) { (c.item) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Whether a recipe matches the tradeskill page's search: its product or any
/// component, ignoring case.
pub fn recipe_matches(r: &RecipeView, needle: &str) -> bool {
    let n = needle.trim().to_lowercase();
    n.is_empty()
        || r.product.to_lowercase().contains(&n)
        || r.components.iter().any(|c| c.item.to_lowercase().contains(&n))
}

/// One tradeskill: what was seen being made, then the book by expansion,
/// newest first, with a search over products and components.
pub fn skill(
    name: &str,
    recipes: &[RecipeView],
    observed: &[eqdb_core::store::ObservedView],
    q: &str,
) -> Markup {
    use std::collections::BTreeMap;
    let shown: Vec<&RecipeView> = recipes.iter().filter(|r| recipe_matches(r, q)).collect();
    let seen: Vec<_> = observed
        .iter()
        .filter(|o| q.trim().is_empty()
            || o.product.to_lowercase().contains(&q.trim().to_lowercase()))
        .collect();
    // Newest expansion first; recipes no expansion list names, last.
    let mut groups: BTreeMap<(i64, String), Vec<&RecipeView>> = BTreeMap::new();
    for r in &shown {
        let order = if r.expansion.is_empty() { i64::MAX } else { -r.expansion_order };
        groups.entry((order, r.expansion.clone())).or_default().push(r);
    }
    let base = skill_url(name);
    // The address is a slug ("jewelry making"); the recipes carry the name.
    let title = recipes.first().map(|r| r.skill.as_str()).unwrap_or(name);
    html! {
        h1 { (title) }
        p.sub {
            (shown.len() + seen.len()) " recipe" @if shown.len() + seen.len() != 1 { "s" }
            @if !q.trim().is_empty() {
                " matching “" (q) "” of " (recipes.len() + observed.len())
            }
        }
        form.filters action=(base) method="get" {
            input type="search" name="q" value=(q) placeholder="product or component…";
            " " button type="submit" { "Search" }
            @if !q.trim().is_empty() { " " a href=(base) { "clear" } }
        }

        @if !seen.is_empty() {
            h2 { "Seen being made" }
            @for r in &seen { (observed_block(r, true)) }
        }

        @if !shown.is_empty() {
            @if groups.len() > 1 {
                p.jump {
                    @for ((_, exp), rows) in &groups {
                        a.tag href={ "#" (expansion_anchor(exp)) } {
                            @if exp.is_empty() { "No expansion listed" } @else { (exp) }
                            " " span.unknown { (rows.len()) }
                        }
                        " "
                    }
                }
            }
            @for ((_, exp), rows) in &groups {
                h2.expansion id=(expansion_anchor(exp)) {
                    @if exp.is_empty() { "No expansion listed" } @else { (exp) }
                    " " span.unknown { (rows.len()) }
                }
                @if exp.is_empty() {
                    p.sub {
                        "Expansion unknown."
                    }
                }
                (recipe_table(rows))
            }
        }

        @if recipes.is_empty() && observed.is_empty() {
            (empty("No recipes on file for this skill."))
        } @else if shown.is_empty() && seen.is_empty() {
            (empty("No recipe matches that. Try a product or one of its components."))
        }
    }
}

pub fn recipe(r: &RecipeView) -> Markup {
    html! {
        h1 { (r.product) }
        p.sub {  a href=(skill_url(&r.skill)) { (r.skill) } }
        (recipe_block(r, false))
        p { a href=(item_url(&r.product)) { "Everything about " (r.product) " →" } }
    }
}

pub fn about(people: &[ContributorRecord]) -> Markup {
    html! {
        h1 { "About the data" }

        h2 { "Where it comes from" }
        p {
            "Kills, drops, prices and creatures come from EverQuest log files, read by "
            strong { "norrlog" }
            ". Quests, recipes, items and quest step locations are also read from the \
             game while it is played."
        }
        p {
            strong { "Spells" }
            " come from the spell file that ships with the game, so the spell list is \
             complete. Icons are the game's own artwork."
        }
        p {
            strong { "Item stats" }
            " come from a community item catalogue, plus newer items read from the game. \
             Most item pages describe items nobody here has seen yet. Drops, prices and \
             recipes on an item page were seen here."
        }


        h2 { "Kept separate" }
        ul {
            li { strong { "Test servers. " } "Not included." }
            li { strong { "EverQuest Legends. " } "Has its own site." }
            li { strong { "Merchants. " } "Prices are listed per merchant, not averaged." }
            li { strong { "Instances. " } "Recorded separately from the open world." }
            li {
                strong { "Contributors. " }
                "Each upload replaces that contributor's earlier data, so nothing is \
                 counted twice."
            }
        }

        h2 { "Not collected" }
        ul {
            li { "Log file paths." }
            li { "Chat of any kind." }
        }

        h2 { "Who contributed" }
        // One row a person, not one a bundle. Ingest replaces everything a
        // contributor previously said, so only their latest upload is live —
        // listing all of them showed twenty-five rows describing three
        // people's worth of data, twenty-two of which had been superseded.
        @if people.is_empty() {
            (empty("Nobody yet."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Contributor" } th { "Updates" } th { "Since" }
                        th { "Last update" } th { "Note" }
                    } }
                    tbody {
                        @for c in people {
                            tr {
                                td { (c.contributor) }
                                td { (fmt::count(c.updates.max(0) as u64)) }
                                td { (fmt::date(c.first_at)) }
                                td { (fmt::datetime(c.last_at)) }
                                td.unknown { (c.note) }
                            }
                        }
                    }
                }
            }
        }

    }
}

/// The AA browser: catalogue rows, filtered by tab and name.
#[allow(clippy::too_many_arguments)]
pub fn aa_list(
    categories: &[(String, i64)],
    classes: &[(String, i64)],
    expansions: &[(String, i64)],
    active: &str,
    class: &str,
    expansion: &str,
    q: &str,
    rows: &[AaSummary],
) -> Markup {
    // Every filter but the one being drawn, so a link sets its own and keeps
    // the rest. Written once because four controls that each rebuild the
    // query string by hand are four chances to drop one.
    let keep = |skip: &str| -> String {
        let mut parts: Vec<String> = Vec::new();
        for (name, value) in [("category", active), ("class", class),
                              ("expansion", expansion), ("q", q)] {
            if name != skip && !value.is_empty() {
                parts.push(format!("{name}={}", enc(value)));
            }
        }
        parts.join("&")
    };
    let url = |skip: &str, set: &str, value: &str| -> String {
        let mut qs = keep(skip);
        if !value.is_empty() {
            if !qs.is_empty() { qs.push('&'); }
            qs.push_str(&format!("{set}={}", enc(value)));
        }
        if qs.is_empty() { "/aa".to_string() }
        else { format!("/aa?{qs}") }
    };

    html! {
        h1 { "Alternate Advancement" }
        p.sub {
             (rows.len()) " abilities"
            @if !class.is_empty() { " a " (class) " can buy" }
            @if !expansion.is_empty() { " from " (expansion) }
        }

        .cards style="gap:8px" {
            @let all = if active.is_empty() { "tag active" } else { "tag" };
            a.(all) href=(url("category", "category", "")) style="padding:6px 12px" { "All" }
            @for (c, n) in categories {
                @let cls = if active == c { "tag active" } else { "tag" };
                a.(cls) href=(url("category", "category", c))
                  style="padding:6px 12px" { (c) " " span.unknown { "(" (n) ")" } }
            }
        }

        form.filters action={ "/aa" } method="get" {
            @if !active.is_empty() { input type="hidden" name="category" value=(active); }
            input type="search" name="q" value=(q) placeholder="ability name…";
            " "
            @if !classes.is_empty() {
                select name="class" {
                    option value="" selected[class.is_empty()] { "any class" }
                    @for (c, n) in classes {
                        option value=(c) selected[class == c] { (c) " (" (n) ")" }
                    }
                }
                " "
            }
            @if !expansions.is_empty() {
                select name="expansion" {
                    option value="" selected[expansion.is_empty()] { "any expansion" }
                    @for (x, n) in expansions {
                        option value=(x) selected[expansion == x] { (x) " (" (n) ")" }
                    }
                }
                " "
            }
            button type="submit" {
                "Filter"
            }
            @if !class.is_empty() || !expansion.is_empty() || !q.is_empty() {
                " " a.sub href=(url("", "", "")) { "clear" }
            }
        }

        @if rows.is_empty() {
            (empty("No abilities match."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Ability" } th { "Where" } th { "Expansion" }
                        th.num { "Ranks" } th { "Cost per rank" } th { "What it does" }
                    } }
                    tbody {
                        @for a in rows {
                            tr {
                                td { a href=(aa_url(&a.name)) { (a.name) } }
                                td {
                                    @if a.category.is_empty() {
                                        span.tag { "uncatalogued" }
                                    } @else {
                                        span.tag { (a.category) }
                                        @for c in &a.classes { " " span.tag { (c) } }
                                    }
                                }
                                td {
                                    @if a.expansion.is_empty() { "" }
                                    @else { (a.expansion) }
                                }
                                td.num { @if a.ranks == 0 { "" }
                                         @else { (a.ranks) } }
                                td { (cost_line(&a.costs)) }
                                td.unknown { (truncate(&a.description, 90)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "2 / 4 / 6 / 9", with unestablished ranks shown as a question mark rather
/// than a zero or a blank.
fn cost_line(costs: &[Option<u32>]) -> Markup {
    html! {
        @if costs.is_empty() {
            ""
        } @else {
            @for (i, c) in costs.iter().enumerate() {
                @if i > 0 { span.unknown { " / " } }
                @match c {
                    Some(n) => span { (n) },
                    None => span.unknown { "?" },
                }
            }
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let cut: String = s.chars().take(n).collect();
    match cut.rfind(' ') {
        Some(i) => format!("{}…", &cut[..i]),
        None => format!("{cut}…"),
    }
}

pub fn aa(p: &AaPage) -> Markup {
    html! {
        h1 { (p.name) }
        p.sub {
            @if !p.category.is_empty() { " · " span.tag { (p.category) } }
            @for c in &p.classes { " " span.tag { (c) } }
            @if p.ranks > 0 {
                " · " (p.ranks) " rank" @if p.ranks != 1 { "s" }
            }
            @if !p.expansion.is_empty() { " · " (p.expansion) }
            @if let Some(id) = p.ability_id {
                " · " span.unknown { "ability " (id) }
            }
        }

        // The command that fires it, for an ability that fires.
        //
        // Only where the client's own wording says the ability is activated.
        // A passive has an id too and `/alt act` on one does nothing, so
        // printing it would put a dead command on somebody's hotbar. Where
        // the description says neither, nothing is shown: no command is a
        // smaller error than a wrong one.
        @if let Some(id) = p.ability_id {
            @if eqdb_core::aa::activated(&p.rank_descriptions) {
                p {
                    code.altact data-copy=(format!("/alt act {id}")) { "/alt act " (id) }
                    " " span.sub { "click to copy" }
                }
            }
        }

        @if !p.description.is_empty() { p { (p.description) } }
        @if !p.requirements.is_empty() {
            p.sub { strong { "Requirements: " } (p.requirements) }
        }

        h2 { "Ranks" }
        // How much of the ladder is actually known, said before the table
        // rather than left to be counted off it. A sixty-one row table with
        // four prices in it looks like a full answer at a glance, and the
        // gap is the whole reason more dumps are worth taking.
        @let priced = p.rows.iter().filter(|r| r.cost.is_some()).count();
        @if p.ranks > 0 && priced < p.ranks as usize {
            p.sub {
                (priced) " of " (p.ranks) " ranks have a known cost."
            }
        }
        .wrap {
            table {
                thead { tr {
                    th.num { "Rank" }
                    th.num { "Cost" }
                    th.num { "Total by then" }
                    th.num { "Observed total" }
                    @if !p.rank_descriptions.is_empty() { th { "What it does" } }
                    th { "" }
                } }
                tbody {
                    @for r in &p.rows {
                        tr {
                            td.num { (r.rank) }
                            td.num { @match r.cost {
                                Some(c) => span { (c) },
                                None => span.unknown { "?" },
                            } }
                            td.num { @match r.cumulative {
                                Some(c) => span { (fmt::count(c as u64)) },
                                None => "",
                            } }
                            td.num {
                                @if r.observed.is_empty() { "" }
                                @else {
                                    @for (i, (invested, count)) in r.observed.iter().enumerate() {
                                        @if i > 0 { span.unknown { " · " } }
                                        span { (fmt::count(*invested as u64)) }
                                        @if *count > 1 { span.unknown { " ×" (count) } }
                                    }
                                }
                            }
                            @if !p.rank_descriptions.is_empty() {
                                td {
                                    // The client describes each rank
                                    // separately; the ranks it never listed
                                    // simply have nothing to show.
                                    @match p.rank_descriptions.get(r.rank as usize - 1) {
                                        Some(d) => span { (d) },
                                        None => "",
                                    }
                                }
                            }
                            td {
                                @match r.agreement {
                                    Agreement::Consistent =>
                                        span.floor { (r.agreement.label()) },
                                    Agreement::Conflict =>
                                        span style="color:var(--red)" { (r.agreement.label()) },
                                    Agreement::FillsGap =>
                                        span style="color:var(--gold)" { (r.agreement.label()) },
                                    _ => span.unknown { (r.agreement.label()) },
                                }
                            }
                        }
                    }
                }
            }
        }

    }
}

/// Whether the game tracks this quest as a task.
///
/// A quest and a task are the same thing; the task system is how the modern
/// client tracks one. Older quests are driven entirely by talking to
/// somebody and never appear in it, so this is a note about the quest's
/// vintage and how you follow it, not two different kinds of content.
/// The zone a mission runs in, from the note the importer writes for it.
pub fn mission_instance(q: &QuestView) -> Option<&str> {
    q.notes.lines().find_map(|l| l.trim().strip_prefix("Mission (shared task):"))
        .map(str::trim).filter(|z| !z.is_empty())
}

/// What sort of quest it is, as a coloured pill: a mission (a shared task in
/// its own instance), a Mercenary task or a Partisan task. None for anything
/// else. Mercenary and Partisan come from the "Achievement: Mercenary of
/// <zone>" note the importer writes from the client's achievement lists.
pub fn quest_kind(q: &QuestView) -> Option<(&'static str, &'static str)> {
    let has = |k: &str| q.notes.split("\n\n")
        .filter_map(|p| p.trim().strip_prefix("Achievement: ")).any(|a| a.starts_with(k));
    if has("Partisan") {
        Some(("Partisan", "partisan"))
    } else if has("Mercenary") {
        Some(("Mercenary", "mercenary"))
    } else if q.notes.lines().any(|l| l.trim().starts_with("Mission (shared task)")) {
        Some(("Mission", "mission"))
    } else {
        None
    }
}

/// Tags the importer writes as "Tags: Evolving" -- an Artisan achievement's
/// quests, the chase for the evolving items.
pub fn quest_tags(q: &QuestView) -> Vec<&str> {
    q.notes.split("\n\n").find_map(|p| p.trim().strip_prefix("Tags: "))
        .map(|t| t.split(',').map(str::trim).filter(|t| !t.is_empty()).collect())
        .unwrap_or_default()
}

fn kind_pill(q: &QuestView) -> Markup {
    html! {
        @if let Some((label, class)) = quest_kind(q) {
            span class={ "pill " (class) } { (label) }
        }
        @for t in quest_tags(q) {
            " " span class={ "pill tag-" (t.to_lowercase().replace(' ', "-")) } { (t) }
        }
    }
}

/// The chests a quest's loot comes out of: every chest looted in its
/// mission's instance, or, outside a mission, the chests a step names in
/// the quest's own zone.
pub fn quest_chests<'a>(q: &QuestView, chests: &'a [ChestDrop]) -> Vec<&'a ChestDrop> {
    if let Some(inst) = mission_instance(q) {
        return chests.iter().filter(|c| c.zone.eq_ignore_ascii_case(inst)).collect();
    }
    let steps = q.steps.join("\n").to_lowercase();
    chests.iter().filter(|c| {
        let bare = c.chest.to_lowercase();
        let bare = bare.strip_prefix("a ").or_else(|| bare.strip_prefix("an "))
            .unwrap_or(&bare).to_string();
        steps.contains(&bare) && !q.zone.is_empty() && zone_core(&c.zone) == zone_core(&q.zone)
    }).collect()
}

fn chest_block(rows: &[&ChestDrop]) -> Markup {
    let mut by: Vec<(&str, &str, Vec<&ChestDrop>)> = Vec::new();
    for c in rows {
        match by.last_mut() {
            Some((k, z, v)) if *k == c.chest_key && *z == c.zone => v.push(c),
            _ => by.push((&c.chest_key, &c.zone, vec![c])),
        }
    }
    html! {
        h2 { "Chest loot" }
        @for (_, zone, items) in &by {
            h3.zone { (items[0].chest) " " span.unknown { "(" (zone) ")" } }
            ul.cols {
                @for c in items {
                    li {
                        a href=(item_url(&c.item)) { (c.item) }
                    }
                }
            }
        }
    }
}

fn tracking_tag(q: &QuestView) -> Markup {
    html! {
        @if q.weekly {
            span.pill.weekly { "Weekly task" }
        } @else if q.task {
            span.pill.task { "Task" }
        } @else {
            span.pill.notask { "No task" }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn achievement_list(
    rows: &[AchievementView],
    shown: &[AchievementView],
    matched: usize,
    page: usize,
    per_page: usize,
    category: &str,
    q: &str,
    // Name to URL for the things a component's prose might mention. Empty
    // for a section the reader cannot reach, so no link ever 404s.
    links: &[(String, String)],
) -> Markup {
    // One page's worth of links, built once so the two ends of the list
    // cannot disagree about where they point.
    let link = |n: usize| -> String {
        let mut parts = vec![format!("page={n}")];
        if !category.is_empty() {
            parts.push(format!("category={}", enc(category)));
        }
        if !q.is_empty() {
            parts.push(format!("q={}", enc(q)));
        }
        format!("/achievements?{}", parts.join("&"))
    };
    let last = if matched == 0 { 0 } else { (matched - 1) / per_page };
    html! {
        h1 { "Achievements" }


        form.filters action={ "/achievements" } method="get" {
            input type="search" name="q" value=(q) placeholder="achievement name…";
            " "
            button type="submit" {
                "Search"
            }
            @if !category.is_empty() || !q.is_empty() {
                " " a.sub href={ "/achievements" } { "all categories" }
            }
        }

        @if rows.is_empty() {
            (empty("None on file yet."))
        } @else if category.is_empty() && q.is_empty() {
            // The index. Six and a half thousand achievements at once is a
            // three megabyte page nobody can read, so the categories are the
            // way in and a category is what fetches rows.
            // The client's own tree, which is two deep: a root — an
            // expansion, or one of the standing groups like General and
            // Slayer — and the categories under it. Listing the leaves alone
            // merges them, since Exploration is 33 different categories
            // under 33 different roots.
            @for (root, branches) in by_root(rows) {
                h2 {
                    @if root.is_empty() { "Known only from a log line" }
                    @else { (root) }
                }
                .wrap {
                    table {
                        thead { tr { th { "Category" } th.num { "Achievements" }
                                     th.num { "Points" } } }
                        tbody {
                            @for (path, leaf, members) in branches {
                                tr {
                                    td {
                                        a href={ "/achievements?category=" (enc(&path)) } {
                                            (leaf)
                                        }
                                    }
                                    td.num { (fmt::count(members as u64)) }
                                    td.num {
                                        @if points_of(rows, &path) == 0 { "" }
                                        @else { (fmt::count(points_of(rows, &path) as u64)) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } @else if shown.is_empty() {
            (empty("Nothing matches."))
        } @else {
            p.sub {
                (fmt::count(matched as u64))
                @if !category.is_empty() { " in " strong { (category) } }
                @if !q.is_empty() { " matching “" (q) "”" }
                @if last > 0 {
                    " · showing " (page * per_page + 1) "–"
                    (page * per_page + shown.len())
                }
            }
            (pager(&link, page, last))
            // Grouped here rather than in the template: a maud @let is scoped
            // to one iteration, so "did the category change" cannot be
            // tracked across the loop.
            @for (name, members) in by_category(shown) {
                @if category.is_empty() {
                    h2 {
                        @if name.is_empty() { "Known only from a log line" }
                        @else { (name) }
                    }
                }
                @for a in members { (achievement_row(a, links)) }
            }
            (pager(&link, page, last))
        }
    }
}

/// Previous, page N of M, next. Nothing at all for a single page.
fn pager(link: &dyn Fn(usize) -> String, page: usize, last: usize) -> Markup {
    html! {
        @if last > 0 {
            p.sub style="display:flex;gap:14px;align-items:baseline" {
                @if page > 0 {
                    a href=(link(page - 1)) { "← previous" }
                } @else {
                    span.unknown { "← previous" }
                }
                span { "page " (page + 1) " of " (last + 1) }
                @if page < last {
                    a href=(link(page + 1)) { "next →" }
                } @else {
                    span.unknown { "next →" }
                }
            }
        }
    }
}

/// The category tree: each root once, with its own categories under it.
///
/// Keyed on the whole path rather than the leaf. Thirty-three expansions
/// have a category called Exploration and they are thirty-three categories,
/// not one; grouping on the name showed 245 of them as 34.
#[allow(clippy::type_complexity)]
fn by_root(rows: &[AchievementView]) -> Vec<(String, Vec<(String, String, usize)>)> {
    // Insertion order, not sorted order. The store hands these over sorted
    // by the expansion's release, and a BTreeMap here quietly put them back
    // into alphabetical order — Call of the Forsaken first, EverQuest eighth.
    let mut counts: Vec<((String, String), usize)> = Vec::new();
    let mut at: std::collections::HashMap<(String, String), usize> = Default::default();
    for a in rows {
        let root = a.path.first().cloned().unwrap_or_default();
        let leaf = a.path.last().cloned().unwrap_or_else(|| a.category.clone());
        let k = (root, leaf);
        match at.get(&k) {
            Some(i) => counts[*i].1 += 1,
            None => {
                at.insert(k.clone(), counts.len());
                counts.push((k, 1));
            }
        }
    }
    let mut out: Vec<(String, Vec<(String, String, usize)>)> = Vec::new();
    for ((root, leaf), n) in counts {
        let path = if root.is_empty() && leaf.is_empty() {
            String::new()
        } else if root == leaf {
            root.clone()
        } else {
            format!("{root}/{leaf}")
        };
        match out.last_mut() {
            Some((r, branches)) if *r == root => branches.push((path, leaf, n)),
            _ => out.push((root.clone(), vec![(path, leaf, n)])),
        }
    }
    out
}

/// Points under one path. Walked rather than carried, since the tree is
/// built from counts and a second map for this would be a second thing to
/// keep in step.
fn points_of(rows: &[AchievementView], path: &str) -> i64 {
    rows.iter()
        .filter(|a| a.path.join("/") == path)
        .map(|a| a.points)
        .sum()
}

/// Achievements in category order, each category once.
///
/// The store already sorts by category, so this only has to find the runs.
fn by_category(rows: &[AchievementView]) -> Vec<(&str, Vec<&AchievementView>)> {
    let mut out: Vec<(&str, Vec<&AchievementView>)> = Vec::new();
    for a in rows {
        match out.last_mut() {
            Some((c, members)) if *c == a.category => members.push(a),
            _ => out.push((&a.category, vec![a])),
        }
    }
    out
}

/// One achievement and its checklist.
fn achievement_row(a: &AchievementView, links: &[(String, String)]) -> Markup {
    html! {
        details.loot {
            summary {
                (a.name)
                @if a.points > 0 { " " span.tag { (a.points) " pts" } }
                @if a.requirements.is_empty() {
                    " " span.unknown { "no requirements recorded" }
                } @else {
                    " " span.unknown {
                        (a.requirements.len()) " step"
                        @if a.requirements.len() != 1 { "s" }
                    }
                }
                @if !a.in_catalogue {
                    " " span.unknown { "· seen, not in the client's table" }
                }
            }
            @if !a.description.is_empty() { p.sub { (a.description) } }
            @if a.path.len() > 1 {
                p.sub { (a.path.join(" › ")) }
            }
            @if !a.requirements.is_empty() {
                ul { @for r in &a.requirements { li { (link_named(r, links)) } } }
            }
        }
    }
}

/// What a community catalogue says about an item eqdb has met.
///
/// Shown under its own heading rather than mixed into the tooltip readings
/// above it. Those were transcribed from a screenshot by somebody here and
/// say which server they were taken on; these were collected elsewhere.
/// Both are worth having and they are not the same kind of claim.
///
/// Where the numbers come from is said on the about page rather than under
/// every item. The source, the submitter and the verification date are all
/// still on the row — see `item_catalogue` — and are simply not rendered.
/// The item's stats, as the page shows them and as the hover card shows them.
///
/// One renderer, called from both. The card used to be built a second time in
/// JavaScript from a JSON shape, and the two had drifted.
/// One of several items sharing a name, under a heading that says which.
///
/// Headed by the required level where there is one, because that is what
/// separates the tiers a reader is choosing between, and by the item id
/// otherwise -- which is not for people, but is better than three identical
/// headings.
fn catalogue_version(k: &CatalogueEntry) -> Markup {
    html! {
        h3 {
            @if k.req_level > 0 {
                "Requires level " (k.req_level)
                " " span.unknown { "· item " (k.id) }
            } @else if k.rec_level > 0 {
                "Recommended level " (k.rec_level)
                " " span.unknown { "· item " (k.id) }
            } @else {
                // Nothing but the id tells these apart, so the id is the
                // heading rather than a footnote to one.
                "Item " (k.id)
            }
        }
        (catalogue_card(k))
    }
}

pub fn catalogue_block(k: &CatalogueEntry) -> Markup {
    html! {
        h2 { "Stats" }
        (catalogue_card(k))
    }
}

/// The same card without the page's heading, for the hover.
///
/// A floating card carrying an `h2` reads as a page fragment torn out rather
/// than a tooltip, so the heading belongs to the caller that has a page to
/// put it on.
pub fn catalogue_card(k: &CatalogueEntry) -> Markup {
    let icon = item_icon(k.icon);
    // The order the client's own window uses, so a reader comparing the two
    // is not hunting.
    // Every key tools/import-item-catalogue.py writes; one missing here is a
    // stat the data has and the page silently drops (weapons showed no
    // damage or delay until these were added).
    const ORDER: [(&str, &str); 29] = [
        ("damage", "Damage"), ("delay", "Delay"), ("range", "Range"),
        ("backstab_damage", "Backstab"),
        ("ac", "AC"), ("hp", "HP"), ("mana", "Mana"), ("endurance", "Endurance"),
        ("str", "STR"), ("sta", "STA"), ("agi", "AGI"), ("dex", "DEX"),
        ("wis", "WIS"), ("int", "INT"), ("cha", "CHA"),
        ("magic", "Magic"), ("fire", "Fire"), ("cold", "Cold"),
        ("disease", "Disease"), ("poison", "Poison"), ("corruption", "Corrupt"),
        ("attack", "Attack"), ("haste", "Haste"), ("hp_regen", "HP regen"),
        ("mana_regen", "Mana regen"), ("end_regen", "End regen"),
        ("spell_damage", "Spell dmg"), ("heal_amount", "Heal amount"),
        ("clairvoyance", "Clairvoyance"),
    ];
    let heroic = |stat: &str| k.stats.get(&format!("heroic_{stat}")).copied();
    html! {
        .tt.tt-spell {
            .tt-title { (k.name) }
            .tt-body {
                // The icon leads, the way the client's own item window has
                // it, so a reader recognises the thing before reading it.
                .tt-head { (icon) span.tt-name { (k.name) } }
                // Lore is a separate field that usually repeats the name,
                // and with the name now above it that read as the same words
                // three times. Shown only where it actually says something
                // else, which is what a lore line is for.
                @if !k.lore.is_empty() && k.lore != k.name {
                    .tt-desc { (k.lore) } hr.tt-rule;
                }
                .tt-grid {
                    // A zero base is not stored, so a stat that is heroic
                    // alone has only its heroic key; either half earns the line.
                    @for (field, label) in ORDER {
                        @let base = k.stats.get(field).copied();
                        @if base.is_some() || heroic(field).is_some() {
                            span.l { (label) ":" }
                            span.v {
                                (fmt::count(base.unwrap_or(0).max(0) as u64))
                                @if let Some(h) = heroic(field) {
                                    " " span.heroic { "+" (h) }
                                }
                            }
                        }
                    }
                    @if k.req_level > 0 {
                        span.l { "Required level:" } span.v { (k.req_level) }
                    }
                    @if k.rec_level > 0 {
                        span.l { "Recommended:" } span.v { (k.rec_level) }
                    }
                    @if k.weight > 0 {
                        span.l { "Weight:" }
                        span.v { (format!("{:.1}", k.weight as f64 / 10.0)) }
                    }
                    @if k.stack_size > 1 {
                        span.l { "Stack size:" } span.v { (k.stack_size) }
                    }
                }

                @if !k.effects.is_empty() {
                    hr.tt-rule;
                    .tt-grid {
                        @for (kind, id, spell) in &k.effects {
                            span.l { (kind) ":" }
                            span.v {
                                @if spell.is_empty() {
                                    span.unknown { "spell " (id) }
                                } @else {
                                    a href=(spell_url(*id as u32)) { (spell) }
                                }
                            }
                        }
                    }
                }

                hr.tt-rule;
                p.sub style="margin:0" {
                    // Both trade rules, because they are two facts. An item
                    // can be no-drop on a standard server and freely traded
                    // on Firiona Vie, which is why a screenshot only ever
                    // describes the server it was taken on.
                    @if k.no_drop {
                        span.tag { "NO DROP" }
                        @if k.no_drop_fv { " " span.tag { "NO DROP on Firiona Vie" } }
                        @else { " " span.unknown { "tradeable on Firiona Vie" } }
                    } @else {
                        span.unknown { "tradeable" }
                    }
                    @if k.no_rent { " " span.tag { "NO RENT" } }
                    @if k.magic { " " span.tag { "magic" } }
                    @if k.attunable { " " span.tag { "attunable" } }
                    @if k.prestige { " " span.tag { "prestige" } }
                    @if k.heirloom { " " span.tag { "heirloom" } }
                }
            }
        }
    }
}

/// The item browser.
///
/// The columns are deliberately about *evidence* rather than about the item:
/// how many creatures have been seen dropping it, how many merchants sell it,
/// how many recipes make it, and whether anybody has photographed its
/// tooltip. A name with three drop sources behind it and a name with only a
/// screenshot are both items, and the row says which you are looking at.
pub fn item_list(
    q: &str,
    having: &str,
    page: i64,
    per_page: i64,
    list: &eqdb_core::store::ItemList,
) -> Markup {
    let base = "/items".to_string();
    let qs = |h: &str, p: i64| -> String {
        let mut s = format!("{base}?page={p}");
        if !q.is_empty() {
            s.push_str(&format!("&q={}", enc(q)));
        }
        if !h.is_empty() {
            s.push_str(&format!("&having={}", enc(h)));
        }
        s
    };
    let last = if list.total == 0 { 0 } else { (list.total - 1) / per_page };

    html! {
        h1 { "Items" }
        p.sub {
             (fmt::count(list.total.max(0) as u64)) " item"
            @if list.total != 1 { "s" }
            @if !q.is_empty() { " matching “" (q) "”" }
        }

        form.filters action=(base) method="get" {
            input type="search" name="q" value=(q) placeholder="item name…";
            " "
            select name="having" {
                @for (v, label) in [
                    ("", "anything known"),
                    ("drops", "seen dropping"),
                    ("vendors", "sold by a merchant"),
                    ("recipes", "made by a recipe"),
                    // Stats from anywhere: a tooltip read here, or the
                    // catalogue. It said "tooltip recorded" while counting
                    // both, which named 72,534 items after the ten somebody
                    // actually photographed.
                    ("stats", "has stats"),
                    ("tribute", "tribute benefits"),
                ] {
                    option value=(v) selected[having == v] { (label) }
                }
            }
            " "
            button type="submit" {
                "Filter"
            }
        }

        @if list.rows.is_empty() {
            (empty("No items match."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Item" }
                        th.num { "Creatures" }
                        th.num { "Merchants" }
                        th.num { "Recipes" }
                    } }
                    tbody {
                        @for r in &list.rows {
                            tr {
                                td.itemcell {
                                    (item_icon(r.icon))
                                    a href=(item_url(&r.name)) { (r.name) }
                                    @if eqdb_core::items::is_tribute(&r.name) {
                                        " " span.tag { "Tribute" }
                                    }
                                }
                                td.num { @if r.creatures == 0 { "" }
                                         @else { (r.creatures) } }
                                td.num { @if r.vendors == 0 { "" }
                                         @else { (r.vendors) } }
                                td.num { @if r.recipes == 0 { "" }
                                         @else { (r.recipes) } }
                            }
                        }
                    }
                }
            }

            @if last > 0 {
                p.sub style="margin-top:14px" {
                    @if page > 0 {
                        a href=(qs(having, page - 1)) { "← previous" } " · "
                    }
                    "page " (page + 1) " of " (last + 1)
                    @if page < last {
                        " · " a href=(qs(having, page + 1)) { "next →" }
                    }
                }
            }

        }
    }
}

/// A table of faction movements, from either side.
///
/// `by_creature` picks which column leads: a creature's page names the
/// factions its death moves, a faction's page names the creatures that move
/// it. The rest is the same table because it is the same fact.
fn faction_block(rows: &[FactionRow], by_creature: bool) -> Markup {
    html! {
        h2 { @if by_creature { "Faction" } @else { "What moves it" } }
        .wrap {
            table {
                thead { tr {
                    th { @if by_creature { "Faction" } @else { "Creature" } }
                    th { "Where" }
                    th.num { "Adjustment" }
                    th.num { "Kills seen" }
                } }
                tbody {
                    @for r in rows {
                        tr {
                            td {
                                @if by_creature {
                                    a href=(faction_url(&r.faction)) { (r.faction) }
                                } @else {
                                    a href=(npc_url(&r.creature)) { (r.creature) }
                                }
                            }
                            td {
                                @if r.zone.is_empty() { "" }
                                @else { a href=(zone_url(&r.zone)) { (r.zone) } }
                            }
                            td.num {
                                @for (i, a) in r.adjustments.iter().enumerate() {
                                    @if i > 0 { span.unknown { " / " } }
                                    span style=(if a.amount < 0 { "color:var(--red)" }
                                                else { "color:var(--green)" }) {
                                        @if a.amount > 0 { "+" } (a.amount)
                                    }
                                    @if r.varies() { span.unknown { " ×" (a.times) } }
                                }
                            }
                            td.num { (fmt::count(r.kills)) }
                        }
                    }
                }
            }
        }
    }
}

/// What handing things over is worth.
///
/// `by` says which column is the one the reader already knows, so it can be
/// left out: on a quest or NPC page they know who they are handing to and
/// want the items compared, on an item page they know the item and want to
/// see who wants it, on a faction page they know neither.
///
/// The amount column leads because it is the durable fact. The counts beside
/// it are a floor and are labelled as such — the client collapses repeated
/// acknowledgements, so four hundred Metal Bits produced sixty of them, and
/// dividing one by the other would describe the client's message throttling
/// rather than the game.
fn turnin_block(rows: &[TurnInRow], by: TurnInBy) -> Markup {
    html! {
        h2 { "Turn-ins" }
        .wrap {
            table {
                thead { tr {
                    @if by != TurnInBy::Item { th { "Hand in" } }
                    @if by != TurnInBy::Npc { th { "To" } }
                    @if by != TurnInBy::Faction { th { "Faction" } }
                    th.num { "Each" }
                    th.num { "Seen" }
                    th.num { "Offered" }
                } }
                tbody {
                    @for r in rows {
                        tr {
                            @if by != TurnInBy::Item {
                                td { a href=(item_url(&r.item)) { (r.item) } }
                            }
                            @if by != TurnInBy::Npc {
                                td { a href=(npc_url(&r.npc)) { (r.npc) } }
                            }
                            @if by != TurnInBy::Faction {
                                td { a href=(faction_url(&r.faction)) { (r.faction) } }
                            }
                            td.num {
                                @for (i, a) in r.adjustments.iter().enumerate() {
                                    @if i > 0 { span.unknown { " / " } }
                                    span style=(if a.amount < 0 { "color:var(--red)" }
                                                else { "color:var(--green)" }) {
                                        @if a.amount > 0 { "+" } (a.amount)
                                    }
                                    @if r.varies() { span.unknown { " ×" (a.times) } }
                                }
                            }
                            td.num { (fmt::count(r.times())) }
                            td.num { (fmt::count(r.offered)) }
                        }
                    }
                }
            }
        }
    }
}

/// Which column a turn-in table can leave out, because the page is already it.
#[derive(PartialEq, Eq, Clone, Copy)]
enum TurnInBy {
    Npc,
    Item,
    Faction,
}

// -------------------------------------------------------------------- spells

/// The class order the game itself uses, for a stable filter list.
pub const CLASSES: &[&str] = &[
    "Warrior", "Cleric", "Paladin", "Ranger", "Shadowknight", "Druid", "Monk",
    "Bard", "Rogue", "Shaman", "Necromancer", "Wizard", "Magician",
    "Enchanter", "Beastlord", "Berserker",
];

/// A spell's icon, as a window onto the sheet it lives in.
///
/// The sheets are served whole rather than cut up, so this is a 40×40 hole
/// with the sheet slid behind it. A list of fifty spells then pulls three or
/// four images instead of fifty.
/// An item's icon, from the sheets `tools/extract-item-icons.py` writes.
///
/// Nothing at all where the catalogue does not know one, rather than a blank
/// 40×40 hole: an item with no icon is a row that reads better without the
/// gap, and the alt text would have nothing to say.
fn item_icon(icon: i64) -> Markup {
    let Some(slot) = u32::try_from(icon).ok().and_then(items::IconSlot::of) else {
        return html! {};
    };
    let (x, y) = slot.offset();
    html! {
        span.icon
            style=(format!(
                "background-image:url(/static/items/{:03}.png);\
                 background-position:{}px {}px",
                slot.sheet, x, y))
            title=(format!("icon {icon}")) {}
    }
}

fn spell_icon(icon: u32) -> Markup {
    let slot = spells::IconSlot::of(icon);
    let (x, y) = slot.offset();
    html! {
        // The game is in the path because the two clients draw different
        // art. Sharing one directory served Legends' icons on EverQuest's
        // spell pages — every icon present, every icon wrong, and nothing
        // to notice unless you knew both games' artwork.
        span.icon
            style=(format!(
                "background-image:url(/static/spells/spells/{:02}.png);\
                 background-position:{}px {}px",
                slot.sheet, x, y))
            title=(format!("icon {icon}")) {}
    }
}

fn spell_url(id: u32) -> String {
    format!("/spell/{}", id)
}

/// The line under a spell's name: what it costs and what it is.
fn spell_facts(r: &SpellRow) -> Markup {
    let d = spells::duration(r.duration_formula, r.duration_ticks);
    html! {
        @if r.mana > 0 { span.tag { (r.mana) " mana" } " " }
        @if let Some(t) = spells::target(r.target) { span.tag { (t) } " " }
        @if let Some(s) = spells::skill(r.skill) { span.tag { (s) } " " }
        @if let Some(res) = spells::resist(r.resist) {
            @if r.resist != 0 { span.tag { (res) } " " }
        }
        @if d != spells::Duration::Instant { span.tag { (d.text()) } }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spell_list(
    q: &str,
    class: &str,
    castable: bool,
    sort: SpellSort,
    page: i64,
    per_page: i64,
    rows: &[SpellRow],
    total: usize,
    expansions: &[(String, i64)],
    categories: &[(String, i64)],
    expansion: &str,
    category: &str,
    level: &str,
    dir: &str,
) -> Markup {
    let base = "/spells".to_string();
    let qs = |p: i64| -> String {
        let mut s = format!("{base}?page={p}");
        if !q.is_empty() {
            s.push_str(&format!("&q={}", enc(q)));
        }
        if !class.is_empty() {
            s.push_str(&format!("&class={}", enc(class)));
        }
        if !castable {
            s.push_str("&all=1");
        }
        if sort != SpellSort::default() {
            s.push_str(&format!("&sort={}", sort.as_str()));
        }
        if !expansion.is_empty() {
            s.push_str(&format!("&expansion={}", enc(expansion)));
        }
        if !level.is_empty() {
            s.push_str(&format!("&level={}&dir={}", enc(level), enc(dir)));
        }
        s
    };
    let last = if total == 0 { 0 } else { (total as i64 - 1) / per_page };

    html! {
        h1 { "Spells" }
        p.sub {
             (fmt::count(total as u64)) " spell"
            @if total != 1 { "s" }
            @if !class.is_empty() { " a " (class) " can cast" }
            @if !expansion.is_empty() { " from " (expansion) }
            @if !level.is_empty() {
                " at level " (level) @if dir == "up" { " and above" } @else { " and below" }
            }
            @if !q.is_empty() { " matching “" (q) "”" }
        }

        form.filters action=(base) method="get" {
            input type="search" name="q" value=(q) placeholder="spell name…";
            " "
            select name="class" {
                option value="" selected[class.is_empty()] { "any class" }
                @for c in CLASSES { option value=(c) selected[class == *c] { (c) } }
            }
            " "
            select name="sort" {
                @for (v, label) in [
                    ("level-desc", "highest level first"),
                    ("level", "lowest level first"),
                    ("name", "by name (A–Z)"),
                    ("name-desc", "by name (Z–A)"),
                    ("mana", "by mana"),
                    ("duration", "longest first"),
                    ("cast", "slowest to cast"),
                ] {
                    option value=(v) selected[sort.as_str() == v] { (label) }
                }
            }
            " "
            @if !expansions.is_empty() {
                select name="expansion" {
                    option value="" selected[expansion.is_empty()] { "any expansion" }
                    @for (x, n) in expansions {
                        option value=(x) selected[expansion == x] { (x) " (" (n) ")" }
                    }
                }
                " "
            }
            // The client's own grouping. Kept beside expansion because the
            // two are the same kind of question -- which shelf is this on --
            // where class and level are about the reader.
            @if !categories.is_empty() {
                select name="category" {
                    option value="" selected[category.is_empty()] { "any kind" }
                    @for (c, n) in categories {
                        option value=(c) selected[category == c] { (c) " (" (n) ")" }
                    }
                }
                " "
            }
            // A level and which side of it. Two controls rather than a range,
            // because the question a reader has is "what can I cast now" or
            // "what is still ahead", not "what sits between 42 and 47".
            select name="dir" {
                option value="down" selected[dir != "up"] { "level and below" }
                option value="up" selected[dir == "up"] { "level and above" }
            }
            " "
            input type="number" name="level" value=(level) min="1" max="130"
                  placeholder="level";
            " "
            label.sub {
                input type="checkbox" name="all" value="1" checked[!castable];
                " include what no class can cast"
            }
            " "
            button type="submit" {
                "Search"
            }
        }

        @if rows.is_empty() {
            (empty("No spells match."))
        } @else {
            ul.spells {
                @for r in rows {
                    li {
                        (spell_icon(r.icon))
                        .body {
                            a.name href=(spell_url(r.id)) { (r.name) }
                            @if r.class_count == 0 {
                                " " span.unknown { "no class can cast this" }
                            } @else if r.min_level > 0 {
                                " " span.unknown {
                                    @if class.is_empty() { "from level " } @else { (class) " " }
                                    (r.min_level)
                                }
                            }
                            @let text = spells::render_with_skill(
                                &r.description, &r.effects,
                                spells::duration(r.duration_formula, r.duration_ticks),
                                &[], r.skill);
                            @if !text.is_empty() { p.desc { (text) } }
                            p.meta { (spell_facts(r)) }
                        }
                    }
                }
            }

            @if last > 0 {
                p.sub style="margin-top:14px" {
                    @if page > 0 { a href=(qs(page - 1)) { "← previous" } " · " }
                    "page " (page + 1) " of " (last + 1)
                    @if page < last { " · " a href=(qs(page + 1)) { "next →" } }
                }
            }
        }

    }
}

/// A spell in the same card the item pages use.
///
/// Deliberately the same idiom as `item_facts_block`: gold name, dim
/// qualifiers, a rule, then a label/value grid. A reader who has learned to
/// read one should not have to learn the other, and the two are the same kind
/// of object — the game's own description of a thing, quoted rather than
/// summarised.
///
/// Where it differs from an item's card is what it refuses to do. An item
/// tooltip is a transcription somebody typed off a screenshot; this is read
/// straight out of the client's own file, so there is no "as read at" line
/// and no observer to attribute it to.
/// Every server the game has, the way its own select screen lists them.
///
/// Population is not here. The client shows Low/Med/High and it is true for
/// about a minute; a figure that goes stale between the page being written
/// and being read is worse than no figure.
///
/// Two ruleset columns, because they are two different questions. The client
/// names the *progression* rules — Standard, Randomized Loot, PvP — and says
/// nothing about trade or loot tables. What this site pools evidence by is
/// whether the loot tables are shuffled, which cuts across those labels:
/// Frostreaver reads "Players' Choice Progression" and its players voted
/// randomized loot in, so its drops belong with Mischief's and Teek's.
/// The expansions, in release order.
/// What a locked section says.
pub fn not_released() -> Markup {
    html! {
        h1 { "Not open yet" }
        p { "This section isn't open yet." }
        p { a href="/" { "← back to the front" } }
    }
}

pub fn expansions(rows: &[eqdb_core::store::ExpansionView]) -> Markup {
    html! {
        h1 { "Expansions" }
        .wrap {
            table {
                thead { tr { th { "Expansion" } th.num { "Zones" } th.num { "Known here" } } }
                tbody {
                    @for e in rows {
                        tr {
                            td {
                                a href=(url("expansion", "/expansion", &e.name)) {
                                    (e.name)
                                }
                            }
                            td.num { (e.zones) }
                            td.num {
                                @if e.zones_known > 0 { (e.zones_known) }
                                @else { "" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One expansion, and the zones that came with it.
pub fn expansion(p: &eqdb_core::store::ExpansionPage) -> Markup {
    html! {
        h1 { (p.name) }
        ul.zonelist {
            @for z in &p.zones {
                li {
                    @if z.known {
                        a href=(zone_url(&z.zone)) { (z.zone) }
                    } @else {
                        span.unknown { (z.zone) }
                    }
                }
            }
        }
    }
}

pub fn servers(rows: &[eqdb_core::store::ServerView]) -> Markup {
    html! {
        h1 { "Servers" }

        .wrap {
            table {
                thead {
                    tr {
                        th { "Server" }
                        th { "Ruleset" }
                        th { "Expansion" }
                        th { "Loot" }
                        th { "Trade" }
                        th { "True Box" }
                        th { "All Access" }
                    }
                }
                tbody {
                    @for s in rows {
                        tr {
                            td {
                                @if s.observed {
                                    a href=(format!("?s={}", urlencoding::encode(&s.server))) {
                                        (s.display)
                                    }
                                } @else {
                                    (s.display)
                                }
                                " " span.unknown { (s.server) }
                            }
                            td { (s.client_ruleset) }
                            td { (s.expansion) }
                            td {
                                @if s.random_loot { span.tag { "randomised" } }
                                @else { span.unknown { "standard" } }
                            }
                            td {
                                @if s.free_trade { span.tag { "free trade" } }
                                @else { "" }
                            }
                            td { @if s.true_box { "yes" } @else { span.unknown { "no" } } }
                            td { @if s.all_access { "yes" } @else { span.unknown { "no" } } }
                        }
                    }
                }
            }
        }


        h2 { "What the rulesets mean" }
        dl.rulesets {
            dt { "Standard" }
            dd { "Current game, all expansions unlocked." }
            dt { "Timelocked Progression" }
            dd { "Starts at launch and unlocks expansions on a timer." }
            dt { "PoP-Locked Progression" }
            dd { "Timelocked, stopped for good at Planes of Power." }
            dt { "Level Locked Progression" }
            dd { "Unlocks as the server's players reach set levels." }
            dt { "Evolving Progression" }
            dd { "Unlocks on a schedule with rules that change along the way." }
            dt { "Players' Choice Progression" }
            dd { "Players vote on the rules. Frostreaver voted for randomized loot, so its \
                  drops are filed with the randomized servers." }
            dt { "Resource Hunter Progression" }
            dd { "Unlocks by gathering instead of time." }
            dt { "Randomized Loot" }
            dd { "Rare and raid NPCs drop loot from similar-level NPCs in the same \
                  expansion. Drops here only apply to randomized servers." }
            dt { "Roleplaying Preferred" }
            dd { "Firiona Vie. Free trade server." }
            dt { "PvP" }
            dd { "Players can attack each other. Drops are the same." }
            dt { "European" }
            dd { "A standard server hosted for European play." }
        }

    }
}

/// A spell's description as its card reads it, placeholders filled.
pub fn spell_description(p: &SpellPage) -> String {
    let d = spells::duration(p.duration_formula, p.duration_ticks);
    spells::render_named(&p.description, &p.effects, d, &p.refs, quoted(p), &p.named)
}

pub fn spell_tooltip(p: &SpellPage) -> Markup {
    let d = spells::duration(p.duration_formula, p.duration_ticks);
    let described =
        spells::render_named(&p.description, &p.effects, d, &p.refs, quoted(p), &p.named);
    html! {
        .tt.tt-spell {
            .tt-title { (p.name) }
            .tt-body {
                .tt-head {
                    (spell_icon(p.icon))
                    div {
                        .tt-name { (p.name) }
                        .tt-sub {
                            @if p.classes.is_empty() {
                                span.unknown { "no class can cast it" }
                            } @else {
                                @for (i, (c, lv)) in p.classes.iter().enumerate() {
                                    @if i > 0 { " · " }
                                    (c) " " span.unknown { (lv) }
                                }
                            }
                        }
                        // How the client's own browser files it. Worth
                        // showing because it is the game's own answer to
                        // "what kind of spell is this", which nothing else
                        // on the card says.
                        @if !p.category.is_empty() {
                            .tt-sub {
                                span.unknown { (p.category) }
                                @if !p.subcategory.is_empty() && p.subcategory != p.category {
                                    span.unknown { " · " (p.subcategory) }
                                }
                            }
                        }
                    }
                }

                @if !described.is_empty() {
                    hr.tt-rule;
                    .tt-desc { (described) }
                }

                hr.tt-rule;
                .tt-grid {
                    // A discipline spends endurance and reads mana zero, so
                    // the row said "Mana: none" for all of them and never
                    // mentioned what they actually cost.
                    @if p.endurance > 0 || p.discipline > 0 {
                        span.l { "Endurance:" }
                        span.v {
                            @if p.endurance > 0 { (fmt::count(p.endurance.max(0) as u64)) }
                            @else { span.unknown { "none" } }
                        }
                    } @else {
                        span.l { "Mana:" }
                        span.v {
                            @if p.mana > 0 { (fmt::count(p.mana.max(0) as u64)) }
                            @else { span.unknown { "none" } }
                        }
                    }
                    span.l { "Cast time:" } span.v { (spells::seconds(p.cast_ms)) }
                    @if p.recast_ms > 0 {
                        span.l { "Recast:" } span.v { (spells::seconds(p.recast_ms)) }
                    }
                    span.l { "Duration:" } span.v { (d.text()) }
                    span.l { "Target:" }
                    span.v { (decoded(spells::target(p.target), p.target)) }
                    @if p.range > 0 {
                        span.l { "Range:" }
                        span.v {
                            (p.range)
                            @if p.aoe_range > 0 { " · area " (p.aoe_range) }
                        }
                    }
                    @if !p.teleport_zone.is_empty() {
                        span.l { "Sends you to:" }
                        span.v {
                            // The client's shortname. `same` and `bind` are
                            // the two that are not places: one moves you
                            // within the zone you are in, the other to
                            // wherever you are bound.
                            @match p.teleport_zone.as_str() {
                                "same" => "somewhere in the same zone",
                                "bind" => "your bind point",
                                z => (z),
                            }
                        }
                    }
                    @if p.timer_id > 0 {
                        span.l { "Reuse timer:" }
                        span.v {
                            (p.timer_id)
                            " " span.unknown { "shared with other spells on it" }
                        }
                    }
                    span.l { "Resisted by:" }
                    span.v { (decoded(spells::resist(p.resist), p.resist)) }
                    @if let Some(sk) = spells::skill(p.skill) {
                        span.l { "Skill:" } span.v { (sk) }
                    }
                }
            }
        }
    }
}

pub fn spell(p: &SpellPage, history: &[eqdb_core::store::SpellChange]) -> Markup {
    html! {
        h1 { (p.name) }
        p.sub { "spell " (p.id) }

        // The same card the item pages use, in place of a table of the same
        // nine facts. A reader who has learned to read one tooltip should not
        // have to learn a second layout for the same kind of object.
        (spell_tooltip(p))

        @if !p.items.is_empty() {
            h2 { "How you get it" }
            @if !p.items.scrolls.is_empty() {
                ul {
                    @for item in &p.items.scrolls {
                        li {
                            a href=(item_url(item)) { (item) }
                            " " span.unknown { "scribes it" }
                        }
                    }
                }
            }
            @if !p.items.effects.is_empty() {
                ul {
                    @for e in &p.items.effects {
                        li {
                            a href=(item_url(&e.item)) { (e.item) }
                            " " span.tag { (e.kind) }
                            @if !e.detail.is_empty() { " " span.unknown { (e.detail) } }
                        }
                    }
                }
            }
        }

        @if !p.reagents.is_empty() {
            h2 { "Components" }
            ul {
                @for (r, name) in p.reagents.iter().zip(p.reagent_names.iter()) {
                    li {
                        @if r.count > 1 { (r.count) " × " }
                        @match name {
                            // The id is only a name once an inventory dump has
                            // taught eqdb what it is. Until then it stays a
                            // number rather than becoming a guess.
                            Some(n) => a href=(item_url(n)) { (n) },
                            None => span.unknown { "item " (r.item_id) },
                        }
                        @if !r.consumed { " " span.tag { "not consumed" } }
                    }
                }
            }
        }

        // Only where ranks exist. Legends writes a spell's rank into its
        // name the way it writes a grade into an item's, and classic
        // EverQuest does neither — the note explains a mechanic that game
        // does not have, on a page about one of its spells.

        @if !p.effects.is_empty() {
            h2 { "Effects" }
            .wrap {
                table {
                    thead { tr {
                        th.num { "Slot" } th { "Affect" } th.num { "Base" }
                        th.num { "Max" } th.num { "Formula" }
                    } }
                    tbody {
                        @for e in &p.effects {
                            tr {
                                td.num { (e.slot) }
                                td {
                                    @if e.known() { (e.name()) }
                                    @else { span.unknown { (e.name()) } }
                                }
                                td.num { (e.base) }
                                td.num { @if e.max == 0 { "" }
                                         @else { (e.max) } }
                                td.num { span.unknown { (e.calc) } }
                            }
                        }
                    }
                }
            }
        }

        // The progression this belongs to. The thing a reader actually wants
        // from a spell page after the numbers: what comes before it and what
        // replaces it.
        @if p.line_members.len() > 1 {
            h2 { "Spell line" }
            p.sub {
                (p.line_members.len()) " ranks, in the order the game numbers them"
            }
            ul.spells {
                @for (id, name, level) in &p.line_members {
                    li {
                        span {
                            @if *id == p.id {
                                strong { (name) }
                            } @else {
                                a href=(spell_url(*id)) { (name) }
                            }
                            " "
                            @if *level > 0 {
                                span.unknown { "level " (level) }
                            } @else {
                                span.unknown { "no class learns it" }
                            }
                        }
                    }
                }
            }
        }

        // Every item that carries this spell, behind the catalogue's own
        // gate: an item nobody here has met does not appear, so a spell page
        // cannot be used to enumerate items the item pages will not show.
        @if !p.on_items.is_empty() {
            h2 { "Items with this effect" }
            p.sub {
                @if p.on_items_total as usize > p.on_items.len() {
                    "Showing " (p.on_items.len()) " of "
                    (fmt::count(p.on_items_total.max(0) as u64)) " items"
                } @else {
                    (fmt::count(p.on_items.len() as u64)) " item"
                    @if p.on_items.len() != 1 { "s" }
                }
                " on file carrying it."
            }
            ul.spells {
                @for (name, kind) in &p.on_items {
                    li {
                        span {
                            a href=(item_url(name)) { (name) }
                            " " span.unknown { (kind) }
                        }
                    }
                }
            }
        }

        @if !p.messages.is_empty() {
            h2 { "What you see" }
            .wrap {
                table {
                    tbody {
                        @for (k, v) in &p.messages {
                            (fact(message_label(k), html! { (v) }))
                        }
                    }
                }
            }
        }

        // What patches have done to it. Last, because it is the spell's past
        // and everything above it is its present. Empty until a patch has
        // been compared, and for every spell no patch has touched.
        (spell_history(history))
    }
}

/// A spell's own history, for its page.
fn spell_history(rows: &[eqdb_core::store::SpellChange]) -> Markup {
    html! {
        @if !rows.is_empty() {
            h2 { "History" }
            .wrap {
                table {
                    thead { tr { th { "Patch" } th { "Field" } th { "What moved" } } }
                    tbody {
                        @for r in rows {
                            tr {
                                td { a href=(format!("/patch/{}", enc(&r.date))) { (r.date) } }
                                td { span.unknown { (r.field) } }
                                td { (r.said) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A decoded value, or the raw number when nobody has confirmed what it means.
fn decoded(name: Option<&str>, raw: i64) -> Markup {
    html! {
        @match name {
            Some(n) => (n),
            None => span.unknown { (raw) " (undecoded)" },
        }
    }
}

fn message_label(key: &str) -> &'static str {
    match key {
        "cast_self" => "You cast it",
        "cast_other" => "Somebody else casts it",
        "landed_self" => "It lands on you",
        "landed_other" => "It lands on somebody else",
        "gone" => "It wears off",
        _ => "Message",
    }
}

/// One label-and-value row of a fact table.
fn fact(label: &str, value: Markup) -> Markup {
    html! {
        tr {
            th style="width:11em;text-align:left;color:var(--dim);font-weight:500" { (label) }
            td { (value) }
        }
    }
}

pub fn faction_list(rows: &[FactionSummary]) -> Markup {
    html! {
        h1 { "Factions" }
        @if rows.is_empty() {
            (empty("No factions on file for this game."))
        } @else {
            .wrap {
                table {
                    thead { tr {
                        th { "Faction" } th { "Where" } th.num { "Starts adjusted" }
                        th.num { "Creatures" } th.num { "Turn-ins" }
                        th.num { "Raise it" } th.num { "Lower it" } th.num { "Kills seen" }
                    } }
                    tbody {
                        @for f in rows {
                            tr {
                                td {
                                    // Every row links. A faction page is built
                                    // from the client's table as well as from
                                    // what a log saw, so the 619 nothing has
                                    // moved have a page too — floor, ceiling,
                                    // window and where they sit in the graph.
                                    a href=(faction_url(&f.name)) { (f.name) }
                                    @if !f.in_catalogue {
                                        " " span.unknown { "(seen, not catalogued)" }
                                    }
                                }
                                td {
                                    @if f.category.is_empty() { "" }
                                    @else { (f.category) }
                                }
                                // How many races, classes and deities begin
                                // with standing already adjusted. The client
                                // knows this for every faction; no amount of
                                // play produces it.
                                td.num { @if f.affects == 0 { "" }
                                         @else { (f.affects) } }
                                td.num { @if f.creatures == 0 { "" }
                                         @else { (f.creatures) } }
                                td.num { @if f.items == 0 { "" }
                                         @else { (f.items) } }
                                td.num { @if f.raises == 0 { "" }
                                         @else { span style="color:var(--green)" { (f.raises) } } }
                                td.num { @if f.lowers == 0 { "" }
                                         @else { span style="color:var(--red)" { (f.lowers) } } }
                                td.num { @if f.kills == 0 { "" }
                                         @else { (fmt::count(f.kills)) } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One faction, from the client's table and from what a log saw.
///
/// The two halves are independent and the page says which is which. 619 of
/// the 624 factions the client names have never been seen to move, and they
/// still have a floor, a ceiling, a window and a place in the graph -- so the
/// page exists for those, and the observed tables simply do not appear.
pub fn faction(
    name: &str,
    facts: Option<&FactionFacts>,
    rows: &[FactionRow],
    quests: &[QuestView],
    turnins: &[TurnInRow],
) -> Markup {
    // Both halves, so the count above the page agrees with the tables on it.
    let raise = rows.iter().filter(|r| r.peak() > 0).count()
        + turnins.iter().filter(|t| t.peak() > 0).count();
    let lower = rows.iter().filter(|r| r.peak() < 0).count()
        + turnins.iter().filter(|t| t.peak() < 0).count();
    let observed = !rows.is_empty() || !turnins.is_empty();
    html! {
        h1 { (name) }
        p.sub {
            @if let Some(f) = facts {
                @if !f.category.is_empty() { (f.category) " · " }
                (f.floor) " to " (f.ceiling)
                @if observed { " · " }
            }
            @if observed {
                (raise) " raise it, " (lower) " lower it"
            } @else if facts.is_some() {
                span.unknown { "nothing observed against it yet" }
            }
        }

        @if let Some(f) = facts {
            @let groups = [
                ("Where your race starts you", &f.by_race),
                ("Where your class starts you", &f.by_class),
                ("Where your deity starts you", &f.by_deity),
            ];
            @if groups.iter().any(|(_, g)| !g.is_empty()) {
                h2 { "Where you start" }
                p.sub {
                    "Starting faction adjustments by race, class and deity."
                }
                @for (title, group) in groups {
                    @if !group.is_empty() {
                        h3 { (title) }
                        (faction_edges(group))
                    }
                }
            }
        }

        @if !quests.is_empty() {
            h2 { "Quests that touch it" }
            ul {
                @for q in quests {
                    li {
                        a href=(quest_url(q)) { (quests::split(&q.name).title) }
                        @if !q.reward.is_empty() { " " span.unknown { "(" (q.reward) ")" } }
                    }
                }
            }
        }

        @if !turnins.is_empty() { (turnin_block(turnins, TurnInBy::Faction)) }

        @if !observed {
            (empty(if facts.is_some() {
                "No faction hits recorded yet."
            } else {
                "Nothing on file moves this faction."
            }))
        } @else if !rows.is_empty() {
            (faction_block(rows, false))
        }
    }
}

/// One group of starting modifiers.
///
/// Ordered worst-first by the store, because a -1000 is the fact somebody
/// came for and a -50 is noise beside it. A name the client's string table
/// does not carry is shown as its number rather than dropped: the modifier
/// applies either way.
fn faction_edges(edges: &[FactionEdge]) -> Markup {
    html! {
        .wrap {
            table {
                thead { tr { th { "Who" } th.num { "Starts at" } } }
                tbody {
                    @for e in edges {
                        tr {
                            td {
                                @if e.name.is_empty() {
                                    span.unknown { (e.kind) " " (e.id) }
                                } @else {
                                    (e.name)
                                }
                            }
                            td.num {
                                @if e.adjust < 0 {
                                    span style="color:var(--red)" { (e.adjust) }
                                } @else if e.adjust > 0 {
                                    span style="color:var(--green)" { "+" (e.adjust) }
                                } @else {
                                    span.unknown { "0" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A quest's level range, as the notes state it ("Levels 115-200").
fn quest_levels(q: &QuestView) -> Option<String> {
    q.notes.split("\n\n").find_map(|p| {
        let p = p.trim();
        p.strip_prefix("Levels ").or_else(|| p.strip_prefix("Level ")).and_then(|r| {
            r.chars().all(|c| c.is_ascii_digit() || c == '-').then(|| r.to_string())
        })
    })
}

/// Whether a quest matches the list's search: its name, zone, expansion,
/// giver, reward, steps or notes, ignoring case.
pub fn quest_matches(q: &QuestView, needle: &str) -> bool {
    let n = needle.trim().to_lowercase();
    n.is_empty()
        || [&q.name, &q.zone, &q.expansion, &q.giver, &q.reward, &q.notes]
            .iter()
            .any(|f| f.to_lowercase().contains(&n))
        || q.steps.iter().any(|s| s.to_lowercase().contains(&n))
}

/// The page anchor for an expansion's section.
pub fn expansion_anchor(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("x-{}", s.trim_matches('-'))
}

/// Quests by expansion, newest first, then by zone, with a search.
///
/// `quests` is everything published; `q` narrows it. Expansions are in
/// release order from the newest, because that is where a player reading a
/// quest list is most likely to be; a quest with no known expansion, and a
/// zone nobody recorded, come last rather than first.
pub fn quest_list(quests: &[QuestView], q: &str, zones_open: bool) -> Markup {
    let shown: Vec<&QuestView> = quests.iter().filter(|x| quest_matches(x, q)).collect();
    // expansion (newest first, unknown last) -> zone (A-Z, unknown last).
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<(i64, String), BTreeMap<(bool, String), Vec<&QuestView>>> =
        BTreeMap::new();
    for x in &shown {
        let order = if x.expansion.is_empty() { i64::MAX } else { -x.expansion_order };
        groups
            .entry((order, x.expansion.clone()))
            .or_default()
            .entry((x.zone.is_empty(), x.zone.to_lowercase()))
            .or_default()
            .push(x);
    }
    html! {
        h1 { "Quests" }
        p.sub {
            (shown.len()) " quest" @if shown.len() != 1 { "s" }
            @if !q.trim().is_empty() { " matching “" (q) "” of " (quests.len()) }
            " in " (groups.len()) " expansion" @if groups.len() != 1 { "s" }
        }
        form.filters action="/quests" method="get" {
            input type="search" name="q" value=(q)
                  placeholder="quest, zone, NPC, reward…";
            " " button type="submit" { "Search" }
            @if !q.trim().is_empty() { " " a href="/quests" { "clear" } }
        }
        @if quests.is_empty() {
            (empty("No quests on file for this game yet."))
        } @else if shown.is_empty() {
            (empty("No quest matches that. Try a zone, an NPC or part of a step."))
        } @else {
            // A row of the expansions on the page, to jump down to.
            p.jump {
                @for (_, exp) in groups.keys() {
                    a.tag href={ "#" (expansion_anchor(exp)) } {
                        @if exp.is_empty() { "Expansion unknown" } @else { (exp) }
                    }
                    " "
                }
            }
            @for ((_, exp), zones) in &groups {
                @let n: usize = zones.values().map(Vec::len).sum();
                h2.expansion id=(expansion_anchor(exp)) {
                    @if exp.is_empty() { "Expansion unknown" } @else { (exp) }
                    " " span.unknown { (n) }
                }
                @for ((_, _), rows) in zones {
                    @let zone = &rows[0].zone;
                    h3.zone {
                        @if zone.is_empty() { span.unknown { "Zone not recorded" } }
                        @else if zones_open { a href=(zone_url(zone)) { (zone) } }
                        @else { (zone) }
                    }
                    .wrap {
                        table.quests {
                            thead { tr {
                                th { "Quest" } th { "" } th.num { "Levels" }
                                th.num { "Steps" } th { "Reward" }
                            } }
                            tbody {
                                @for x in rows {
                                    tr {
                                        td {
                                            // The whole name: split at " - ", "A Simple
                                            // Task - Level 85" read "Level 85 · A Simple
                                            // Task", and a list sorts better whole.
                                            a href=(quest_url(x)) { (x.name) }
                                            @if !x.giver.is_empty() {
                                                br; span.unknown { (x.giver) }
                                            }
                                        }
                                        td {
                                            (tracking_tag(x))
                                            " " (kind_pill(x))
                                        }
                                        td.num {
                                            @match quest_levels(x) {
                                                Some(l) => (l),
                                                None => "",
                                            }
                                        }
                                        td.num {
                                            @if x.steps.is_empty() { "" }
                                            @else { (x.steps.len()) }
                                        }
                                        td {
                                            @if x.reward.is_empty() { "" }
                                            @else { (x.reward) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Where to find an NPC, for a line that already names it: the zone and
/// /loc of each spawn point, the quest's own zone first. A name with more
/// than three spawn points there -- "a gnoll" -- says how many instead,
/// because a list of thirty locs does not tell anybody where to go.
///
/// `strict` keeps only that zone and its instances: a name picked out of a
/// step's prose ("Make Platinum-Bladed Long Spear") is only an NPC when it is
/// somebody in the quest's own zone. A giver or merchant is named outright,
/// so it may be found anywhere.
pub fn npc_where(spots: &[NpcSpot], name: &str, prefer_zone: &str, strict: bool)
    -> Option<Markup> {
    let k = eqdb_core::store::key(name);
    let all: Vec<&NpcSpot> = spots.iter().filter(|s| s.name_key == k).collect();
    let here: Vec<&NpcSpot> = all.iter().copied()
        .filter(|s| s.zone.eq_ignore_ascii_case(prefer_zone)).collect();
    let near: Vec<&NpcSpot> = all.iter().copied()
        .filter(|s| !prefer_zone.is_empty() && zone_core(&s.zone) == zone_core(prefer_zone))
        .collect();
    let pick = if !here.is_empty() { here } else if !near.is_empty() || strict { near } else { all };
    if pick.is_empty() {
        return None;
    }
    let mut zones: Vec<&str> = pick.iter().map(|s| s.zone.as_str()).collect();
    zones.dedup();
    Some(html! {
        span.whereis {
            @if pick.len() > 3 {
                (pick.len()) " spawn points in " (zones.join(", "))
            } @else {
                @for (i, s) in pick.iter().enumerate() {
                    @if i > 0 { " · " }
                    @if i == 0 || s.zone != pick[i - 1].zone { (s.zone) " " }
                    span.loc { "/loc " (eqdb_core::store::loc_text(s.x, s.y, s.z)) }
                }
            }
        }
    })
}

/// A zone's name without its epithet or instance: "Serendyl, Plane of Luck"
/// and "Plane of Luck: Test of Fate" are both "plane of luck".
fn zone_core(z: &str) -> String {
    let after = z.rsplit(", ").next().unwrap_or(z);
    after.split(':').next().unwrap_or(after).trim().to_lowercase()
}

/// The NPCs a line of text names, longest name first so "Channeler Olaemos"
/// wins over a shorter name inside it. Matched on whole words, and only
/// names of five letters or more, so "Ro" and "Sky" do not turn up in prose.
pub fn npcs_named_in<'a>(text: &str, spots: &'a [NpcSpot]) -> Vec<&'a str> {
    let hay = format!(" {} ", text.to_lowercase().replace('_', " "));
    let mut names: Vec<&str> = spots.iter().map(|s| s.name.as_str()).collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names.dedup();
    let mut found: Vec<&str> = Vec::new();
    for n in names {
        if n.len() < 5 {
            continue;
        }
        let needle = n.to_lowercase();
        let hit = hay.match_indices(&needle).any(|(i, _)| {
            let before = hay[..i].chars().last().is_some_and(|c| !c.is_alphanumeric());
            let after = hay[i + needle.len()..].chars().next().is_some_and(|c| !c.is_alphanumeric());
            before && after
        });
        if hit && !found.iter().any(|f| f.to_lowercase().contains(&needle)) {
            found.push(n);
        }
    }
    found
}

/// A quest's notes, split into the story it tells and the facts the importer
/// writes after it: the mission's instance, its levels, its time limit.
struct QuestNotes<'a> {
    story: Vec<&'a str>,
    instance: Option<&'a str>,
    levels: Option<&'a str>,
    time_limit: Option<&'a str>,
    /// "Mercenary of Amaranth, Plane of Love": the achievements that count it.
    achievements: Vec<&'a str>,
}

fn quest_notes(notes: &str) -> QuestNotes<'_> {
    let mut n = QuestNotes { story: Vec::new(), instance: None, levels: None, time_limit: None,
        achievements: Vec::new() };
    for para in notes.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(rest) = para.strip_prefix("Mission (shared task)") {
            let z = rest.trim_start_matches(':').trim();
            if !z.is_empty() { n.instance = Some(z); }
        } else if para.starts_with("Levels ") || para.starts_with("Level ") {
            n.levels = Some(para.split_once(' ').map(|x| x.1).unwrap_or(para));
        } else if para.starts_with("Tags: ") {
            // Shown as pills beside the type.
        } else if let Some(a) = para.strip_prefix("Achievement: ") {
            n.achievements.push(a);
        } else if let Some(t) = para.strip_prefix("Time limit ") {
            n.time_limit = Some(t);
        } else {
            n.story.push(para);
        }
    }
    n
}

/// Quest-page extras from the collector: each kill step's creatures with
/// counts, their map layers, and the NPCs steps name.
pub struct QuestExtras<'a> {
    pub locs: &'a [TaskLocation],
    pub map: Option<(&'a str, &'a str)>,
    pub kills: &'a [(u32, String, Vec<(String, u32)>)],
    pub layers: &'a [KillLayer],
    pub step_npcs: &'a [(u32, String)],
    /// Each counted creature's level range, by name ("127–128").
    pub levels: &'a [(String, String)],
}

/// A step's text with the NPCs it names linked to their pages.
fn link_names(text: &str, names: &[&str]) -> Markup {
    let low = text.to_ascii_lowercase();
    // (start, end, name) of each first match, in order, not overlapping.
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for n in names {
        let nl = n.to_ascii_lowercase();
        if nl.is_empty() { continue; }
        if let Some(i) = low.find(&nl) {
            let e = i + nl.len();
            if text.is_char_boundary(i) && text.is_char_boundary(e)
                && !hits.iter().any(|(a, b)| i < *b && e > *a) {
                hits.push((i, e));
            }
        }
    }
    hits.sort_unstable();
    let mut at = 0;
    html! {
        @for (i, e) in &hits {
            (&text[at..*i])
            a href=(npc_url(&text[*i..*e])) { (&text[*i..*e]) }
            @let _ = { at = *e; };
        }
        (&text[at..])
    }
}

pub fn quest(q: &QuestView, turnins: &[TurnInRow], spots: &[NpcSpot],
    chests: &[ChestDrop], x: &QuestExtras) -> Markup {
    let (locs, map) = (x.locs, x.map);
    let name = quests::split(&q.name);
    let loot = quest_chests(q, chests);
    let notes = quest_notes(&q.notes);
    html! {
        @if let Some(series) = &name.series {
            p.sub.series { (series) }
        }
        h1 { (name.title) }

        // What the quest says about itself, then the facts about it.
        @for para in &notes.story { p.lead { (para) } }

        dl.questinfo {
            dt { "Type" }
            dd { (tracking_tag(q)) " " (kind_pill(q)) }
            @if !q.expansion.is_empty() {
                dt { "Expansion" }
                dd {
                    a href={ "/quests#" (expansion_anchor(&q.expansion)) } { (q.expansion) }
                }
            }
            @if !q.zone.is_empty() {
                dt { "Zone" }
                dd { a href=(zone_url(&q.zone)) { (q.zone) } }
            }
            @if let Some(i) = notes.instance {
                dt { "Instance" }
                dd { (i) }
            }
            @if !q.giver.is_empty() {
                dt { "Given by" }
                dd {
                    a href=(npc_url(&q.giver)) { (q.giver) }
                    @if let Some(w) = npc_where(spots, &q.giver, &q.zone, false) {
                        br; (w)
                    }
                }
            }
            @if let Some(l) = notes.levels {
                dt { "Levels" }
                dd { (l) }
            }
            @if let Some(t) = notes.time_limit {
                dt { "Time limit" }
                dd { (t) }
            }
            @if !notes.achievements.is_empty() {
                dt { @if notes.achievements.len() > 1 { "Achievements" } @else { "Achievement" } }
                dd { @for (i, a) in notes.achievements.iter().enumerate() {
                    @if i > 0 { br; } (a)
                } }
            }
            @if !q.classes.is_empty() {
                dt { "Classes" }
                dd { @for c in &q.classes { span.tag { (c) } " " } }
            }
            @if !q.reward.is_empty() {
                dt { "Reward" }
                dd { (q.reward) }
            }
        }

        // The tracking note and the hand-written note both lived here. The
        // first restated the tag beside the title — "no task" and then a
        // paragraph explaining what no task means — and the second explained
        // where the walkthrough came from on every page that had one. Both
        // are still facts; `source` and `task` are on the row and the tag is
        // in the header. Neither needed a paragraph.

        // What finishing it completes. Only shown when the client's own table
        // has exactly one achievement by that name — see QuestView — so this
        // never links into nothing. There is no achievement page to link to,
        // so it points at the list with the name searched for.
        @if !q.achievement.is_empty() {
            h2 { "Completes" }
            p {
                a href={ "/achievements?q=" (enc(&q.achievement)) } {
                    (q.achievement)
                }
                @if q.achievement_points > 0 {
                    " " span.unknown { (q.achievement_points) " pts" }
                }
            }
        }

        @if !q.start.is_empty() {
            h2 { "Starting it" }
            p { (q.start) }
        }

        @if !q.steps.is_empty() {
            h2 { "Steps" }
            ol {
                @for (n, s) in q.steps.iter().enumerate() {
                    li {
                        @let named: Vec<&str> = x.step_npcs.iter()
                            .filter(|(st, _)| *st as usize == n + 1).map(|(_, m)| m.as_str()).collect();
                        (link_names(s, &named))
                        @if let Some((_, _, by)) = x.kills.iter().find(|(st, _, _)| *st as usize == n + 1) {
                            @if !by.is_empty() {
                                br;
                                span.unknown { "Counts: " }
                                @for (i, (npc, c)) in by.iter().enumerate() {
                                    @if i > 0 { ", " }
                                    a href=(npc_url(npc)) { (npc) }
                                    @if let Some((_, lv)) = x.levels.iter().find(|(n, _)| n.eq_ignore_ascii_case(npc)) {
                                        " " span.lvl { "lvl " (lv) }
                                    }
                                    " " span.unknown { "(" (c) ")" }
                                }
                            }
                        }
                        @let here: Vec<&TaskLocation> = locs.iter()
                            .filter(|l| l.step as usize == n + 1).collect();
                        @if !here.is_empty() {
                            br;
                            span.unknown { "Done at " }
                            @if here[0].zone != q.zone { (here[0].zone) " " }
                            (loc_list(&here))
                        }
                        @for n in npcs_named_in(s, spots) {
                            @if let Some(w) = npc_where(spots, n, &q.zone, true) {
                                br; span.unknown { (n) ": " } (w)
                            }
                        }
                    }
                }
            }
        }

        @if let Some((zone, svg)) = map {
            @let shown: Vec<TaskLocation> = locs.iter().filter(|l| l.zone == zone).cloned().collect();
            h2 { "Map" }
            @if !shown.is_empty() {
                p.sub {
                    a href=(task_map_url(zone)) { "All quest steps in " (zone) }
                }
            }
            (task_map(svg, &shown, false, x.layers))
        }

        @if !q.items.is_empty() {
            h2 { "Quest items" }
            ul {
                @for i in &q.items {
                    li {
                        // The entry is prose ("Metal Bits ×400"); the link is
                        // on the item, the count stays as written.
                        @let item = i.split(['×', 'x']).next().unwrap_or(i).trim();
                        a href=(item_url(item)) { (item) }
                        @if i.len() > item.len() { " " span.unknown { (i[item.len()..].trim()) } }
                    }
                }
            }
        }

        @if !loot.is_empty() { (chest_block(&loot)) }

        // What the walkthrough above cannot tell you: which of the accepted
        // items is actually worth carrying back.
        @if !turnins.is_empty() { (turnin_block(turnins, TurnInBy::Npc)) }

        @if !q.dialogue.is_empty() {
            h2 { "What was said" }
            .wrap {
                table {
                    thead { tr { th { "Speaker" } th { "Line" } } }
                    tbody {
                        @for l in &q.dialogue {
                            tr {
                                td { strong { (l.speaker) } }
                                td { (l.text) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Every patch that has been compared.
///
/// One row a patch day, which is why this is a plain table and not the card
/// grid the other list pages use: there are a handful of these where there are
/// thousands of spells, and the interesting column is what moved rather than
/// the name.
pub fn patch_list(rows: &[eqdb_core::store::PatchView]) -> Markup {
    html! {
        h1 { "Patches" }
        p.sub {
            (rows.len()) " patch" @if rows.len() != 1 { "es" } " compared"
        }


        @if rows.is_empty() {
            (empty("No patch has been compared yet."))
        } @else {
            .wrap {
                table {
                    thead {
                        tr {
                            th { "Patch" } th { "Files" } th { "Spells" } th { "What moved" }
                        }
                    }
                    tbody {
                        @for p in rows {
                            tr {
                                td { a href=(format!("/patch/{}", enc(&p.date))) { (p.date) } }
                                td { (fmt::count(p.files_changed as u64)) }
                                td { (fmt::count(p.spells_touched() as u64)) }
                                td {
                                    @if p.is_quiet() {
                                        span.unknown { "nothing eqdb reads" }
                                    } @else {
                                        (patch_summary(p))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The counts, as a sentence, for a row that has any.
fn patch_summary(p: &eqdb_core::store::PatchView) -> Markup {
    let parts: Vec<String> = [
        (p.changed.len(), "changed"),
        (p.added.len(), "added"),
        (p.removed.len(), "removed"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, word)| format!("{} {}", fmt::count(*n as u64), word))
    .collect();
    html! { (parts.join(", ")) }
}

/// One patch.
/// One group of a patch's renders: its heading, whether it is drawn wide
/// (zones), and each picture as `(src, title, note)`.
pub struct MediaGroup {
    pub title: String,
    pub wide: bool,
    pub items: Vec<(String, String, String)>,
}

pub fn patch(p: &eqdb_core::store::PatchView, media: &[MediaGroup]) -> Markup {
    html! {
        h1 { "Patch " (p.date) }
        p.sub {
            (fmt::count(p.files_changed as u64)) " file" @if p.files_changed != 1 { "s" } " moved"
            @if p.files_added > 0 { " · " (fmt::count(p.files_added as u64)) " added" }
            @if p.files_removed > 0 { " · " (fmt::count(p.files_removed as u64)) " removed" }
            @if !p.previous.is_empty() {
                " · " span.unknown { "against " (p.previous) }
            }
        }

        // What the patch added to the art, drawn from the client's own files
        // by tools/render-patch-media.py. Before the spell tables: it is the
        // part of the diff a reader can see. Each picture opens full size.
        @for g in media {
            h2 { (g.title) }
            div class=(if g.wide { "models wide" } else { "models" }) {
                @for (src, title, note) in &g.items {
                    figure.model {
                        a href=(src) { img src=(src) alt=(title) loading="lazy"; }
                        figcaption {
                            (title)
                            @if !note.is_empty() { " " span.unknown { (note) } }
                        }
                    }
                }
            }
        }

        @if !p.changed.is_empty() {
            h2 { "Changed" }
            .wrap {
                table {
                    thead { tr { th { "Spell" } th { "What moved" } } }
                    tbody {
                        @for (id, name, changes) in &p.changed {
                            tr {
                                td { a href=(spell_url(*id as u32)) { (name) } }
                                td {
                                    @for (i, (field, said)) in changes.iter().enumerate() {
                                        @if i > 0 { br; }
                                        span.unknown { (field) " " }
                                        (said)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        @if !p.added.is_empty() {
            h2 { "Added" }
            ul {
                @for (id, name) in &p.added {
                    li { a href=(spell_url(*id as u32)) { (name) } }
                }
            }
        }

        @if !p.removed.is_empty() {
            h2 { "Removed" }
            ul {
                // Still linked. A spell the game withdrew keeps its page here
                // for as long as a client file describing it was read, and
                // that is exactly when somebody wants to look it up.
                @for (id, name) in &p.removed {
                    li { a href=(spell_url(*id as u32)) { (name) } }
                }
            }
        }

        @if p.is_quiet() {
            (empty("No spell changed in a way this site reads."))
        }

    }
}

/// What this host records, and the one part of it nobody could guess.
///
/// eqdb is served as an API and an embed target more than as a site people
/// browse — of forty thousand requests in the access log, thirty-five
/// thousand are spell URLs and a hundred are the front page. So this says
/// less about "which pages are read", which is close to meaningless here,
/// and more about the fact that logs exist at all.
///
/// The embed paragraph is the reason the page is worth writing. A reader of
/// hammackj.com who never comes here still causes a request to this host,
/// because the blog embeds spell cards from it. They cannot know that from
/// either site unless one of them says so.
pub fn privacy() -> Markup {
    html! {
        h1 { "Privacy" }

        h2 { "Analytics" }
        p {
            "None. No tracking scripts, no advertising, and nothing loaded from other \
             sites. Viewing a page only contacts this server."
        }

        h2 { "Cookies" }
        p {
            "One, set only if you pick a server from the server picker. It stores the \
             server name and nothing else. It is "
            code { "HttpOnly" }
            ". The site works the same without it."
        }

        h2 { "Server logs" }
        p {
            "Standard access logs record IP address, page requested and user agent. They \
             are kept for a limited time for security, debugging and traffic counts, \
             including country."
        }
        p {
            "Country is worked out from the IP address, then the address is discarded. \
             No city or finer location. Small counts are grouped so no single visitor \
             stands out. No profiles are built."
        }

        h2 { "Embeds" }
        p {
            "Spell cards from this site appear on "
            a href="https://hammackj.com" { "hammackj.com" }
            ". Reading one of those pages loads the card from this server, so this \
             server sees your IP address and user agent for that request. Both sites are \
             run by the same person."
        }

        h2 { "Not collected" }
        ul {
            li { "No accounts or logins." }
            li { "No names, addresses or email addresses." }
            li { "No payments. Nothing is sold and there are no ads." }
            li { "Nothing is sold or given to third parties." }
        }

        h2 { "Contributions" }
        p {
            "Data comes from log files contributors send in. A contribution includes a \
             contributor name, the character and server names (public in game), and what \
             was seen. It does not include file paths. There is no upload form."
        }

        h2 { "Questions" }
        p {
            a href="mailto:privacy@hammackj.com" { "privacy@hammackj.com" }
        }
    }
}

pub fn not_found(what: &str) -> Markup {
    html! {
        h1 { "Not on file" }
        p.sub { (what) }
        p {
            "It may not have been seen yet."
        }
        p { a href="/" { "← back to the front" } }
    }
}

// --- AAs from the game ---------------------------------------------------------
//
// The collector's `aa` records, named from the client's dbstr: one row per
// ability with the ranks seen so far. Pages are addressed by the ability's
// name, which is what the video guides link to, so an address stays put when
// a later login fills in more ranks.

use eqdb_core::store::AaAbility;

/// The classes in the client's bit order: bit n is class n.
pub const AA_CLASSES: [(&str, &str, &str); 16] = [
    ("Warrior", "warrior", "WAR"), ("Cleric", "cleric", "CLR"),
    ("Paladin", "paladin", "PAL"), ("Ranger", "ranger", "RNG"),
    ("Shadow Knight", "shadowknight", "SHD"), ("Druid", "druid", "DRU"),
    ("Monk", "monk", "MNK"), ("Bard", "bard", "BRD"),
    ("Rogue", "rogue", "ROG"), ("Shaman", "shaman", "SHM"),
    ("Necromancer", "necromancer", "NEC"), ("Wizard", "wizard", "WIZ"),
    ("Magician", "magician", "MAG"), ("Enchanter", "enchanter", "ENC"),
    ("Beastlord", "beastlord", "BST"), ("Berserker", "berserker", "BER"),
];

/// All sixteen class bits.
const AA_ALL_CLASSES: i64 = 131070;

/// The class number (1..16) for a slug, a number, or an abbreviation.
pub fn aa_class_number(s: &str) -> Option<usize> {
    let t = s.trim().to_lowercase();
    if let Ok(n) = t.parse::<usize>() {
        return (1..=16).contains(&n).then_some(n);
    }
    AA_CLASSES.iter().position(|(full, slug, abbr)| {
        *slug == t || full.to_lowercase() == t || abbr.to_lowercase() == t
    }).map(|i| i + 1)
}

fn aa_has_class(a: &AaAbility, n: usize) -> bool {
    a.classes & (1 << n) != 0
}

fn aa_class_label(bits: i64) -> String {
    if bits & AA_ALL_CLASSES == AA_ALL_CLASSES {
        return "All classes".into();
    }
    let v: Vec<&str> = (1..=16).filter(|n| bits & (1 << n) != 0)
        .map(|n| AA_CLASSES[n - 1].2).collect();
    if v.is_empty() { "None".into() } else { v.join(" ") }
}

/// Seconds as the game's timers read: 10m, 1h 30m, 45s.
pub fn fmt_recast(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut out = Vec::new();
    if h > 0 { out.push(format!("{h}h")); }
    if m > 0 { out.push(format!("{m}m")); }
    if s > 0 { out.push(format!("{s}s")); }
    out.join(" ")
}

fn aa_top_recast(a: &AaAbility) -> i64 {
    a.ranks.last().map(|r| r.recast).unwrap_or(0)
}

fn aa_class_bar(on: Option<usize>) -> Markup {
    html! {
        p.aaclasses {
            a.tag.active[on.is_none()] href="/aa" { "All" }
            " "
            @for (i, (full, slug, _)) in AA_CLASSES.iter().enumerate() {
                a.tag.active[on == Some(i + 1)] href={ "/aa/class/" (slug) } { (full) }
                " "
            }
        }
    }
}

fn aa_table(rows: &[&AaAbility], show_classes: bool, show_tab: bool) -> Markup {
    html! {
        .wrap { table {
            thead { tr {
                th { "Ability" }
                @if show_classes { th { "Classes" } }
                @if show_tab { th { "Tab" } th { "Kind" } }
                th.num { "Ranks seen" }
                th { "Recast" }
            } }
            tbody {
                @for a in rows {
                    tr {
                        td { a href=(aa_url(&a.name)) { (a.name) } }
                        @if show_classes { td.unknown { (aa_class_label(a.classes)) } }
                        @if show_tab {
                            td { (aa_tab_name(a.r#type)) }
                            td { @if a.activated { "Activated" } @else { "Passive" } }
                        }
                        td.num { (a.ranks.len()) " of " (a.max_rank) }
                        td { (fmt_recast(aa_top_recast(a))) }
                    }
                }
            }
        } }
    }
}

/// Every AA, searchable, with a class picker.
pub fn aa_game_list(all: &[AaAbility], q: &str) -> Markup {
    let needle = q.trim().to_lowercase();
    let mut rows: Vec<&AaAbility> = all.iter()
        .filter(|a| needle.is_empty() || a.name.to_lowercase().contains(&needle))
        .collect();
    rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
    html! {
        h1 { "Alternate Advancement" }
        (aa_class_bar(None))
        form.filters action="/aa" method="get" {
            input type="search" name="q" value=(q) placeholder="ability name…";
            " " button type="submit" { "Search" }
        }
        @if needle.is_empty() {
            p.sub { "Pick a class above, or search." }
        } @else {
            p.sub { (rows.len()) " matching “" (q) "”" }
            (aa_table(&rows, true, true))
        }
    }
}

/// The AA window's tabs, by the record's `type`.
pub const AA_TABS: [(i64, &str, &str); 5] = [
    (1, "General", "general"), (2, "Archetype", "archetype"), (3, "Class", "class"),
    (4, "Special", "special"), (5, "Focus", "focus"),
];

pub fn aa_tab_name(t: i64) -> &'static str {
    AA_TABS.iter().find(|x| x.0 == t).map(|x| x.1).unwrap_or("Other")
}

/// One class's AAs by the AA window's tabs, each split activated then
/// passive, in the game's own order.
pub fn aa_game_class(all: &[AaAbility], class: usize) -> Markup {
    let (full, _, _) = AA_CLASSES[class - 1];
    let mine: Vec<&AaAbility> = all.iter().filter(|a| aa_has_class(a, class)).collect();
    let tabs: Vec<(i64, &str, &str, Vec<&AaAbility>, Vec<&AaAbility>)> = AA_TABS.iter()
        .map(|(t, name, slug)| {
            let mut act: Vec<&AaAbility> = mine.iter().copied().filter(|a| a.r#type == *t && a.activated).collect();
            let mut pas: Vec<&AaAbility> = mine.iter().copied().filter(|a| a.r#type == *t && !a.activated).collect();
            act.sort_by_key(|a| (a.order, a.id));
            pas.sort_by_key(|a| (a.order, a.id));
            (*t, *name, *slug, act, pas)
        })
        .filter(|x| !x.3.is_empty() || !x.4.is_empty())
        .collect();
    let n_act: usize = tabs.iter().map(|x| x.3.len()).sum();
    html! {
        h1 { (full) " AAs" }
        p.sub {
            (mine.len()) " abilities a " (full.to_lowercase()) " can train: "
            (n_act) " activated, " (mine.len() - n_act) " passive."
        }
        (aa_class_bar(Some(class)))
        p.aaclasses {
            @for (_, name, slug, act, pas) in &tabs {
                a.tag href={ "#" (slug) } { (name) " " span.count { "(" (act.len() + pas.len()) ")" } }
                " "
            }
        }
        @for (_, name, slug, act, pas) in &tabs {
            h2 id=(slug) { (name) " " span.count { "(" (act.len() + pas.len()) ")" } }
            @if !act.is_empty() {
                h3 { "Activated " span.count { "(" (act.len()) ")" } }
                (aa_table(act, false, false))
            }
            @if !pas.is_empty() {
                h3 { "Passive " span.count { "(" (pas.len()) ")" } }
                (aa_table(pas, false, false))
            }
        }
    }
}

fn aa_effects(effects: &[serde_json::Value]) -> Markup {
    let parts: Vec<String> = effects.iter().filter_map(|e| {
        let spa = e.get("spa")?.as_i64()?;
        let base = e.get("base").and_then(|v| v.as_i64()).unwrap_or(0);
        let base2 = e.get("base2").and_then(|v| v.as_i64()).unwrap_or(0);
        if spa == 0 || (base == 0 && base2 == 0) {
            return None;
        }
        let name = spells::affect(spa).map(str::to_string).unwrap_or_else(|| format!("effect {spa}"));
        Some(if base2 != 0 { format!("{name} ({base}, {base2})") } else { format!("{name} ({base})") })
    }).collect();
    html! {
        @if !parts.is_empty() { span.unknown { "Effects: " (parts.join("; ")) } }
    }
}

/// Every version of one AA name: usually one, sometimes one per class.
///
/// Anchors: `#rank-N` on the first version, `#<id>-rank-N` on the others, and
/// `?rank=N` marks that rank and scrolls to it.
pub fn aa_game_page(
    name: &str,
    versions: &[&AaAbility],
    by_id: &std::collections::HashMap<i64, &AaAbility>,
    spell_names: &std::collections::HashMap<i64, String>,
    want_rank: Option<i64>,
    granted_by: &std::collections::HashMap<i64, Vec<(String, String)>>,
) -> Markup {
    html! {
        p.sub { a href="/aa" { "AAs" } }
        h1 { (name) }
        @for (vi, a) in versions.iter().enumerate() {
            @let anchor = |r: i64| if vi == 0 { format!("rank-{r}") } else { format!("{}-rank-{r}", a.id) };
            @if versions.len() > 1 {
                h2 id=(a.id) { (aa_class_label(a.classes)) }
            }
            dl.questinfo {
                dt { "Classes" }
                dd {
                    @if a.classes & AA_ALL_CLASSES == AA_ALL_CLASSES { "All classes" }
                    @else {
                        @for n in (1..=16).filter(|n| a.classes & (1 << n) != 0) {
                            a.tag href={ "/aa/class/" (AA_CLASSES[n - 1].1) } { (AA_CLASSES[n - 1].0) } " "
                        }
                    }
                }
                dt { "Tab" }
                dd { (aa_tab_name(a.r#type)) }
                dt { "Kind" }
                dd { @if a.activated { "Activated" } @else { "Passive" } }
                @if a.timer > 0 && a.activated {
                    dt { "Reuse timer" }
                    dd { "Timer " (a.timer) " " span.unknown { "(abilities on the same timer share a cooldown)" } }
                }
                dt { "Ranks" }
                dd {
                    (a.max_rank)
                }
                @let spells: Vec<i64> = {
                    let mut v: Vec<i64> = a.ranks.iter().map(|r| r.spell).filter(|s| *s > 0).collect();
                    v.dedup();
                    v
                };
                @if !spells.is_empty() {
                    dt { "Casts" }
                    dd {
                        @for (i, sp) in spells.iter().enumerate() {
                            @if i > 0 { ", " }
                            a href=(spell_url(*sp as u32)) {
                                (spell_names.get(sp).cloned().unwrap_or_else(|| format!("spell {sp}")))
                            }
                        }
                    }
                }
            }
            // The "Item:" families train by clicking, not by spending: every
            // rank is level 1, costs nothing and has no recast, so those four
            // columns go and the effect is what lines up rank against rank.
            @let bare = a.ranks.iter().all(|r| r.cost == 0 && r.total_cost == 0 && r.recast == 0 && r.level <= 1);
            .wrap { table.aaranks.bare[bare] {
                thead { tr {
                    th.num { "Rank" }
                    @if !bare { th.num { "Level" } th.num { "Cost" } th.num { "Total" } th { "Recast" } }
                    th { "What it does" }
                    @if !granted_by.is_empty() { th { "Items with this effect" } }
                } }
                tbody {
                    @for r in &a.ranks {
                        tr id=(anchor(r.rank)) .hl[want_rank == Some(r.rank) && vi == 0] {
                            td.num {
                                (r.rank)
                            }
                            @if !bare {
                                td.num { (r.level) }
                                td.num { (r.cost) }
                                td.num { (r.total_cost) }
                                td { (fmt_recast(r.recast)) }
                            }
                            td {
                                @if r.inferred {
                                    span.unknown { "Not seen in game yet; this is the spell " (r.name.trim_start_matches("Item: ")) ":" }
                                    br;
                                }
                                @for (i, line) in r.description.lines().filter(|l| !l.trim().is_empty()).enumerate() {
                                    @if i > 0 { br; }
                                    (line)
                                }
                                @if !r.requires.is_empty() {
                                    br;
                                    span.unknown { "Requires: " }
                                    @for (i, q) in r.requires.iter().enumerate() {
                                        @if i > 0 { ", " }
                                        @let (id, rk) = (q.first().copied().unwrap_or(0), q.get(1).copied().unwrap_or(0));
                                        @if let Some(p) = by_id.get(&id) {
                                            a href=(aa_url(&p.name)) { (p.name) } " rank " (rk)
                                        } @else if !r.name.is_empty() && r.rank > 1 {
                                            // Inside a family folded from one ability per
                                            // rank, the prerequisite is the rank before:
                                            // its id is a group id the record lacks.
                                            a href={ "#" (anchor(r.rank - 1)) } { "rank " (r.rank - 1) }
                                        } @else {
                                            "AA " (id) " rank " (rk)
                                        }
                                    }
                                }
                                // A passive's effect rows are what it does. An
                                // activated AA's do not read as spell effects
                                // (a glyph's says its minimum level), and the
                                // spell it casts is described above.
                                @if !r.effects.is_empty() && !a.activated { br; (aa_effects(&r.effects)) }
                            }
                            @if !granted_by.is_empty() {
                                td.aaitems {
                                    @if let Some(items) = granted_by.get(&r.rank) {
                                        details {
                                            summary { (items.len()) " item" @if items.len() != 1 { "s" } }
                                            ul {
                                                @for (item, kind) in items {
                                                    li {
                                                        a href=(item_url(item)) { (item) }
                                                        @if kind != "click" { " " span.unknown { "(" (kind) ")" } }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } }
        }
        @if want_rank.is_some() {
            script { (PreEscaped("var h=document.querySelector('tr.hl');if(h)h.scrollIntoView({block:'center'});")) }
        }
    }
}

/// The hover card for one AA: one rank of it, the top seen unless asked.
pub fn aa_tooltip(a: &AaAbility, want_rank: Option<i64>) -> Markup {
    let r = want_rank
        .and_then(|n| a.ranks.iter().find(|r| r.rank == n))
        .or(a.ranks.last());
    html! {
        .tt.tt-spell.tt-aa {
            .tt-title { (a.name) }
            .tt-body {
                .tt-head { div {
                    .tt-name { (a.name) }
                    .tt-sub { span.unknown {
                        (aa_tab_name(a.r#type)) " · "
                        @if a.activated { "Activated" } @else { "Passive" }
                    } }
                    .tt-sub { (aa_class_label(a.classes)) }
                } }
                @if let Some(r) = r {
                    @if !r.description.is_empty() {
                        hr.tt-rule;
                        .tt-desc {
                            @for (i, line) in r.description.lines().filter(|l| !l.trim().is_empty()).enumerate() {
                                @if i > 0 { br; }
                                (line)
                            }
                        }
                    }
                    hr.tt-rule;
                    .tt-grid {
                        span.l { "Rank:" } span.v { (r.rank) " of " (a.max_rank) }
                        span.l { "Level:" } span.v { (r.level) }
                        span.l { "Cost:" } span.v { (r.cost) " " span.unknown { "(" (r.total_cost) " total)" } }
                        @if r.recast > 0 {
                            span.l { "Recast:" } span.v { (fmt_recast(r.recast)) }
                        }
                        @if a.timer > 0 && a.activated {
                            span.l { "Reuse timer:" } span.v { (a.timer) }
                        }
                    }
                }
            }
        }
    }
}
