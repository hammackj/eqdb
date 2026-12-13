//! The site: an HTTP server over the ingested bundles.
//!
//! Public read, private write. Nothing here can change the database — the
//! only way in is [`eqdb-ingest`] running on the machine, which is a
//! deliberate choice rather than an unfinished feature. There are no accounts
//! and no upload form to defend.

mod api;
mod cal;
mod style;
mod views;

use anyhow::Result;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use eqdb_core::store::Census;
use eqdb_core::Store;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct App {
    /// One connection behind a mutex. Every query here is a keyed lookup over
    /// a few thousand rows, so the lock is held for microseconds; a pool is
    /// something to add when a profile says to, not before.
    store: Arc<Readers>,
    /// Where the spell icon sheets live. They are the game's own images,
    /// extracted from a local installation rather than committed, so a
    /// checkout without them simply serves no icons.
    assets: Arc<std::path::PathBuf>,
    /// Which sections are open to the public.
    ///
    /// The database holds far more than the site is ready to stand behind.
    /// Rather than delete the pages or ship a half-finished section and hope
    /// nobody looks, a release list names what is out; everything else is
    /// built, tested and simply not reachable yet.
    ///
    /// `None` means everything, which is what a local run wants.
    released: Arc<Released>,
}

/// Which sections are released.
///
/// `EQDB_SECTIONS` is a comma-separated list; anything unnamed is held back.
/// It used to accept a `game:` prefix, from when one binary served both
/// games — that spelling is still parsed and the game part discarded, so an
/// existing deploy.env keeps working, but there is one game here and naming
/// it says nothing.
///
/// `None` means everything, which is what a local run wants.
#[derive(Default)]
struct Released {
    open: Option<std::collections::HashSet<String>>,
}

impl Released {
    /// Parse the variable. Unknown syntax is not silently ignored: the caller
    /// prints what was understood, so a typo shows up as a section missing
    /// from the summary rather than as a page that 404s in production.
    fn parse(v: &str) -> Released {
        let mut set: Option<std::collections::HashSet<String>> = None;
        for part in v.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            // `everquest:spells` and `spells` mean the same thing now.
            let list = part.split_once(':').map(|(_, l)| l).unwrap_or(part);
            let entry = set.get_or_insert_with(Default::default);
            entry.extend(
                list.split(',')
                    .map(|x| x.trim().to_lowercase())
                    .filter(|x| !x.is_empty()),
            );
        }
        Released { open: set }
    }

    /// Whether anything is being held back at all.
    fn gating(&self) -> bool {
        self.open.is_some()
    }

    fn open(&self, section: &str) -> bool {
        // The front page, which always exists.
        if section.is_empty() {
            return true;
        }
        self.open.as_ref().is_none_or(|o| o.contains(section))
    }
}

/// The chrome's view of the site: what it holds, and which servers it offers.
#[derive(Default, Clone)]
struct Nav {
    sections: eqdb_core::store::Sections,
    servers: Vec<eqdb_core::store::ServerView>,
}

/// The read-only connections the site serves from.
///
/// There was one, behind one mutex, and every page took its turn. That was
/// invisible while the slowest query was 40ms and became the site's limit when
/// `/items` grew to sorting 139,442 rows: eight concurrent item browses took a
/// spell page from 0.05s to 2.19s, which is one client with a loop and no
/// account making the site unusable for everybody.
///
/// SQLite in WAL mode already lets readers run at the same time — the queue
/// was ours. So there are several connections and a request takes whichever is
/// free.
///
/// Round-robin, then a sweep for anything idle, and only then a wait. The
/// sweep is what makes it worth having more than one: without it a request
/// whose turn lands on a busy connection queues behind a 0.22s sort while
/// three others sit idle beside it.
struct Readers {
    pool: Vec<Mutex<Store>>,
    next: std::sync::atomic::AtomicUsize,
}

impl Readers {
    fn with<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let n = self.pool.len();
        let start = self
            .next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for i in 0..n {
            match self.pool[(start + i) % n].try_lock() {
                Ok(guard) => return f(&guard),
                // Busy, or poisoned by a panic in an earlier request. A
                // poisoned reader is stepped over rather than propagated:
                // it holds no state a panic could have left half-written,
                // being a connection that cannot write.
                Err(_) => continue,
            }
        }
        // Everything busy. Wait on the one whose turn it was.
        let guard = self.pool[start % n]
            .lock()
            .map_err(|_| anyhow::anyhow!("store lock poisoned"))?;
        f(&guard)
    }
}

impl App {
    fn with<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        self.store.with(f)
    }

    /// Whether a section is open. Detail pages are gated on the section they
    /// belong to, so locking "items" takes the item list *and* every item
    /// page with it — a lock that only hid the nav link would be a lock in
    /// name only.
    fn open(&self, section: &str) -> bool {
        self.released.open(section)
    }

    fn nav(&self) -> Nav {
        // Complained about rather than swallowed. The chrome cannot fail a
        // request over this — a page with no menu is still a page — but an
        // empty default is indistinguishable from a site that holds nothing,
        // and that is exactly how a broken `sections` query once emptied
        // every menu on the site while every page still answered 200.
        let moan = |what: &str, e: anyhow::Error| {
            eprintln!("[eqdb-web] {what} failed, so the chrome is showing less \
                       than the site holds: {e:#}");
        };
        let mut nav = Nav {
            sections: self
                .with(|s| s.sections())
                .inspect_err(|e| moan("sections", anyhow::anyhow!("{e:#}")))
                .unwrap_or_default(),
            servers: self
                .with(|s| s.servers())
                .inspect_err(|e| moan("servers", anyhow::anyhow!("{e:#}")))
                .unwrap_or_default(),
        };
        if self.released.gating() {
            nav.sections.hide_unreleased(|k| self.open(k));
            // Choosing a server is choosing whose rules the evidence is read
            // under. With the server list held back there is nothing to read
            // it against and no page explaining what the choice would mean,
            // so the choice is not offered.
            //
            // Emptying the list rather than hiding the control is what makes
            // that hold. The picker already declines to render when there is
            // no choice to make, the cookie is only set from a server marked
            // on, and a query only filters by ruleset when one is in force —
            // so all three follow from the list being empty, and none of them
            // can quietly disagree.
            if !self.open("servers") {
                nav.servers.clear();
            }
        }
        nav
    }

    /// The nav with the reader's chosen server marked, so the picker can show
    /// which one is in force rather than offering four links that all look
    /// equally unselected.
    fn nav_sel(&self, sel: &Sel) -> Nav {
        let mut nav = self.nav();
        if let Some(want) = sel.as_deref() {
            let want = want.trim().to_lowercase();
            for sv in &mut nav.servers {
                sv.on = sv.server.eq_ignore_ascii_case(&want);
            }
        }
        nav
    }

    /// The census, with the totals of held-back sections zeroed.
    ///
    /// Drop sightings and kills are the evidence behind items and creatures.
    /// Quoting them while both are shut describes a corpus the reader cannot
    /// see any of, so the pages that print them drop the sentence instead —
    /// which they do by the count being zero, not by asking a second question.
    fn census(&self) -> Census {
        let mut c = self.census_raw();
        // A count is the section talking. Saying "4,923 items" while every
        // item page 404s describes a corpus the reader cannot see any of,
        // and tells anybody asking exactly how much is being held back —
        // which is the one thing a locked section is supposed not to do.
        //
        // Zeroed rather than flagged, so everything downstream keeps asking
        // the question it already asks: has this anything in it.
        if !self.open("items") {
            c.items = 0;
            // The listed count is the same kind of leak: it says how many
            // pages are being held back, to the item.
            c.items_listed = 0;
        }
        if !self.open("zones") {
            c.zones = 0;
            // Creatures have no section of their own; they are reached
            // through a zone and gated on zones, as hide_unreleased has it.
            c.creatures = 0;
        }
        if !self.open("skills") {
            c.recipes = 0;
        }
        if !self.open("quests") {
            c.quests = 0;
        }
        if !self.open("items") && !self.open("zones") {
            c.drop_sightings = 0;
            c.kills = 0;
        }
        c
    }

    fn census_raw(&self) -> Census {
        self.with(|s| s.census()).unwrap_or(Census {
            items: 0,
            items_listed: 0,
            creatures: 0,
            zones: 0,
            recipes: 0,
            drop_sightings: 0,
            kills: 0,
            quests: 0,
            contributors: 0,
            logs: 0,
        })
    }
}

/// The server whose rules the reader is looking at.
///
/// Read from `?s=` first and a cookie second. The query parameter is what
/// makes a link shareable — send somebody a Mischief loot table and they see
/// the Mischief loot table — and the cookie is what stops the choice
/// evaporating the moment they click through to an item. When both are
/// present the URL wins, because it is the more specific statement and the
/// one the sender meant.
///
/// The cost of the cookie half is honest and worth stating: a link *without*
/// `?s=` shows the reader whatever they last chose. Every link in the picker
/// carries `?s=`, so anything copied from there is explicit.
const SERVER_COOKIE: &str = "eqdb_server";

#[derive(Clone, Default)]
struct Sel(Option<String>);

impl Sel {
    fn as_deref(&self) -> Option<&str> {
        self.0.as_deref().filter(|s| !s.is_empty())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Sel {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        if let Some(q) = parts.uri.query() {
            for pair in q.split('&') {
                if let Some(v) = pair.strip_prefix("s=") {
                    let v = percent_decode(v);
                    return Ok(Sel(Some(v)));
                }
            }
        }
        let from_cookie = parts
            .headers
            .get(header::COOKIE)
            .and_then(|c| c.to_str().ok())
            .and_then(|c| {
                c.split(';').find_map(|kv| {
                    let kv = kv.trim();
                    kv.strip_prefix(SERVER_COOKIE).and_then(|r| r.strip_prefix('='))
                })
            })
            .map(|v| v.to_string());
        Ok(Sel(from_cookie))
    }
}

/// Enough of a decoder for a server token: `+` for space and `%XX`.
///
/// Not a general percent-decoder, and does not need to be — the value is
/// matched against the registry, so anything it mangles simply fails to
/// resolve and the page falls back to showing every ruleset.
fn percent_decode(s: &str) -> String {
    let b = s.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&String::from_utf8_lossy(&b[i + 1..i + 3]), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where eqldb serves the other game.
///
/// A constant, and the only host this ever redirects to. The game in a URL
/// selects between two fixed strings and never reaches the destination, so
/// there is nothing here for an open redirect to work with.
const OTHER_SITE: &str = "https://eqldb.hammackj.com";

/// The old /g/<game>/… form, permanently moved.
///
/// It used to send every one of them to this site's own page, on the reasoning
/// that a stale Legends bookmark was better off as a signpost than a dead end.
/// The access log says what that actually costs: 9,654 of 40,000 requests are
/// `/g/everquest-legends/spell/<id>`, and they were landing on EverQuest's
/// spell of the same number. Mostly that is the same spell — the two games
/// share a lineage and nine of ten sampled ids match — but the files diverge
/// in the late content, where 71027 is Bracing Defense X here and New Vigorous
/// Defense there. Silently answering with a different spell is worse than
/// either a dead end or a hop.
///
/// So a game that is not this site's goes to the site that has it, keeping the
/// path. Anything unrecognised still lands here, which is the original
/// reasoning and still right for a typo.
fn moved_to(game: &str, path: &str, uri: &Uri) -> Redirect {
    let elsewhere = norrlog_core::game::Game::parse(game.trim())
        .is_some_and(|g| g != eqdb_core::bundle::SITE_GAME);
    let target = if elsewhere {
        format!("{OTHER_SITE}{path}")
    } else {
        path.to_string()
    };
    Redirect::permanent(&with_query(&target, uri))
}

/// The part of the request path after the leading segments the route
/// matched, exactly as the client wrote it.
///
/// `Path` percent-*decodes* what it captures, so a redirect built from it
/// puts the decoded text back into a URL: `/g/everquest-legends/item/Cloth%20Cap`
/// came back out as `Location: .../item/Cloth Cap`, with a raw space in a
/// header value. Browsers and curl re-encode it and follow, which is why it
/// went unnoticed, but a bare space is not legal in a Location and a stricter
/// client is within its rights to refuse it.
///
/// Taking the raw path sidesteps re-encoding entirely: whatever the client
/// sent is what it gets pointed at, still encoded, with no round trip to get
/// wrong.
fn raw_rest(uri: &Uri, lead: usize) -> String {
    let path = uri.path();
    let mut at = 0;
    for _ in 0..lead {
        match path[at + 1..].find('/') {
            Some(i) => at += i + 1,
            // Fewer segments than the route promised, which the router
            // should not allow; the empty remainder is the safe reading.
            None => return String::new(),
        }
    }
    path[at..].to_string()
}

async fn moved(Path((game, _rest)): Path<(String, String)>, uri: Uri) -> Redirect {
    moved_to(&game, &raw_rest(&uri, 2), &uri)
}

async fn moved_api(Path((game, _rest)): Path<(String, String)>, uri: Uri) -> Redirect {
    moved_to(&game, &format!("/api{}", raw_rest(&uri, 3)), &uri)
}

async fn moved_embed(Path((game, _rest)): Path<(String, String)>, uri: Uri) -> Redirect {
    moved_to(&game, &format!("/embed{}", raw_rest(&uri, 3)), &uri)
}

async fn moved_game_root(Path(game): Path<String>, uri: Uri) -> Redirect {
    moved_to(&game, "/", &uri)
}

async fn moved_game_home(uri: Uri) -> Redirect {
    Redirect::permanent(&with_query("/", &uri))
}

/// Keep the query string across a redirect, or a search loses its terms.
fn with_query(path: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path.to_string(),
    }
}

/// A section that exists but is not released yet.
///
/// Deliberately not a 404: the page is not missing, it is not open, and
/// saying so is both true and more use to somebody who followed a link.
fn locked(app: &App) -> Response {
    let nav = app.nav();
    // The menu still shows: the reader is not lost, they are early. Keeping
    // it means the page can point at what *is* open rather than just saying
    // the words.
    let chrome = views::Chrome { section: "", sections: &nav.sections };
    let body = views::not_released();
    (
        StatusCode::NOT_FOUND,
        Html(views::layout("Not open yet", &chrome, body).into_string()),
    )
        .into_response()
}

/// Whether a failing request may describe itself to the reader.
///
/// This used to be unconditional, and the reasoning held while the only
/// reader was the operator: a query error is a bug worth reading rather than
/// something to hide behind a generic apology. On a public host the same page
/// hands a stranger the database path, the SQL that failed and a good deal of
/// the schema, which is a worse trade. EQDB_ERROR_DETAIL=1 asks for the old
/// behaviour; the log gets the whole chain either way.
/// The AAs the collector read from the game. Loaded once: the database only
/// changes with a deploy, which restarts the server.
static AA_GAME: std::sync::OnceLock<Vec<eqdb_core::store::AaAbility>> = std::sync::OnceLock::new();

fn aa_game(app: &App) -> Result<&'static [eqdb_core::store::AaAbility], AppError> {
    if let Some(v) = AA_GAME.get() {
        return Ok(v);
    }
    let v = app.with(|s| s.aa_collected())?;
    Ok(AA_GAME.get_or_init(|| v))
}

static ERROR_DETAIL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        eprintln!("[eqdb-web] {:#}", self.0);
        let body = if ERROR_DETAIL.load(std::sync::atomic::Ordering::Relaxed) {
            format!("<pre>{}</pre>", html_escape(&format!("{:#}", self.0)))
        } else {
            // No apology and no detail: say what happened and that somebody
            // can see it, which is the part a reader can act on.
            "<h1>Something went wrong</h1><p>That page could not be built. \
             The failure is in the server's log.</p>"
                .to_string()
        };
        (StatusCode::INTERNAL_SERVER_ERROR, Html(body)).into_response()
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

type PageResult = std::result::Result<Response, AppError>;

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("eqdb-web: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let mut db = std::env::var("EQDB_DATABASE")
        .unwrap_or_else(|_| "eqdb.sqlite".to_string());
    let mut addr: SocketAddr = std::env::var("EQDB_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8778".to_string())
        .parse()?;

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--db" => db = it.next().unwrap_or_default(),
            "--listen" => addr = it.next().unwrap_or_default().parse()?,
            "-h" | "--help" => {
                println!("usage: eqdb-web [--db PATH] [--listen ADDR:PORT]");
                return Ok(());
            }
            other => anyhow::bail!("unexpected argument {other}"),
        }
    }

    let mut store = Store::open(std::path::Path::new(&db))?;
    // Individual quests are released one at a time, and a dev server wants to
    // see the ones that are not. Opt in, so a production run that never sets
    // it shows only what has been published.
    let unpublished = std::env::var("EQDB_SHOW_UNPUBLISHED").is_ok_and(|v| v == "1");
    if unpublished {
        store.show_unpublished(true);
        println!("[eqdb-web] showing unpublished quests (dev only)");
    }
    // The URL builder needs these before anything is served. Learned from
    // logs, so most zones have none and keep their display-name URL.
    views::learn_zone_shortnames(store.zone_shortnames().unwrap_or_default());
    // Two pages of one kind wanting one address. Asked rather than assumed:
    // the answer depends on the names in the database, not on anything here,
    // so a new item called `Backpack!` changes it. The loser of a clash keeps
    // its encoded-name address and stays reachable; what it loses is the
    // tidy one, and it is worth saying so out loud rather than at some later
    // point when somebody wonders why one link looks different.
    match store.slug_clashes() {
        Ok(c) if !c.is_empty() => {
            println!("[eqdb-web] {} slug clash(es); those pages keep their encoded name", c.len());
            for (kind, s, keys) in c.iter().take(5) {
                println!("    {kind} /{s}: {}", keys.join(", "));
            }
            if c.len() > 5 {
                println!("    and {} more", c.len() - 5);
            }
        }
        Ok(_) => {}
        // Not fatal. Slugs still work; only the check could not run.
        Err(e) => println!("[eqdb-web] could not check slugs: {e}"),
    }
    match store.page_keys() {
        Ok(keys) => {
            println!("[eqdb-web] {} page slug(s)", eqdb_core::fmt::count(keys.len() as u64));
            views::learn_slugs(keys);
        }
        // Every page falls back to its encoded name, which is where this
        // started, so the site works and looks like it used to.
        Err(e) => println!("[eqdb-web] no slug index ({e}); pages keep encoded names"),
    }
    let census = store.census()?;
    let assets = std::env::var("EQDB_ASSETS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("assets"));
    // EQDB_SECTIONS=spells,aa releases those two and nothing else, for every
    // game. A game can be named to give it its own list — see Released. Unset
    // means the whole site, which is what a local run wants.
    let released = std::env::var("EQDB_SECTIONS")
        .ok()
        .map(|v| Released::parse(&v))
        .unwrap_or_default();
    if std::env::var("EQDB_ERROR_DETAIL").is_ok_and(|v| v == "1") {
        ERROR_DETAIL.store(true, std::sync::atomic::Ordering::Relaxed);
        println!("[eqdb-web] error pages will carry their reason");
    }
    // Printed rather than assumed, so a typo shows up as a section missing
    // from the summary before the site is serving rather than as a page that
    // 404s in production.
    if released.gating() {
        let mut open: Vec<&str> = eqdb_core::store::SECTION_KEYS
            .iter()
            .copied()
            .filter(|k| released.open(k))
            .collect();
        open.sort();
        println!(
            "[eqdb-web] released: {}",
            if open.is_empty() { "nothing".into() } else { open.join(", ") }
        );
    }

    // One connection a core, and the sizing is load-bearing rather than a
    // rough guess — a floor here would make the live site worse.
    //
    // Measured both ways. On the 32-core box this is developed on, eight
    // concurrent /items with one connection took a spell page from 0.05s to
    // 1.48s; with eight connections it stays at 0.24s. On one core, pinned
    // with taskset to match the droplet, four concurrent /items with one
    // connection leave a spell page at 0.18s and with four connections it
    // goes to 0.85s.
    //
    // The reason is that concurrency and a queue solve different problems.
    // Where there are cores to spare, a queue makes a cheap request wait for
    // an expensive one to finish. Where there are not, concurrency just
    // timeslices four 0.22s sorts against each other and everything takes
    // four times as long — the queue was the better scheduler all along.
    //
    // So this follows the cores, and on a one-core host it correctly asks for
    // one connection, which is the behaviour it had before any of this. The
    // fix for that host is not more connections; it is /items being cheap.
    //
    // The writer above stays open and is not in the pool. It ran the
    // migration and it is what `census` and the shortname load were read
    // through; the pool is only for serving.
    // EQDB_READERS overrides, which is how the before-and-after for this was
    // measured: one connection is the old behaviour exactly.
    let workers = std::env::var("EQDB_READERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        })
        .clamp(1, 32);
    let mut pool = Vec::with_capacity(workers);
    for _ in 0..workers {
        let mut r = Store::open_read_only(std::path::Path::new(&db))?;
        // The flag is per connection, so a dev server asking for unpublished
        // quests has to ask every reader, not just the one that opened first.
        if unpublished {
            r.show_unpublished(true);
        }
        pool.push(Mutex::new(r));
    }
    println!("[eqdb-web] {workers} read-only connection(s)");
    let readers = Readers { pool, next: std::sync::atomic::AtomicUsize::new(0) };

    let app = App {
        store: Arc::new(readers),
        assets: Arc::new(assets),
        released: Arc::new(released),
    };

    println!(
        "[eqdb-web] {db}: {} items, {} creatures, {} recipes, {} contributor(s)",
        census.items, census.creatures, census.recipes, census.contributors
    );

    let router = Router::new()
        .route("/", get(index))
        .route("/about", get(about))
        .route("/privacy", get(privacy))
        .route("/robots.txt", get(robots))
        // Everything used to hang off /g/<game>/. One game means the segment
        // says nothing, but plenty of links already exist — the blog embeds
        // tooltips by URL, and a bookmark is somebody's. These move rather
        // than break, permanently, so anything that caches redirects learns
        // the new shape once.
        .route("/g", get(moved_game_home))
        .route("/g/{game}", get(moved_game_root))
        .route("/g/{game}/{*rest}", get(moved))
        .route("/api/g/{game}/{*rest}", get(moved_api))
        .route("/embed/g/{game}/{*rest}", get(moved_embed))
        .route("/static/app.css", get(css))
        .route("/static/spells/{family}/{file}", get(spell_icon_sheet))
        .route("/static/items/{file}", get(item_icon_sheet))
        .route("/search", get(search))
        .route("/servers", get(server_list))
        .route("/expansions", get(expansion_list))
        .route("/expansion/{name}", get(expansion))
        .route("/zones", get(zone_list))
        .route("/skills", get(skill_list))
        .route("/items", get(item_list))
        .route("/item/{name}", get(item))
        .route("/npc/{name}", get(creature))
        .route("/zone/{name}", get(zone))
        .route("/zone/{name}/tasks", get(zone_tasks))
        .route("/skill/{name}", get(skill))
        .route("/spells", get(spell_list))
        .route("/spell/{id}", get(spell))
        .route("/patches", get(patch_list))
        .route("/events", get(event_calendar))
        .route("/patch/{date}", get(patch))
        .route("/static/patch-media/{label}/{file}", get(patch_media_file))
        .route("/aa", get(aa_list))
        .route("/aa/{name}", get(aa))
        .route("/quests", get(quest_list))
        .route("/achievements", get(achievement_list))
        .route("/factions", get(faction_list))
        .route("/faction/{name}", get(faction))
        .route("/quest/{name}", get(quest))
        .route("/quests/{exp}", get(quests_of_expansion))
        .route("/quests/{exp}/{name}", get(quest_in))
        .route("/recipe/{id}", get(recipe))
        .route("/embed/spell/{id}", get(embed_spell))
        .route("/api/card/spell/{id}", get(card_spell))
        .route("/api/card/item/{name}", get(card_item))
        .route("/api/card/aa/{key}", get(card_aa))
        .route("/embed/aa/{key}", get(embed_aa))
        .route("/api/spell/{id}", get(api_spell))
        .route("/api/spell", get(api_spell_named))
        .route("/api/census", get(api_census))
        .route("/api/aa/{key}", get(api_aa))
        .route("/api/aa", get(api_aa_class))
        .route("/aa/class/{class}", get(aa_class))
        .route("/api/quest/{name}", get(api_quest))
        .route("/api/item/{name}", get(api_item))
        .route("/api/npc/{name}", get(api_creature))
        .route("/api/zone/{name}", get(api_zone))
        .fallback(fallback)
        .with_state(app);

    println!("[eqdb-web] csp: {} script hash(es)", views::INLINE_SCRIPTS.len());
    let router = router.layer(axum::middleware::from_fn(tagged));

    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("[eqdb-web] listening on http://{addr}");
    axum::serve(listener, router).await?;
    Ok(())
}

// ------------------------------------------------------------------ handlers

/// Nothing here is for a search engine.
///
/// The blog bakes its tooltips from the JSON at build time, so the spell text
/// it wants indexed is already in its own pages, on the domain where ranking
/// matters. What is left here is a data source and an image host, and every
/// page of it is one row of a table the game shipped — 145,000 of them, near
/// identical, which is the exact shape of what a search engine is right to
/// treat as thin. Allakhazam and Lucy have had this data indexed for twenty
/// years; there is no gap to fill.
///
/// It is also 145,000 pages of load on a shared box, repeated by every
/// crawler forever, for nobody's benefit.
///
/// Readers are unaffected: this asks crawlers not to index, and a link from
/// a post opens the page as it always did.
async fn robots() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "# eqdb is a data source for hammackj.com, not a site to index.\n\
         # The spell pages are a transcription of the game's own table and\n\
         # add nothing to a search result that Allakhazam has not had for\n\
         # twenty years.\n\
         #\n\
         # Nothing here is hidden: follow a link and the page opens.\n\
         User-agent: *\n\
         Disallow: /\n",
    )
}

async fn css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], style::css())
}

/// A zone's map, if one is installed.
///
/// The shortname comes out of the database rather than the URL, but it still
/// gets checked before it reaches the filesystem: a value that has been
/// through an ingest is not the same thing as a value nobody can influence,
/// and `../` in a zone shortname should fail here rather than somewhere more
/// interesting.
/// The map for a zone the database has no short name for, from the index
/// tools/import-zone-maps.py writes beside the maps: {display name: short},
/// matched through the client's Atlas, where every link names both.
fn map_short_for(app: &App, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(app.assets.join("maps").join("index.json")).ok()?;
    let index: std::collections::HashMap<String, String> = serde_json::from_str(&text).ok()?;
    index.get(name).cloned()
}

fn zone_map_svg(app: &App, short: &str) -> Option<String> {
    if short.is_empty()
        || short.len() > 32
        || !short.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return None;
    }
    std::fs::read_to_string(app.assets.join("maps").join(format!("{short}.svg"))).ok()
}

/// One spell icon sheet.
///
/// Both path segments are checked against an exact shape rather than
/// sanitised, because sanitising a path is a game you lose eventually: the
/// family must be one of two known words and the file must be two digits and
/// `.png`, so nothing that reaches the filesystem came from the request in
/// any form but those.
async fn spell_icon_sheet(
    State(app): State<App>,
    Path((family, file)): Path<(String, String)>,
) -> Response {
    // Checked against the set that exists, not by sanitising a path. Anything
    // else cannot reach the disk. The game used to be a segment here too,
    // because the two clients draw different art and sharing one directory
    // served Legends' icons on EverQuest's pages; there is one client now.
    let known_family = matches!(family.as_str(), "spells" | "gems");
    let named_sheet = file.len() == 6
        && file.ends_with(".png")
        && file[..2].chars().all(|c| c.is_ascii_digit());
    if !known_family || !named_sheet {
        return (StatusCode::NOT_FOUND, "no such sheet").into_response();
    }
    let path = app.assets.join("spells").join(&family).join(&file);
    match std::fs::read(&path) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                // The sheets change only when the game patches, and the
                // browser will be asked for dozens of them.
                (header::CACHE_CONTROL, "public, max-age=86400"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "icon sheets are not installed").into_response(),
    }
}

/// The hover card for a spell, as an HTML fragment.
///
/// The same maud the page renders, so the card and the page cannot disagree
/// about what a spell says. An empty body rather than a 404 for anything the
/// reader should not see: the script draws nothing for an empty answer, which
/// is what a link with no card behind it should do.
async fn card_spell(State(app): State<App>, Path(id): Path<String>) -> Response {
    if !app.open("spells") {
        return Html(String::new()).into_response();
    }
    let Ok(id) = id.parse::<u32>() else {
        return Html(String::new()).into_response();
    };
    match app.with(|s| s.spell(id)) {
        Ok(Some(p)) => card(views::spell_tooltip(&p)),
        _ => Html(String::new()).into_response(),
    }
}

/// The hover card for an item: its stats, where the catalogue knows them.
///
/// Nothing for an item with no stats. A card saying only the name it was
/// hovered from is a box that costs a reader a glance and tells them what
/// they already knew.
async fn card_item(State(app): State<App>, Path(name): Path<String>) -> Response {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("item", &name).unwrap_or(name);
    if !app.open("items") {
        return Html(String::new()).into_response();
    }
    match app.with(|s| s.catalogue_entry(&name)) {
        Ok(Some(k)) => card(views::catalogue_card(&k)),
        _ => Html(String::new()).into_response(),
    }
}

/// A card fragment, cacheable for a short while.
///
/// Long enough that crossing the same list twice does not ask twice, short
/// enough that an ingest is visible without anybody clearing anything.
fn card(body: maud::Markup) -> Response {
    (
        [(header::CACHE_CONTROL, "public, max-age=300")],
        Html(body.into_string()),
    )
        .into_response()
}

/// One sheet of item icons, the same bargain as the spell sheets: the client
/// ships atlases and they stay atlases, so a list of fifty items loads a
/// handful of images rather than fifty.
async fn item_icon_sheet(State(app): State<App>, Path(file): Path<String>) -> Response {
    // Checked against the shape the extractor writes, not by sanitising a
    // path. `NNN.png`, three digits, and nothing else reaches the disk.
    let named = file.len() == 7
        && file.ends_with(".png")
        && file[..3].chars().all(|c| c.is_ascii_digit());
    if !named {
        return (StatusCode::NOT_FOUND, "no such sheet").into_response();
    }
    match std::fs::read(app.assets.join("items").join(&file)) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                // They change only when the game patches, and a browser will
                // be asked for dozens of them.
                (header::CACHE_CONTROL, "public, max-age=86400"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "item icon sheets are not installed").into_response(),
    }
}

/// Standard base64, which is the only encoding a CSP hash may be written in.
///
/// Written here rather than taken as a dependency: this is the one call site
/// in the workspace, the input is always a 32-byte digest, and the transform
/// is fixed by RFC 4648. The known-answer test below is what makes that a
/// reasonable trade rather than a hopeful one — a base64 that is subtly wrong
/// produces a policy that blocks every script on the site, and it would be
/// visible in a browser rather than in a build.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(n >> 12 & 63) as usize] as char);
        // The tail: two input bytes give three characters and one `=`, one
        // gives two and two `=`. Getting this wrong is the classic base64 bug
        // and it only shows on lengths that are not a multiple of three —
        // which a 32-byte digest always is not.
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// The site's content security policy, built from the scripts it inlines.
///
/// Caddy already sends HSTS, nosniff, a referrer policy and
/// `X-Frame-Options: DENY`. Nothing said what a page may *load*, which is the
/// one that turns an injected tag from a problem into a non-event.
///
/// Every inline script is hashed and named. That is only possible because
/// there are five, all constants fixed at build time, and none is a
/// `<script src=>` or an `onclick=`. The alternative is `'unsafe-inline'`,
/// which permits any script an injection manages to place and so permits
/// exactly what the policy is for.
///
/// # What is deliberately loose
///
/// `style-src` keeps `'unsafe-inline'`. The pages carry no `<style>` block but
/// they do carry `style=` attributes on every icon, and an attribute cannot be
/// hashed. The exposure is small: a style attribute cannot run script, and
/// with `default-src 'none'` it cannot fetch anything either.
///
/// # What is deliberately absent
///
/// **`frame-ancestors`.** Caddy sends its own CSP under `/embed/*` naming the
/// blog hostnames, because the spell cards are meant to be embedded there. Two
/// CSP headers are both enforced and the browser takes the intersection, so a
/// `frame-ancestors` here would silently override that and break the embed.
/// Framing is the proxy's to decide, and it already denies it everywhere else.
///
/// `report-uri` too: nothing here would receive a report.
fn csp() -> String {
    use sha2::{Digest, Sha256};
    let hashes: Vec<String> = views::INLINE_SCRIPTS
        .iter()
        .map(|js| format!("'sha256-{}'", base64(&Sha256::digest(js.as_bytes()))))
        .collect();
    [
        // Nothing loads unless a directive below says so, which is what makes
        // the rest an actual statement rather than a decoration on a default
        // of "anything".
        "default-src 'none'".to_string(),
        format!("script-src {}", hashes.join(" ")),
        "style-src 'self' 'unsafe-inline'".to_string(),
        // Spell and item icon sheets, served from here.
        "img-src 'self'".to_string(),
        // hover.js fetching /api/card/. Same origin and nothing else.
        "connect-src 'self'".to_string(),
        // The search box is a real form on every page. `'none'` would have
        // blocked the one thing on the page a reader types into; `'self'`
        // still closes the way an injected <form> redirects a submission.
        "form-action 'self'".to_string(),
        // There is no <base> anywhere, and an injected one rewrites every
        // relative link on the page at once.
        "base-uri 'none'".to_string(),
    ]
    .join("; ")
}

/// The most a response may be before it is sent untagged.
///
/// A tag means holding the whole body to hash it, and `/items` at 139,442
/// rows is the largest thing here by some way. Four megabytes covers every
/// page the site renders with room to spare; anything past it is a bug rather
/// than a page, and passing it through untagged is better than buffering it.
const MOST_TAGGED_BYTES: usize = 4 * 1024 * 1024;

/// Whether a body of this content type gets a tag, and whether it is HTML.
///
/// `Some(true)` is HTML, `Some(false)` is JSON, `None` passes straight
/// through. Split out so it can be tested against the types the site actually
/// serves: the difference between tagging a page and not tagging it is
/// invisible from the outside — the page still arrives — so a wrong answer
/// here is a caching regression nobody would report.
///
/// HTML is in, and eqldb found out the hard way that leaving it out has the
/// argument backwards: the API looks like the thing with a caching consumer,
/// but the pages are what people actually load, they are the larger bodies,
/// and they were the ones re-sent in full on every visit with nothing to
/// revalidate against.
///
/// Everything else passes through. An icon sheet is a static file with a long
/// `max-age` already, and hashing 140 KB of PNG on every request — to save a
/// byte-identical resend it is not making — is work for nothing.
fn taggable(content_type: &str) -> Option<bool> {
    if content_type.starts_with("text/html") {
        Some(true)
    } else if content_type.starts_with("application/json") {
        Some(false)
    } else {
        None
    }
}

/// Give every JSON and HTML answer an ETag, and answer a matching one with 304.
///
/// The API set freshness and offered no way to revalidate, so a consumer
/// refetched a whole spell — icons, effect slots, the lot — once an hour
/// whether or not anything had changed. Spell data changes when the game
/// patches.
///
/// The content security policy is applied here rather than in a layer of its
/// own, because both want the same question answered — is this HTML — and
/// asking it twice means reading the same header twice to reach the same
/// conclusion.
async fn tagged(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    // GET and HEAD. A HEAD is a question about the headers, so it is exactly
    // the request that wants a validator.
    //
    // Not POST: one that answers 200 has done something, and telling the
    // sender it matches what they already hold would be a lie about that.
    // (There are none here today, and that is not a reason to get it wrong.)
    let getting = matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let offered = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let res = next.run(req).await;
    if !getting || res.status() != StatusCode::OK {
        return res;
    }
    let Some(html) = taggable(
        res.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or(""),
    ) else {
        return res;
    };

    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MOST_TAGGED_BYTES).await else {
        // Too big to hold, or it failed midway. Either way there is nothing
        // left to send, and a 500 is honest where a truncated body would not
        // be.
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the response could not be read back to tag it",
        )
            .into_response();
    };

    let tag = {
        use sha2::{Digest, Sha256};
        // Sixteen hex characters of SHA-256. It does not need to resist
        // anybody: it needs to differ when the bytes differ, and to be the
        // same across restarts, which rules out anything seeded at random.
        format!("\"{}\"", eqdb_core::fmt::short_hex(&Sha256::digest(&bytes)))
    };

    // A client may send several, and may weaken them. Compared after both,
    // because a weak match is what this wants: the question is whether the
    // reader already has this answer, not whether the bytes are identical in
    // some stricter sense.
    let matched = offered.as_deref().is_some_and(|offered| {
        offered.split(',').any(|one| {
            let one = one.trim();
            one == "*" || one.trim_start_matches("W/") == tag
        })
    });

    if let Ok(value) = header::HeaderValue::from_str(&tag) {
        parts.headers.insert(header::ETAG, value);
    }
    if html {
        // Built once per process, not per request: the scripts are consts.
        static POLICY: std::sync::LazyLock<String> = std::sync::LazyLock::new(csp);
        if let Ok(v) = header::HeaderValue::from_str(&POLICY) {
            parts.headers.insert(header::CONTENT_SECURITY_POLICY, v);
        }
        // A page may depend on the server selection, which arrives in a cookie
        // when it is not in the query string — see `Sel`. A cache that does
        // not key on the cookie could hand one reader another's selection.
        //
        // Nothing observable turns on it today: every server on file is the
        // same ruleset bar three, and the pages that differ are behind a
        // locked section. It stops being true the moment that changes, and a
        // caching bug that appears when the data grows is a bad one to go
        // looking for later. It costs a header.
        parts
            .headers
            .insert(header::VARY, header::HeaderValue::from_static("Cookie"));
    }
    if matched {
        // 304 carries the headers that would have come with the body, and no
        // body. Content-Length must go with it, or a client is told to expect
        // bytes that are not coming.
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(header::CONTENT_LENGTH);
        return Response::from_parts(parts, axum::body::Body::empty());
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

/// Render a page inside the chrome for a given section.
///
/// `section` is the URL segment the navigation bar highlights. Detail pages
/// pass the section they belong to — an AA's page is part of "aa" — so the bar
/// from a creature lands on the other game's creatures rather than its front
/// page, where that game has any.
fn page(
    title: &str,
    section: &str,
    nav: &Nav,
    body: maud::Markup,
) -> Response {
    let chrome = views::Chrome { section, sections: &nav.sections };
    let mut res = Html(views::layout(title, &chrome, body).into_string()).into_response();
    // Remember an explicit choice. Only when one is actually marked: a page
    // rendered without a selection must not write a cookie, or the first
    // pageview would pin whichever server happened to sort first and the
    // reader would never have chosen anything.
    if let Some(sv) = nav.servers.iter().find(|sv| sv.on) {
        // HttpOnly because nothing in the page reads this back — the picker
        // is a form that submits `?s=`, and the server writes the cookie. It
        // costs nothing here and takes the cookie out of reach of any script
        // that ever manages to run on the page.
        //
        // Not Secure: it records which ruleset to read evidence under, not
        // anything worth protecting, and a run over plain HTTP on a LAN
        // address would silently stop remembering the choice.
        if let Ok(v) = header::HeaderValue::from_str(&format!(
            "{SERVER_COOKIE}={}; Path=/; Max-Age=31536000; SameSite=Lax; HttpOnly",
            sv.server
        )) {
            res.headers_mut().insert(header::SET_COOKIE, v);
        }
    }
    res
}

fn missing(nav: &Nav, what: &str) -> Response {
    let chrome = views::Chrome { section: "", sections: &nav.sections };
    (
        StatusCode::NOT_FOUND,
        Html(views::layout("Not on file", &chrome, views::not_found(what)).into_string()),
    )
        .into_response()
}

/// The front page.
///
/// There used to be two: `/` for the site and `/g` for the game inside it.
/// With one game that was the same page twice, so they are one — the counts
/// and the ways in from the game page, the census and who contributed from
/// the site page. `/g` still resolves; it redirects here.
async fn index(State(app): State<App>, sel: Sel) -> PageResult {
    let nav = app.nav_sel(&sel);
    let people = app.with(|s| s.contributors())?;
    let zones = if app.open("zones") { app.with(|s| s.zones())? } else { Vec::new() };
    let skills = if app.open("skills") { app.with(|s| s.skills())? } else { Vec::new() };
    // The ten newest of everything that is open, items first.
    const N: usize = 10;
    let mut newest = views::Newest::default();
    if app.open("items") {
        newest.items = app.with(|s| s.newest_items(N))?;
    }
    if app.open("quests") {
        let mut q = app.with(|s| s.quests())?;
        // Newest the collector met first; quests it never met, by update.
        let seen = app.with(|s| s.quest_first_seen())?;
        let when = |name: &str| seen.get(&eqdb_core::store::key(name)).copied().unwrap_or(0);
        q.sort_by(|a, b| when(&b.name).cmp(&when(&a.name))
            .then_with(|| b.updated.cmp(&a.updated))
            .then_with(|| a.name.cmp(&b.name)));
        q.truncate(N);
        newest.quests = q;
    }
    if app.open("skills") {
        newest.recipes = app.with(|s| s.newest_recipes(N))?;
    }
    if app.open("spells") {
        newest.spells = app.with(|s| s.newest_spells(N))?;
    }
    if app.open("patches") {
        newest.patches = app
            .with(|s| s.patches())?
            .into_iter()
            .take(N)
            .map(|p| (p.date, p.added.len(), p.changed.len()))
            .collect();
    }
    let events = if app.open("events") {
        use eqdb_core::calendar as c;
        let entries = app.with(|s| s.calendar())?;
        let now = c::pacific_now();
        let running: Vec<cal::Row> = c::running(&entries, now).iter().map(cal::Row::from).collect();
        let soon: Vec<cal::Row> = c::occurrences(&entries, now, now + time::Duration::days(14))
            .iter().filter(|o| o.start > now).map(cal::Row::from).collect();
        (!entries.is_empty()).then(|| cal::home_panel(&running, &soon))
    } else {
        None
    };
    Ok(page(
        "Home",
        "",
        &nav,
        views::index(&nav.sections, &zones, &skills, &newest, &people, events),
    ))
}

async fn privacy(State(app): State<App>, sel: Sel) -> PageResult {
    let nav = app.nav_sel(&sel);
    Ok(page("Privacy", "", &nav, views::privacy()))
}

async fn about(State(app): State<App>, sel: Sel) -> PageResult {
    let nav = app.nav_sel(&sel);
    let people = app.with(|s| s.contributors())?;
    Ok(page("About the data", "", &nav, views::about(&people)))
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

/// Search reads items, creatures and zones. With all three held back there is
/// nothing it could return but names of pages nobody can open, so it is shut
/// along with them — the box is already gone from the chrome, and this is the
/// URL somebody could still type.
async fn search(
    State(app): State<App>,
    Query(query): Query<SearchQuery>, sel: Sel) -> PageResult {
    if !app.open("items") && !app.open("zones") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let q = query.q.trim().to_string();
    let mut hits = if q.is_empty() {
        Vec::new()
    } else {
        app.with(|s| s.search(&q, 200))?
    };
    // A partial release still needs filtering: with items open and zones held
    // back, an unfiltered search answers with creature and zone names whose
    // pages are shut. Each kind is dropped by the section its page belongs to,
    // which is the same mapping the handlers are gated on.
    hits.retain(|h| match h.kind.as_str() {
        "item" => app.open("items"),
        "creature" | "zone" => app.open("zones"),
        _ => true,
    });
    Ok(page("Search", "search", &nav, views::search(&q, &hits)))
}

#[derive(Deserialize)]
struct ItemsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    having: String,
    #[serde(default)]
    page: i64,
}

/// How many items a page of the browser shows.
const ITEMS_PER_PAGE: i64 = 100;

async fn item_list(
    State(app): State<App>,
    Query(query): Query<ItemsQuery>, sel: Sel) -> PageResult {
    if !app.open("items") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let q = query.q.trim().to_string();
    let having = query.having.trim().to_string();
    // Floored *and* capped. It used to be floored only, so `?page=` with a
    // large enough number overflowed the multiply below — which release
    // wraps silently and debug panics on, a difference in behaviour between
    // builds that nobody would find until it was a 500 in production.
    //
    // Saturating rather than clamped to the real last page, because that is
    // not known until the query has run: a page past the end returns nothing
    // and says "page N of M", which is a true answer to an odd question.
    let n = query.page.max(0);
    let list = app.with(|s| {
        s.items(&q, &having, ITEMS_PER_PAGE, n.saturating_mul(ITEMS_PER_PAGE))
    })?;
    Ok(page(
        "Items",
        "items",
        &nav, views::item_list(&q, &having, n, ITEMS_PER_PAGE, &list),
    ))
}

async fn item(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(q): Query<ServerQuery>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("item", &name).unwrap_or(name);
    if !app.open("items") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rs = chosen_ruleset(&app, q.s.as_deref());
    // The catalogue's entry, where there is one and the item has been met.
    // Fetched here rather than inside item() so the gate stays in the store,
    // in one function, rather than being re-decided by every caller.
    // Every item the name stands for, not the first: 3,516 catalogue names
    // belong to more than one, and the page shows them all.
    let known = app.with(|s| s.catalogue_entries(&name))?;
    match app.with(|s| s.item(&name, rs.as_deref()))? {
        Some(mut p) => {
            // Everything an item page says about something *else* answers to
            // that thing's lock, not to the items one. This is the same rule
            // the quest page follows for the achievement it names, and the
            // spell page for the items carrying it; the item page is the one
            // that never got it, and it is the page with the most to say
            // about its neighbours.
            //
            // Releasing items on its own published thirteen dead links off a
            // handful of pages — every creature that drops the item, every
            // zone it drops in, every tradeskill that makes it — which is
            // exactly what the release list exists to stop.
            //
            // Cleared *and* marked hidden, which are two different jobs.
            // Clearing keeps the locked section's names and links off the
            // page; the mark stops the block rendering "no drop of this item
            // has been observed" over the top, which would be the page
            // asserting an absence the database can see is not there.
            let hidden = views::Hidden {
                // A drop is a creature in a zone, and both are gated on zones.
                drops: !app.open("zones"),
                // A merchant is a creature too, and where it stands is a zone.
                vendors: !app.open("zones"),
                recipes: !app.open("skills"),
            };
            if hidden.drops {
                p.sources.clear();
            }
            if hidden.vendors {
                p.vendors.clear();
            }
            if hidden.recipes {
                p.made_by.clear();
                p.used_in.clear();
                p.seen_made_by.clear();
                p.seen_used_in.clear();
            }
            if !app.open("quests") {
                p.wanted_by.clear();
                p.turnins.clear();
            }
            if !app.open("spells") {
                p.spells.clear();
                p.teaches = None;
            }
            // Where each merchant stands, when the vendor table is shown.
            let spots = if p.vendors.is_empty() { Vec::new() } else { app.with(|s| s.npc_spots())? };
            // The achievements it is a piece of, answering to that lock.
            let achievements = if app.open("achievements") {
                app.with(|s| s.item_achievements(&p.name))?
            } else {
                Vec::new()
            };
            Ok(page(&p.name, "", &nav, views::item(&p, &known, hidden, &spots, &achievements)))
        }
        None => Ok(missing(&nav, &format!("No item called “{name}”."))),
    }
}

#[derive(Deserialize)]
struct TierQuery {
    /// Narrow a creature's loot to one difficulty tier.
    d: Option<u8>,
    /// Which server's rules to read the evidence under.
    ///
    /// A query parameter rather than a path segment so that one server choice
    /// does not fork twenty routes, and still rides in the URL — a link to a
    /// Mischief loot table has to show the same thing to whoever opens it,
    /// which a cookie could not promise.
    s: Option<String>,
}

/// Just the server, for pages that have no other parameters.
#[derive(Deserialize)]
struct ServerQuery {
    s: Option<String>,
}

/// Resolve a chosen server to the ruleset its evidence should be read under.
///
/// `None` means no filtering: either nobody chose, or the choice names a
/// server we have no rules for. Showing everything is the honest answer to
/// "which rules?" when nobody has said — and the picker makes the choice
/// available rather than guessing one.
fn chosen_ruleset(app: &App, server: Option<&str>) -> Option<String> {
    let server = server?;
    if server.is_empty() {
        return None;
    }
    app.with(|st| st.ruleset_of(server)).ok().flatten()
}

async fn creature(
    State(app): State<App>,
    Path(name): Path<String>,
    Query(q): Query<TierQuery>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("npc", &name).unwrap_or(name);
    if !app.open("zones") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rs = chosen_ruleset(&app, q.s.as_deref());
    // The quest steps it counts for or is named by, linked back. Only when
    // quests are open, and only to quests that are.
    let (qname, mut steps) = if app.open("quests") {
        app.with(|s| s.npc_quest_steps(&name))?
    } else {
        (None, Vec::new())
    };
    if !steps.is_empty() {
        let quests = app.with(|s| s.quests())?;
        steps.retain(|st| quests.iter().any(|v| v.name.eq_ignore_ascii_case(&st.quest)));
    }
    let quests = if steps.is_empty() { Vec::new() } else { app.with(|s| s.quests())? };
    // The levels the game sent for it: only kill-step creatures have any.
    let levels = app.with(|s| s.npc_levels(&name))?;
    match app.with(|s| s.creature(&name, q.d, rs.as_deref()))? {
        Some(p) => Ok(page(&p.name, "zones", &nav, views::creature(&p, &steps, &quests, &levels))),
        // Nothing else known about it, but a quest names it: a page saying so.
        None if !steps.is_empty() => {
            let n = qname.unwrap_or(name);
            Ok(page(&n, "zones", &nav, views::creature_stub(&n, &steps, &quests, &levels)))
        }
        None => Ok(missing(&nav, &format!("No creature called “{name}”."))),
    }
}

async fn zone(State(app): State<App>, Path(name): Path<String>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("zone", &name).unwrap_or(name);
    if !app.open("zones") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    // Either form resolves: the shortname the links now use, and the display
    // name every link used before and every old bookmark still carries.
    let name = app
        .with(|s| s.zone_by_short(&name))?
        .unwrap_or(name);
    match app.with(|s| s.zone(&name))? {
        Some(mut p) => {
            // Where its zone points lead and the portals that use them.
            let short = p.zone_short.clone().or_else(|| map_short_for(&app, &p.name));
            let (points, doors) = match &short {
                Some(sh) => app.with(|s| s.zone_links(sh))?,
                None => (Vec::new(), Vec::new()),
            };
            let teleports = match &short {
                Some(sh) => app.with(|s| s.zone_teleports(sh))?,
                None => Vec::new(),
            };
            let mut paged: Vec<String> = Vec::new();
            for z in points.iter().map(|x| &x.to_zone).chain(doors.iter().map(|d| &d.to_zone))
                .chain(teleports.iter().map(|t| &t.to_zone)) {
                if !paged.contains(z) && app.with(|s| s.zone_has_page(z))? {
                    paged.push(z.clone());
                }
            }
            for d in &doors {
                p.markers.push(eqdb_core::store::ZoneMarkerView {
                    name: if d.to_zone == p.name {
                        "Portal elsewhere in this zone".to_string()
                    } else {
                        format!("To {}", d.to_zone)
                    },
                    x: d.x, y: d.y, z: d.z, kind: "zone".into(), page: None,
                });
            }
            let links = views::ZoneLinks { points: &points, doors: &doors, teleports: &teleports,
                                           paged: &paged };
            // The picture is an asset, not a row: it comes from the client's
            // geometry and is the same for everybody, so it travels the way
            // the spell icon sheets do rather than through a bundle. A site
            // with no maps installed simply has no map section.
            let svg = p.zone_short.as_deref().and_then(|s| zone_map_svg(&app, s))
                .or_else(|| map_short_for(&app, &p.name).and_then(|s| zone_map_svg(&app, &s)));
            let body = views::zone(&p, svg.as_deref(), &links);
            Ok(page(&p.name, "zones", &nav, body))
        }
        None => Ok(missing(&nav, &format!("No zone called “{name}”."))),
    }
}

/// Every task step done in a zone, on its map and labelled.
async fn zone_tasks(State(app): State<App>, Path(name): Path<String>, sel: Sel) -> PageResult {
    let name = views::from_slug("zone", &name).unwrap_or(name);
    if !app.open("zones") || !app.open("quests") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let name = app.with(|s| s.zone_by_short(&name))?.unwrap_or(name);
    let Some(p) = app.with(|s| s.zone(&name))? else {
        return Ok(missing(&nav, &format!("No zone called “{name}”.")));
    };
    let pts = app.with(|s| s.zone_task_locations(&p.name))?;
    if pts.is_empty() {
        return Ok(missing(&nav, &format!("No task steps have been located in {}.", p.name)));
    }
    let quests = app.with(|s| s.quests())?;
    let svg = p.zone_short.as_deref().and_then(|s| zone_map_svg(&app, s))
        .or_else(|| map_short_for(&app, &p.name).and_then(|s| zone_map_svg(&app, &s)));
    let body = views::zone_tasks(&p.name, &pts, &quests, svg.as_deref());
    Ok(page(&format!("Task steps in {}", p.name), "zones", &nav, body))
}

async fn expansion_list(
    State(app): State<App>,
    sel: Sel,
) -> PageResult {
    if !app.open("expansions") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rows = app.with(|s| s.expansions())?;
    if rows.is_empty() {
        return Ok(missing(&nav,
                          &format!("No expansions are on file.")));
    }
    Ok(page("Expansions", "expansions", &nav, views::expansions(&rows)))
}

async fn expansion(
    State(app): State<App>,
    Path(name): Path<String>,
    sel: Sel,
) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("expansion", &name).unwrap_or(name);
    if !app.open("expansions") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    match app.with(|s| s.expansion(&name))? {
        Some(p) => Ok(page(&p.name, "expansions", &nav, views::expansion(&p))),
        None => Ok(missing(&nav,
                           &format!("No expansion called “{name}”."))),
    }
}

async fn server_list(
    State(app): State<App>,
    sel: Sel,
) -> PageResult {
    if !app.open("servers") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rows = app.with(|s| s.servers_all())?;
    if rows.is_empty() {
        return Ok(missing(&nav,
                          &format!("No servers are on file.")));
    }
    Ok(page("Servers", "servers", &nav, views::servers(&rows)))
}

async fn zone_list(State(app): State<App>, Query(query): Query<SearchQuery>,
    sel: Sel) -> PageResult {
    if !app.open("zones") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let zones = app.with(|s| s.zones())?;
    let index = app.with(|s| s.zone_expansion_index())?;
    Ok(page("Zones", "zones", &nav, views::zone_list(&zones, &index, &query.q)))
}

async fn skill_list(State(app): State<App>, sel: Sel) -> PageResult {
    if !app.open("skills") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let skills = app.with(|s| s.skills())?;
    Ok(page("Tradeskills", "skills", &nav, views::skill_list(&skills)))
}

async fn skill(State(app): State<App>, Path(name): Path<String>,
    Query(query): Query<SearchQuery>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("skill", &name).unwrap_or(name);
    if !app.open("skills") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let recipes = app.with(|s| s.skill(&name))?;
    let observed = app.with(|s| s.observed_for_skill(&name))?;
    Ok(page(
        &name,
        "skills",
        &nav, views::skill(&name, &recipes, &observed, &query.q),
    ))
}

#[derive(Deserialize)]
struct AaQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    class: String,
    #[serde(default)]
    expansion: String,
}

async fn aa_list(
    State(app): State<App>,
    Query(query): Query<AaQuery>, sel: Sel) -> PageResult {
    if !app.open("aa") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let game = aa_game(&app)?;
    if !game.is_empty() {
        // ?class= from the old filter form goes to the class page.
        if let Some(n) = views::aa_class_number(&query.class) {
            return Ok(Redirect::permanent(&format!("/aa/class/{}", views::AA_CLASSES[n - 1].1))
                .into_response());
        }
        return Ok(page("Alternate Advancement", "aa", &nav, views::aa_game_list(game, &query.q)));
    }
    let category = query.category.trim().to_string();
    let q = query.q.trim().to_string();
    let class = query.class.trim().to_string();
    let expansion = query.expansion.trim().to_string();
    let categories = app.with(|s| s.aa_categories())?;
    let classes = app.with(|s| s.aa_classes())?;
    let expansions = app.with(|s| s.aa_expansions())?;
    let rows = app.with(|s| s.aa_list(&category, &q, &class, &expansion))?;
    Ok(page(
        "Alternate Advancement",
        "aa",
        &nav, views::aa_list(
            &categories, &classes, &expansions,
            &category, &class, &expansion, &q, &rows,
        ),
    ))
}

/// Every version of the AA a link names, by slug: one, or one per class.
///
/// Matched on the slug, the form a link carries: a hand-written name and the
/// game's spelling can differ by an apostrophe.
fn aa_versions<'a>(game: &'a [eqdb_core::store::AaAbility], key: &str) -> Vec<&'a eqdb_core::store::AaAbility> {
    let k = eqdb_core::slug(key);
    game.iter().filter(|a| eqdb_core::slug(&a.name) == k).collect()
}

/// A link to one rank of a merged "Item:" family by its old name
/// ("item_form_of_endurance_iii"): the family and the rank it names.
fn aa_rank_link<'a>(
    game: &'a [eqdb_core::store::AaAbility],
    key: &str,
) -> Option<(&'a eqdb_core::store::AaAbility, i64)> {
    let k = eqdb_core::slug(key);
    game.iter().find_map(|a| {
        a.ranks.iter()
            .find(|r| !r.name.is_empty() && eqdb_core::slug(&r.name) == k)
            .map(|r| (a, r.rank))
    })
}

/// Items whose clicky grants each rank of an "Item:" AA, by rank.
fn aa_granted_by(
    app: &App,
    a: &eqdb_core::store::AaAbility,
) -> Result<std::collections::HashMap<i64, Vec<(String, String)>>, AppError> {
    let mut out = std::collections::HashMap::new();
    if !app.open("items") {
        return Ok(out);
    }
    for r in &a.ranks {
        let name = if r.name.is_empty() { &a.name } else { &r.name };
        if let Some(spell) = name.strip_prefix("Item: ") {
            let items = app.with(|s| s.items_with_effect_named(spell))?;
            if !items.is_empty() {
                out.insert(r.rank, items);
            }
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct AaCardQuery {
    rank: Option<i64>,
    level: Option<i64>,
    #[serde(default)]
    class: String,
}

/// The version a card shows: the one for `class` when the name has several.
fn aa_pick(
    app: &App,
    key: &str,
    class: &str,
) -> Result<Option<(eqdb_core::store::AaAbility, Option<i64>)>, AppError> {
    let game = aa_game(app)?;
    let mut versions = aa_versions(game, key);
    let mut implied = None;
    if versions.is_empty() {
        match aa_rank_link(game, key) {
            Some((fam, r)) => { versions = vec![fam]; implied = Some(r); }
            None => return Ok(None),
        }
    }
    let rendered = aa_render_descriptions(app, &versions)?;
    let want = views::aa_class_number(class);
    let pick = want
        .and_then(|n| rendered.iter().position(|a| a.classes & (1 << n) != 0))
        .unwrap_or(0);
    Ok(rendered.into_iter().nth(pick).map(|a| (a, implied)))
}

/// The hover card for an AA, as an HTML fragment. `?rank=N` for one rank,
/// `?class=rogue` to choose among per-class versions of one name.
async fn card_aa(
    State(app): State<App>,
    Path(key): Path<String>,
    Query(q): Query<AaCardQuery>,
) -> Response {
    if !app.open("aa") {
        return Html(String::new()).into_response();
    }
    match aa_pick(&app, &key, &q.class) {
        Ok(Some((a, implied))) => {
            let r = aa_want_rank(&a, q.rank.or(implied), q.level);
            card(views::aa_tooltip(&a, r))
        }
        _ => Html(String::new()).into_response(),
    }
}

/// One AA card, standalone, for an iframe on the video guide site. The same
/// bargain as `/embed/spell`: the stylesheet inlined so the embed cannot be
/// broken by the host page's CSS.
async fn embed_aa(
    State(app): State<App>,
    Path(key): Path<String>,
    Query(q): Query<AaCardQuery>,
) -> PageResult {
    if !app.open("aa") {
        return Ok((StatusCode::NOT_FOUND, "no such ability").into_response());
    }
    let Some((a, implied)) = aa_pick(&app, &key, &q.class)? else {
        return Ok((StatusCode::NOT_FOUND, "no such ability").into_response());
    };
    let card = views::aa_tooltip(&a, aa_want_rank(&a, q.rank.or(implied), q.level));
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} | eqdb</title><style>{}\n\
         body {{ margin: 0; background: transparent; }}\n\
         .tt-spell {{ margin: 0; }}\n\
         </style></head><body>{}</body></html>",
        html_escape(&a.name),
        style::TOOLTIP_CSS,
        card.into_string()
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        Html(html),
    )
        .into_response())
}

/// One AA from the game's data, as JSON: every rank seen, descriptions
/// rendered. For the guide site to bake tooltips from at build time.
fn aa_game_json(a: &eqdb_core::store::AaAbility) -> serde_json::Value {
    serde_json::json!({
        "name": a.name,
        "id": a.id,
        "url": format!("https://eqdb.hammackj.com{}", views::aa_url(&a.name)),
        "embed": format!("https://eqdb.hammackj.com/embed/aa/{}", eqdb_core::slug(&a.name)),
        "category": views::aa_tab_name(a.r#type).to_lowercase(),
        "activated": a.activated,
        "classes": a.classes,
        "class_names": (1..=16usize).filter(|n| a.classes & (1 << n) != 0)
            .map(|n| views::AA_CLASSES[n - 1].0).collect::<Vec<_>>(),
        "timer": a.timer,
        "max_rank": a.max_rank,
        "ranks": a.ranks.iter().map(|r| serde_json::json!({
            "rank": r.rank, "level": r.level, "cost": r.cost, "total_cost": r.total_cost,
            "recast": r.recast, "spell": r.spell, "description": r.description,
            "name": if r.name.is_empty() { &a.name } else { &r.name },
        })).collect::<Vec<_>>(),
    })
}

/// AA rank descriptions with the client's placeholders filled in.
///
/// An AA's text quotes its rank's spell: `*@%N` is that spell's name,
/// `*@%Z` its duration, `*@*$2%N` the spell in slot 2 of that spell. A bare
/// `#1` reads the AA's own effect slot 1. The chains are resolved to plain
/// `*<id>` here so the spell renderer, which reads one level, can do the rest.
/// What cannot be resolved stays as written.
fn aa_render_descriptions(
    app: &App,
    versions: &[&eqdb_core::store::AaAbility],
) -> Result<Vec<eqdb_core::store::AaAbility>, AppError> {
    use eqdb_core::spells::{self, Effect};
    let own: Vec<i64> = versions.iter().flat_map(|a| a.ranks.iter().map(|r| r.spell))
        .filter(|s| *s > 0).collect();
    let first = app.with(|s| s.spell_refs(&[], &own))?;
    let aa_effects = |r: &eqdb_core::store::AaRank| -> Vec<Effect> {
        r.effects.iter().filter_map(|e| Some(Effect {
            slot: e.get("slot")?.as_i64()?,
            spa: e.get("spa").and_then(|v| v.as_i64()).unwrap_or(0),
            base: e.get("base").and_then(|v| v.as_i64()).unwrap_or(0),
            base2: e.get("base2").and_then(|v| v.as_i64()).unwrap_or(0),
            calc: 0,
            max: 0,
        })).collect()
    };
    let mut out: Vec<eqdb_core::store::AaAbility> = versions.iter().map(|a| (*a).clone()).collect();
    let mut texts: Vec<(usize, usize, String, Vec<Effect>)> = Vec::new();
    for (ai, a) in out.iter().enumerate() {
        for (ri, r) in a.ranks.iter().enumerate() {
            let own = first.iter().find(|f| r.spell > 0 && f.id as i64 == r.spell);
            let mut t = String::with_capacity(r.description.len());
            let d = r.description.as_str();
            let mut i = 0;
            while i < d.len() {
                let rest = &d[i..];
                if let (Some(sp), true) = (own, rest.starts_with("*@*")) {
                    // *@*#2 / *@*$2 / *@*@2: an id held in the rank spell's slot.
                    let tail = &rest[3..];
                    let w = tail.chars().next().unwrap_or(' ');
                    let digits: String = tail.chars().skip(1).take_while(|c| c.is_ascii_digit()).collect();
                    if matches!(w, '#' | '$' | '@') && !digits.is_empty() {
                        let n: i64 = digits.parse().unwrap_or(-1);
                        if let Some(e) = sp.effects.iter().find(|e| e.slot == n) {
                            let id = match w { '#' => e.base, '@' => if e.max == 0 { e.base } else { e.max }, _ => e.base2 };
                            t.push_str(&format!("*{id}"));
                            i += 4 + digits.len();
                            continue;
                        }
                    }
                }
                if r.spell > 0 && rest.starts_with("*@") && !rest[2..].starts_with(|c: char| c.is_ascii_digit()) {
                    t.push_str(&format!("*{}", r.spell));
                    i += 2;
                    continue;
                }
                let c = rest.chars().next().unwrap();
                t.push(c);
                i += c.len_utf8();
            }
            texts.push((ai, ri, t, aa_effects(r)));
        }
    }
    let rows: Vec<(&str, &[Effect])> = texts.iter().map(|(_, _, t, e)| (t.as_str(), e.as_slice())).collect();
    let refs = app.with(|s| s.spell_refs(&rows, &own))?;
    for (ai, ri, t, e) in &texts {
        out[*ai].ranks[*ri].description = spells::render_with(t, e, spells::Duration::Instant, &refs);
    }
    // An "Item:" family's ranks are its spells: "Form of Rejuvenation IV" is
    // what an item clicks for rank 4. Ranks no character has reached yet are
    // filled from those spells so the ladder and its items show whole.
    for a in &mut out {
        let Some(base) = a.name.strip_prefix("Item: ").map(str::to_string) else { continue };
        if eqdb_core::store::numbered_name(&base).is_some() && a.ranks.iter().all(|r| r.name.is_empty()) {
            continue; // not a family: its own name already ends in a numeral
        }
        let have: std::collections::HashSet<i64> = a.ranks.iter().map(|r| r.rank).collect();
        for n in 1..=a.max_rank.min(200) {
            if have.contains(&n) {
                continue;
            }
            let spell = format!("{base} {}", eqdb_core::store::roman(n));
            let Some(&id) = app.with(|s| s.spell_ids_named(&spell, 1))?.first() else { continue };
            let Some(p) = app.with(|s| s.spell(id))? else { continue };
            a.ranks.push(eqdb_core::store::AaRank {
                rank: n,
                level: 1,
                name: format!("Item: {spell}"),
                description: views::spell_description(&p),
                inferred: true,
                ..Default::default()
            });
        }
        a.ranks.sort_by_key(|r| r.rank);
    }
    Ok(out)
}

#[derive(Deserialize)]
struct RankQuery {
    rank: Option<i64>,
    level: Option<i64>,
}

/// The rank a link asks for: `?rank=N` as given, or `?level=N` as the
/// highest seen rank trainable at that level.
fn aa_want_rank(a: &eqdb_core::store::AaAbility, rank: Option<i64>, level: Option<i64>) -> Option<i64> {
    rank.or_else(|| {
        let lv = level?;
        a.ranks.iter().filter(|r| r.level <= lv).map(|r| r.rank).max()
    })
}

/// One class's AAs.
async fn aa_class(State(app): State<App>, Path(class): Path<String>, sel: Sel) -> PageResult {
    if !app.open("aa") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let Some(n) = views::aa_class_number(&class) else {
        return Ok(missing(&nav, &format!("No class called “{class}”.")));
    };
    let slug = views::AA_CLASSES[n - 1].1;
    if class != slug {
        return Ok(Redirect::permanent(&format!("/aa/class/{slug}")).into_response());
    }
    let game = aa_game(&app)?;
    let title = format!("{} AAs", views::AA_CLASSES[n - 1].0);
    Ok(page(&title, "aa", &nav, views::aa_game_class(game, n)))
}

#[derive(Deserialize)]
struct AaApiQuery {
    #[serde(default)]
    class: String,
    #[serde(default)]
    name: String,
}

/// AA recasts for Norrlog's class panels.
///
/// `GET /api/aa?class=rogue` (or `class=9`, `class=ROG`), optionally
/// `&name=...` for one ability. Each entry: name, id, classes (bitmask),
/// activated, timer (shared reuse timer id), max_rank, and the ranks seen,
/// each `{rank, recast}` with recast in seconds. Passives are left out
/// unless asked for by name.
async fn api_aa_class(
    State(app): State<App>,
    Query(q): Query<AaApiQuery>,
) -> Result<Response, AppError> {
    if !app.open("aa") {
        return Ok((StatusCode::NOT_FOUND, "alternate advancement is not open").into_response());
    }
    let game = aa_game(&app)?;
    let class = if q.class.trim().is_empty() { None } else {
        match views::aa_class_number(&q.class) {
            Some(n) => Some(n),
            None => return Ok((StatusCode::BAD_REQUEST, "unknown class").into_response()),
        }
    };
    let name = q.name.trim().to_lowercase();
    if class.is_none() && name.is_empty() {
        return Ok((StatusCode::BAD_REQUEST, "give class= or name=").into_response());
    }
    let out: Vec<serde_json::Value> = game.iter()
        .filter(|a| class.is_none_or(|n| a.classes & (1 << n) != 0))
        .filter(|a| if name.is_empty() { a.activated } else { a.name.to_lowercase() == name })
        .map(|a| serde_json::json!({
            "name": a.name,
            "id": a.id,
            "classes": a.classes,
            "activated": a.activated,
            "category": views::aa_tab_name(a.r#type).to_lowercase(),
            "timer": a.timer,
            "max_rank": a.max_rank,
            "url": format!("https://eqdb.hammackj.com{}", views::aa_url(&a.name)),
            "ranks": a.ranks.iter().map(|r| serde_json::json!({
                "rank": r.rank, "recast": r.recast,
            })).collect::<Vec<_>>(),
        }))
        .collect();
    Ok((
        [(header::CACHE_CONTROL, "public, max-age=3600")],
        Json(serde_json::json!({ "aas": out })),
    ).into_response())
}

async fn aa(State(app): State<App>, Path(name): Path<String>, Query(rank): Query<RankQuery>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("aa", &name).unwrap_or(name);
    if !app.open("aa") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let game = aa_game(&app)?;
    let versions = aa_versions(game, &name);
    if versions.is_empty() {
        if let Some((fam, r)) = aa_rank_link(game, &name) {
            return Ok(Redirect::permanent(&format!("{}?rank={r}#rank-{r}", views::aa_url(&fam.name)))
                .into_response());
        }
    }
    if !versions.is_empty() {
        let by_id: std::collections::HashMap<i64, &eqdb_core::store::AaAbility> =
            game.iter().map(|a| (a.id, a)).collect();
        let spells: Vec<i64> = versions.iter().flat_map(|a| a.ranks.iter().map(|r| r.spell))
            .filter(|s| *s > 0).collect();
        let names = app.with(|s| s.spell_names_by_id(&spells))?;
        let title = versions[0].name.clone();
        let rendered = aa_render_descriptions(&app, &versions)?;
        let refs: Vec<&eqdb_core::store::AaAbility> = rendered.iter().collect();
        let granted = aa_granted_by(&app, refs[0])?;
        return Ok(page(&title, "aa", &nav,
            views::aa_game_page(&title, &refs, &by_id, &names,
                aa_want_rank(refs[0], rank.rank, rank.level), &granted)));
    }
    match app.with(|s| s.aa(&name))? {
        Some(p) => Ok(page(&p.name, "aa", &nav, views::aa(&p))),
        None => Ok(missing(&nav, &format!("No AA called “{name}”."))),
    }
}

async fn faction_list(State(app): State<App>, sel: Sel) -> PageResult {
    if !app.open("factions") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rows = app.with(|s| s.factions())?;
    Ok(page("Factions", "factions", &nav, views::faction_list(&rows)))
}

async fn faction(
    State(app): State<App>,
    Path(name): Path<String>, sel: Sel) -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("faction", &name).unwrap_or(name);
    if !app.open("factions") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let rows = app.with(|s| s.faction(&name))?;
    // What the client defines, which does not depend on anybody having
    // played. 619 of the 624 factions it names have never been seen to move.
    let facts = app.with(|s| s.faction_facts(&name))?;
    // A quest whose reward mentions the faction by name is a quest that
    // touches it; the client never states this as structured data, so the
    // reward text is the only handle there is.
    let needle = name.to_lowercase();
    let quests: Vec<_> = app
        .with(|s| s.quests())?
        .into_iter()
        .filter(|q| {
            q.reward.to_lowercase().contains(&needle)
                || q.notes.to_lowercase().contains(&needle)
        })
        .collect();
    if facts.is_none() && rows.is_empty() && quests.is_empty() {
        return Ok(missing(&nav, &format!("No faction called \u{201c}{name}\u{201d}.")));
    }
    let turnins = app.with(|s| s.turnins_for_faction(&name))?;
    // The client's name where it has one, so the heading reads as the game
    // spells it rather than as the URL was typed.
    let title = facts.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| name.clone());
    Ok(page(
        &title,
        "factions",
        &nav,
        views::faction(&title, facts.as_ref(), &rows, &quests, &turnins),
    ))
}

#[derive(Deserialize)]
struct AchievementQuery {
    #[serde(default)]
    category: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: i64,
}

/// How many achievements a page shows.
///
/// Skills alone has 1,070, and rendering them with their descriptions and
/// component lists came to 800KB — readable by a browser, not by a person,
/// and a long wait on a phone.
const ACHIEVEMENTS_PER_PAGE: usize = 100;

async fn achievement_list(
    State(app): State<App>,
    Query(query): Query<AchievementQuery>,
    sel: Sel,
) -> PageResult {
    if !app.open("achievements") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let all = app.with(|s| s.achievements())?;
    // Filtered on the whole path, not the leaf. "Exploration" is 33
    // different categories under 33 different expansions, and matching the
    // leaf name gathered all of them into one heap: 245 categories were
    // showing as 34.
    let category = query.category.trim().to_string();
    let q = query.q.trim().to_lowercase();

    // Everything at once is 6,574 achievements and a 3.3MB page. The
    // categories are the way in, so the landing page is the index and a
    // category or a search is what fetches rows.
    let matched: Vec<_> = if category.is_empty() && q.is_empty() {
        Vec::new()
    } else {
        all.iter()
            .filter(|a| category.is_empty() || a.path.join("/") == category)
            .filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q))
            .cloned()
            .collect()
    };
    let n = query.page.max(0) as usize;
    let shown: Vec<_> = matched
        .iter()
        .skip(n.saturating_mul(ACHIEVEMENTS_PER_PAGE))
        .take(ACHIEVEMENTS_PER_PAGE)
        .cloned()
        .collect();
    // What a component's prose can be linked to. Only sections the reader can
    // actually open contribute: an achievement that names a faction still
    // reads the same with factions held back, it just does not link.
    let mut links: Vec<(String, String)> = Vec::new();
    if app.open("factions") {
        for name in app.with(|s| s.faction_names())? {
            let url = views::faction_url(&name);
            links.push((name, url));
        }
    }
    if app.open("items") {
        for name in app.with(|s| s.met_item_names())? {
            let url = views::item_url(&name);
            links.push((name, url));
        }
        // A collection's pieces are items whose pages come from the
        // catalogue, met or not: each step that names one exactly links.
        for a in &shown {
            for r in &a.requirements {
                if app.with(|s| s.catalogue_entry(r.trim()))?.is_some() {
                    links.push((r.trim().to_string(), views::item_url(r.trim())));
                }
            }
        }
    }
    // A step that is another achievement ("Avarice, Plane of Greed
    // Scavenger") or a quest links there. Pushed last and matched longest
    // first, so a whole achievement name wins over an item named for one of
    // its words.
    for a in &all {
        let url = format!("/achievements?q={}", views::enc(&a.name));
        links.push((a.name.clone(), url));
    }
    if app.open("quests") {
        for q in app.with(|s| s.quests())? {
            let url = views::quest_url(&q);
            links.push((q.name.clone(), url));
        }
    }

    Ok(page(
        "Achievements",
        "achievements",
        &nav, views::achievement_list(
            &all, &shown, matched.len(), n, ACHIEVEMENTS_PER_PAGE,
            &category, &query.q, &links,
        ),
    ))
}

async fn quest_list(State(app): State<App>, Query(query): Query<SearchQuery>,
    sel: Sel) -> PageResult {
    if !app.open("quests") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let quests = app.with(|s| s.quests())?;
    let zones_open = app.open("zones");
    Ok(page("Quests", "quests", &nav, views::quest_list(&quests, &query.q, zones_open)))
}

/// `/quests/fof`: the quest list, at that expansion.
async fn quests_of_expansion(State(app): State<App>, Path(exp): Path<String>) -> PageResult {
    let names: Vec<String> =
        app.with(|s| s.expansions())?.into_iter().map(|e| e.name).collect();
    let hit = names.iter().find(|n| eqdb_core::store::expansion_code(n) == exp.to_lowercase());
    Ok(match hit {
        Some(n) => Redirect::to(&format!("/quests#{}", views::expansion_anchor(n))),
        None => Redirect::to("/quests"),
    }
    .into_response())
}

/// `/quests/fof/queen_of_thorns`. A wrong or stale expansion code moves to
/// the right one rather than failing: the name is what identifies the quest.
async fn quest_in(State(app): State<App>, Path((exp, name)): Path<(String, String)>,
    uri: Uri, sel: Sel) -> PageResult {
    quest_page(app, name, Some(exp), uri, sel).await
}

async fn quest(State(app): State<App>, Path(name): Path<String>, uri: Uri, sel: Sel)
    -> PageResult {
    quest_page(app, name, None, uri, sel).await
}

async fn quest_page(app: App, name: String, exp: Option<String>, uri: Uri, sel: Sel)
    -> PageResult {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("quest", &name).unwrap_or(name);
    if !app.open("quests") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    match app.with(|s| s.quest(&name))? {
        Some(mut q) => {
            // One address per quest: the old `/quest/…` form and a wrong
            // expansion both move to it.
            let canonical = views::quest_url(&q);
            let here = match &exp {
                Some(e) => format!("/quests/{}/", e),
                None => "/quest/".to_string(),
            };
            if !canonical.starts_with(&here) {
                return Ok(Redirect::permanent(&with_query(&canonical, &uri)).into_response());
            }
            // Naming an achievement is achievement data on a quest page, so it
            // answers to the achievements lock and not the quests one.
            if !app.open("achievements") {
                q.achievement.clear();
            }
            // What the giver takes, so the page can say which of two
            // acceptable items is worth carrying back.
            let turnins = app.with(|s| s.turnins_for_npc(&q.giver))?;
            // Where the giver and the NPCs a step names stand.
            let spots = app.with(|s| s.npc_spots())?;
            // What its reward chests have given up.
            let chests = app.with(|s| s.chest_drops())?;
            // Where its steps were done, its kill steps' creatures, and the
            // map of the zone most of that happened in.
            let locs = app.with(|s| s.quest_locations(&q.name))?;
            let kills = app.with(|s| s.quest_kills(&q.name))?;
            let step_npcs = app.with(|s| s.quest_step_npcs(&q.name))?;
            let mut zones: Vec<(&str, usize)> = Vec::new();
            for z in locs.iter().map(|l| l.zone.as_str()).chain(kills.iter().map(|k| k.zone.as_str())) {
                match zones.iter_mut().find(|(n, _)| *n == z) {
                    Some(e) => e.1 += 1,
                    None => zones.push((z, 1)),
                }
            }
            let main_zone = zones.iter().max_by_key(|(_, n)| *n).map(|(z, _)| *z);
            let map = main_zone.and_then(|z| {
                let short = app.with(|s| s.zone(z)).ok().flatten().and_then(|p| p.zone_short)
                    .or_else(|| map_short_for(&app, z))?;
                zone_map_svg(&app, &short).map(|svg| (z.to_string(), short, svg))
            });
            let counts = views::kill_counts(&kills);
            let mut layers = Vec::new();
            if let Some((zone, short, _)) = &map {
                for (step, target, by) in &counts {
                    let mut creatures = Vec::new();
                    for (npc, count) in by {
                        let spots = app.with(|s| s.npc_spawn_spots(npc, short))?;
                        let mine: Vec<_> = kills.iter()
                            .filter(|k| k.step == *step && k.npc.eq_ignore_ascii_case(npc)
                                && &k.zone == zone)
                            .cloned().collect();
                        creatures.push(views::KillCreature {
                            npc: npc.clone(), count: *count, kills: mine, spots,
                        });
                    }
                    if !creatures.is_empty() {
                        let target = if target.is_empty() { "kills".to_string() } else { target.clone() };
                        layers.push(views::KillLayer { step: *step, target, creatures });
                    }
                }
            }
            let mut levels: Vec<(String, String)> = Vec::new();
            for (_, _, by) in &counts {
                for (npc, _) in by {
                    if levels.iter().any(|(n, _)| n.eq_ignore_ascii_case(npc)) {
                        continue;
                    }
                    let lv = app.with(|s| s.npc_levels(npc))?;
                    if let Some(r) = eqdb_core::store::level_range(&lv) {
                        levels.push((npc.clone(), r));
                    }
                }
            }
            let title = eqdb_core::quests::split(&q.name).title;
            let extras = views::QuestExtras {
                levels: &levels,
                locs: &locs,
                map: map.as_ref().map(|(z, _, s)| (z.as_str(), s.as_str())),
                kills: &counts,
                layers: &layers,
                step_npcs: &step_npcs,
            };
            Ok(page(&title, "quests", &nav, views::quest(&q, &turnins, &spots, &chests, &extras)))
        }
        None => Ok(missing(&nav, &format!("No quest called “{name}”."))),
    }
}

async fn recipe(State(app): State<App>, Path(id): Path<String>, sel: Sel) -> PageResult {
    let nav = app.nav_sel(&sel);
    match app.with(|s| s.recipe(&id))? {
        Some(r) => Ok(page(&r.product, "skills", &nav, views::recipe(&r))),
        None => Ok(missing(&nav, &format!("No recipe with id {id}."))),
    }
}

async fn fallback(State(app): State<App>) -> Response {
    missing(&app.nav(), "No such page.")
}

// ----------------------------------------------------------------------- api

/// One spell card, standalone, for embedding in a page elsewhere.
///
/// A whole document rather than a fragment, with the stylesheet inlined, so
/// it works in an `<iframe>` from another origin where a `<link>` to this
/// site's CSS would not. That costs a copy of the stylesheet per embed and
/// buys an embed that cannot break when the blog's own CSS changes — which is
/// the failure that matters, because it would be silent and on somebody
/// else's page.
///
/// Read-only over public data, like everything else here.
/// One spell, as data.
///
/// Gated on the spells section like every other way to that data: a route
/// that answered while the pages were shut would be a hole in the lock
/// rather than a feature.
async fn api_spell(
    State(app): State<App>,
    Path(id): Path<u32>,
) -> Result<Response, AppError> {
    if !app.open("spells") {
        return Ok((StatusCode::NOT_FOUND, "spells are not open").into_response());
    }
    let Some(p) = app.with(|s| s.spell(id))? else {
        return Ok((StatusCode::NOT_FOUND, Json(serde_json::json!({
            "error": "no such spell",
            "id": id,
        })))
            .into_response());
    };
    Ok(json_ok(api::SpellJson::of(&p)))
}

/// One alternate advancement ability, by name or by the game's own id.
///
/// Both, through one path, because the two never collide: no ability is
/// named a bare number. A reader has the id -- it is the number in their own
/// `/alt act` hotkey -- while a guide being built has the name, and asking
/// them to use different routes for the same thing buys nothing.
async fn api_aa(
    State(app): State<App>,
    Path(key): Path<String>,
) -> Result<Response, AppError> {
    if !app.open("aa") {
        return Ok((StatusCode::NOT_FOUND, "alternate advancement is not open").into_response());
    }
    {
        let game = aa_game(&app)?;
        let versions: Vec<&eqdb_core::store::AaAbility> = match key.parse::<i64>() {
            Ok(id) => game.iter().filter(|a| a.id == id || a.ranks.iter().any(|r| r.id == id)).collect(),
            Err(_) => {
                let v = aa_versions(game, &key);
                if v.is_empty() { aa_rank_link(game, &key).map(|(f, _)| vec![f]).unwrap_or_default() } else { v }
            }
        };
        if !versions.is_empty() {
            let rendered = aa_render_descriptions(&app, &versions)?;
            let out: Vec<serde_json::Value> = rendered.iter().map(aa_game_json).collect();
            return Ok(json_ok(serde_json::json!({ "name": rendered[0].name, "versions": out })));
        }
    }
    let name = match key.parse::<u32>() {
        Ok(id) => match app.with(|s| s.aa_named(id))? {
            Some(name) => name,
            None => String::new(),
        },
        // A slug, a key or a display name, in that order of preference.
        Err(_) => views::from_slug("aa", &key).unwrap_or_else(|| key.clone()),
    };
    let found = if name.is_empty() { None } else { app.with(|s| s.aa(&name))? };
    let Some(p) = found else {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no such ability", "key": key })),
        )
            .into_response());
    };
    Ok(json_ok(api::AaJson::of(&p)))
}

#[derive(Deserialize)]
struct NameQuery {
    #[serde(default)]
    name: String,
}

/// Every spell in a game with exactly this name.
///
/// The consumer has names, not ids — nobody is hand-writing spell ids into
/// three hundred blog posts. A list comes back even for one hit and even for
/// none, so there is one shape to handle and no branch on the count.
async fn api_spell_named(
    State(app): State<App>,
    Query(q): Query<NameQuery>,
) -> Result<Response, AppError> {
    if !app.open("spells") {
        return Ok((StatusCode::NOT_FOUND, "spells are not open").into_response());
    }
    // A ceiling, because a name can be shared by more than a hundred rows —
    // "npcspellplaceholder" is 113 of them — and nobody asking by name wants
    // that much back.
    const MOST: i64 = 40;
    let ids = app.with(|s| s.spell_ids_named(&q.name, MOST))?;
    let mut matches = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(p) = app.with(|s| s.spell(id))? {
            matches.push(api::SpellJson::of(&p));
        }
    }
    Ok(json_ok(api::Matches {
        name: q.name.trim().to_string(),
        count: matches.len(),
        matches,
    }))
}

/// A JSON body, cached the way the pages are and readable from anywhere.
///
/// CORS is open because this is public reference data with no cookie behind
/// it — the site itself does not read this route, so there is no session for
/// a cross-origin call to borrow. It is also mostly beside the point for the
/// consumer that asked, which fetches at build time rather than in a browser.
fn json_ok<T: serde::Serialize>(body: T) -> Response {
    (
        [
            // A day, not an hour. An hour was chosen when a stale client
            // had to refetch the whole body to find out nothing had moved;
            // with an ETag it spends a 304 instead, so the window can be as
            // long as the data is stable. Spells change when the game
            // patches, which is weeks apart.
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        Json(body),
    )
        .into_response()
}

async fn embed_spell(
    State(app): State<App>,
    Path(id): Path<u32>,
) -> PageResult {
    let Some(p) = app.with(|s| s.spell(id))? else {
        return Ok((StatusCode::NOT_FOUND, "no such spell").into_response());
    };
    let card = views::spell_tooltip(&p);
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} | eqdb</title><style>{}
\
         body {{ margin: 0; background: transparent; }}
\
         .tt-spell {{ margin: 0; }}
\
         </style></head><body>{}</body></html>",
        html_escape(&p.name),
        style::TOOLTIP_CSS,
        card.into_string()
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            // Spells change when the game patches, not between page views,
            // and a stale embed now revalidates with a 304 rather than
            // refetching the card.
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        Html(html),
    )
        .into_response())
}

/// The corpus, as data.
///
/// Through the same gate the pages use. This asked the store directly and so
/// was the one reader that never saw the release list: it published 4,923
/// items, 569 creatures and 4,383 recipes while every one of those sections
/// answered 404.
async fn api_census(State(app): State<App>) -> std::result::Result<Response, AppError> {
    // Through `json_ok` like every other JSON answer. It used to return a
    // bare `Json`, which meant it alone went out with no freshness and no
    // CORS header — a difference nobody chose, visible only by reading the
    // headers of one route against another.
    Ok(json_ok(app.census()))
}

/// One quest, as data.
///
/// Behind both gates a quest page is behind: the section, and the quest's own
/// release mark, which `store.quest` applies. A held-back quest answers here
/// exactly as its page does.
async fn api_quest(
    State(app): State<App>,
    Path(name): Path<String>,
) -> std::result::Result<Response, AppError> {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("quest", &name).unwrap_or(name);
    if !app.open("quests") {
        return Ok((StatusCode::NOT_FOUND,
                   Json(serde_json::json!({"error": "not on file"}))).into_response());
    }
    Ok(match app.with(|s| s.quest(&name))? {
        Some(q) => Json(api::QuestJson::of(&q)).into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({"error": "not on file"})))
            .into_response(),
    })
}

/// One item, as data.
///
/// Carries the catalogue's stats beside the page's own evidence, under
/// `stats`, because that is what a hover card draws and fetching two routes
/// to build one card would be two round trips for one tooltip. Null for an
/// item the catalogue has nothing on, or has something on that this site has
/// not met — which the store decides and this does not second-guess.
#[derive(serde::Serialize)]
struct ItemBody {
    #[serde(flatten)]
    page: eqdb_core::store::ItemPage,
    stats: Option<api::ItemJson>,
}

async fn api_item(
    State(app): State<App>,
    Path(name): Path<String>,
) -> std::result::Result<Response, AppError> {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("item", &name).unwrap_or(name);
    // Gated exactly as the page is. The API is the same data by another
    // door, and a section held back has to be held back at both.
    if !app.open("items") {
        return Ok((StatusCode::NOT_FOUND,
                   Json(serde_json::json!({"error": "not on file"}))).into_response());
    }
    // One `stats`, but honest about how many it chose from.
    let all = app.with(|s| s.catalogue_entries(&name))?;
    let stats = all.first().map(|k| api::ItemJson::one_of(k, all.len()));
    Ok(match app.with(|s| s.item(&name, None))? {
        Some(page) => Json(ItemBody { page, stats }).into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({"error": "not on file"})))
            .into_response(),
    })
}

async fn api_creature(
    State(app): State<App>,
    Path(name): Path<String>,
) -> std::result::Result<Response, AppError> {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("npc", &name).unwrap_or(name);
    // Gated exactly as the page is. The API is the same data by another
    // door, and a section held back has to be held back at both.
    if !app.open("zones") {
        return Ok((StatusCode::NOT_FOUND,
                   Json(serde_json::json!({"error": "not on file"}))).into_response());
    }
    Ok(match app.with(|s| s.creature(&name, None, None))? {
        Some(p) => Json(p).into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({"error": "not on file"})))
            .into_response(),
    })
}

async fn api_zone(
    State(app): State<App>,
    Path(name): Path<String>,
) -> std::result::Result<Response, AppError> {
    // A slug addresses this page; a name still does too, so a link
    // written by hand keeps working.
    let name = views::from_slug("zone", &name).unwrap_or(name);
    // Gated exactly as the page is. The API is the same data by another
    // door, and a section held back has to be held back at both.
    if !app.open("zones") {
        return Ok((StatusCode::NOT_FOUND,
                   Json(serde_json::json!({"error": "not on file"}))).into_response());
    }
    Ok(match app.with(|s| s.zone(&name))? {
        Some(p) => Json(p).into_response(),
        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({"error": "not on file"})))
            .into_response(),
    })
}

/// How many spells fit on one page of the list.
const SPELLS_PER_PAGE: i64 = 60;

/// The highest level a character reaches. Above this the spell file's level
/// column holds sentinels rather than levels, so a filter offering 254 would
/// be offering a number nobody is.
/// The one game this site is about.
///
/// It was a path segment until the split gave EverQuest Legends its own site.
/// Every row still carries a `game` column holding this and every handler
/// still binds `game` from here, so the queries underneath are untouched
/// while the URLs above stop asking for something there is only one of.
/// Taking the column out is the next step and a separate one.
const PLAYER_LEVEL_CAP: i64 = 130;

#[derive(Deserialize, Default)]
struct SpellQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    class: String,
    /// Present when the reader has asked to see the forty thousand rows no
    /// player class can cast.
    #[serde(default)]
    all: String,
    #[serde(default)]
    sort: String,
    #[serde(default)]
    page: i64,
    #[serde(default)]
    expansion: String,
    /// The client's own grouping, matched against either level of it -- so
    /// "Direct Damage" and "Fire" both narrow, and a reader does not have to
    /// know which is the category and which the subcategory.
    #[serde(default)]
    category: String,
    /// A level to compare against, 1..130. Empty means no level filter.
    #[serde(default)]
    level: String,
    /// "up" for that level and above, anything else for that level and below.
    #[serde(default)]
    dir: String,
}

async fn spell_list(
    State(app): State<App>,
    Query(q): Query<SpellQuery>, sel: Sel) -> PageResult {
    if !app.open("spells") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let n = q.page.max(0);
    let castable = q.all.is_empty();
    let class = (!q.class.is_empty()).then_some(q.class.as_str());
    let sort = eqdb_core::store::SpellSort::parse(&q.sort);
    // A level outside what a character can be is not a filter, it is a typo,
    // and is dropped rather than returning nothing.
    let level = q
        .level
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|v| (1..=PLAYER_LEVEL_CAP).contains(v))
        .map(|v| (v, q.dir == "up"));
    let (rows, total) = app.with(|s| {
        s.spells(
            &q.q,
            class,
            castable,
            sort,
            &q.expansion,
            &q.category,
            level,
            SPELLS_PER_PAGE as usize,
            n.saturating_mul(SPELLS_PER_PAGE) as usize,
        )
    })?;
    let expansions = app.with(|s| s.spell_expansions())?;
    let categories = app.with(|s| s.spell_categories())?;
    Ok(page(
        "Spells",
        "spells",
        &nav, views::spell_list(
            &q.q, &q.class, castable, sort, n, SPELLS_PER_PAGE, &rows, total,
            &expansions, &categories, &q.expansion, &q.category, &q.level, &q.dir,
        ),
    ))
}

async fn spell(
    State(app): State<App>,
    Path(id): Path<String>, sel: Sel) -> PageResult {
    if !app.open("spells") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let Ok(id) = id.parse::<u32>() else {
        return Ok(missing(&nav, "A spell is named by its number."));
    };
    match app.with(|s| s.spell(id))? {
        Some(mut p) => {
            // "Items with this effect" is item data on a spell page, so it
            // answers to the items lock and not the spells one. Releasing
            // spells alone would otherwise publish item names — most of what
            // an item page shows — each linking to a 404.
            if !app.open("items") {
                p.on_items.clear();
                p.on_items_total = 0;
            }
            // Likewise the other way: what a patch did to a spell is patch
            // data on a spell page, and every date in it links to a page
            // that answers 404 while patches are held back.
            let history = if app.open("patches") {
                app.with(|s| s.spell_history(id))?
            } else {
                Vec::new()
            };
            Ok(page(&p.name, "spells", &nav, views::spell(&p, &history)))
        }
        None => Ok(missing(
            &nav,
            &format!("No spell {id}."),
        )),
    }
}

/// Every patch that has been compared.
#[derive(serde::Deserialize, Default)]
struct EventsQuery {
    month: Option<String>,
    unlocks: Option<String>,
}

/// The game's event calendar: what is on, what is coming, a month grid and
/// the year's list. Dates resolve against today in Pacific, the game's zone.
async fn event_calendar(State(app): State<App>, Query(q): Query<EventsQuery>, sel: Sel)
    -> PageResult {
    use eqdb_core::calendar as c;
    if !app.open("events") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let entries = app.with(|s| s.calendar())?;
    let now = c::pacific_now();
    let today = now.date();
    let month = q.month.as_deref()
        .and_then(|m| {
            let (y, mo) = m.split_once('-')?;
            let (y, mo) = (y.parse::<i32>().ok()?, mo.parse::<u8>().ok()?);
            if !(2000..=2100).contains(&y) { return None; }
            time::Date::from_calendar_date(y, time::Month::try_from(mo).ok()?, 1).ok()
        })
        .unwrap_or_else(|| cal::first_of(today));
    let unlocks = q.unlocks.as_deref() != Some("0");
    let at = |d: time::Date| time::PrimitiveDateTime::new(d, time::Time::MIDNIGHT);
    let rows = |v: Vec<c::Occurrence>| v.iter().map(cal::Row::from).collect::<Vec<_>>();
    let running = rows(c::running(&entries, now));
    let upcoming = rows(c::occurrences(&entries, now, now + time::Duration::days(60))
        .into_iter().filter(|o| o.start > now).collect());
    let (gstart, weeks) = cal::grid_range(month);
    let grid = rows(c::occurrences(&entries, at(gstart), at(gstart + time::Duration::days(weeks * 7))));
    let y0 = time::Date::from_calendar_date(month.year(), time::Month::January, 1).expect("jan 1");
    let y1 = time::Date::from_calendar_date(month.year() + 1, time::Month::January, 1).expect("jan 1");
    let year = rows(c::occurrences(&entries, at(y0), at(y1))
        .into_iter().filter(|o| o.start.year() == month.year()).collect());
    let p = cal::EventsPage { today, month, running, upcoming, grid, year, unlocks };
    Ok(page("Events", "events", &nav, cal::events(&p)))
}

async fn patch_list(State(app): State<App>, sel: Sel) -> PageResult {
    if !app.open("patches") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    let patches = app.with(|s| s.patches())?;
    Ok(page("Patches", "patches", &nav, views::patch_list(&patches)))
}

/// One patch, addressed by the date a reader would call it.
async fn patch(State(app): State<App>, Path(date): Path<String>, sel: Sel) -> PageResult {
    if !app.open("patches") {
        return Ok(locked(&app));
    }
    let nav = app.nav_sel(&sel);
    match app.with(|s| s.patch(&date))? {
        Some(p) => {
            let media = patch_media(&app, &p.label);
            Ok(page(
                &format!("Patch {}", p.date),
                "patches",
                &nav, views::patch(&p, &media),
            ))
        }
        None => Ok(missing(&nav, &format!("No patch on {date}."))),
    }
}

/// `assets/patch-media/<label>/media.json`, written by
/// `tools/render-patch-media.py`: renders of what a patch added to the art.
#[derive(Deserialize)]
struct PatchMedia {
    groups: Vec<PatchMediaGroup>,
}

#[derive(Deserialize)]
struct PatchMediaGroup {
    title: String,
    #[serde(default)]
    wide: bool,
    items: Vec<PatchMediaItem>,
}

#[derive(Deserialize)]
struct PatchMediaItem {
    file: String,
    title: String,
    #[serde(default)]
    note: String,
}

/// A patch label or a picture's stem: lowercase, digits and hyphens.
///
/// Both halves of a `/static/patch-media/` path pass through this, which
/// rules out `..`, a slash and every other way out of the directory without
/// having to list them.
fn media_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A patch-media file's content type: a PNG still or a GIF animation, with a
/// stem `media_name` accepts. Anything else is not one.
fn media_kind(file: &str) -> Option<&'static str> {
    let (stem, kind) = if let Some(stem) = file.strip_suffix(".png") {
        (stem, "image/png")
    } else {
        (file.strip_suffix(".gif")?, "image/gif")
    };
    media_name(stem).then_some(kind)
}

/// The renders of what a patch added to the client's art, in their groups.
///
/// A patch has them when `tools/render-patch-media.py` has a table for it
/// and has been run. A listed file that is not there is left out rather than
/// drawn as a broken image, and a group left empty by that goes too.
fn patch_media(app: &App, label: &str) -> Vec<views::MediaGroup> {
    if !media_name(label) {
        return Vec::new();
    }
    let dir = app.assets.join("patch-media").join(label);
    let Ok(text) = std::fs::read_to_string(dir.join("media.json")) else {
        return Vec::new();
    };
    let Ok(media) = serde_json::from_str::<PatchMedia>(&text) else {
        return Vec::new();
    };
    media
        .groups
        .into_iter()
        .map(|g| views::MediaGroup {
            title: g.title,
            wide: g.wide,
            items: g
                .items
                .into_iter()
                .filter(|i| media_kind(&i.file).is_some() && dir.join(&i.file).is_file())
                // Versioned by size and modification time: a picture is cached
                // for a week under its URL, so a re-render (the 1 Dec renders
                // were shrunk after they shipped) would otherwise go unseen.
                // The route ignores the query.
                .map(|i| {
                    let v = std::fs::metadata(dir.join(&i.file))
                        .map(|m| {
                            let t = m
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map_or(0, |d| d.as_secs());
                            format!("{:x}{:x}", m.len(), t)
                        })
                        .unwrap_or_default();
                    (format!("/static/patch-media/{label}/{}?v={v}", i.file), i.title, i.note)
                })
                .collect(),
        })
        .filter(|g| !g.items.is_empty())
        .collect()
}

/// One render out of `assets/patch-media/<label>/`.
async fn patch_media_file(
    State(app): State<App>,
    Path((label, file)): Path<(String, String)>,
) -> Response {
    let Some(kind) = media_kind(&file).filter(|_| app.open("patches") && media_name(&label))
    else {
        return (StatusCode::NOT_FOUND, "no such picture").into_response();
    };
    match std::fs::read(app.assets.join("patch-media").join(&label).join(&file)) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "public, max-age=604800"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "no such picture").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::{raw_rest, Released};

    /// Every way out of the patch-media directory is refused by the name
    /// check alone.
    #[test]
    fn patch_media_names_stay_in_their_directory() {
        use super::{media_kind, media_name};
        assert!(media_name("2026-12-01-post-patch"));
        assert_eq!(media_kind("polove.png"), Some("image/png"));
        assert_eq!(media_kind("spin.gif"), Some("image/gif"));
        for bad in ["..", "../x", "a/b", "A", "x.png", "", "a b", "%2e%2e"] {
            assert!(!media_name(bad), "{bad:?} accepted");
        }
        for bad in ["../x.png", "x.PNG", "x.svg", ".png", "x.png.png", "media.json"] {
            assert_eq!(media_kind(bad), None, "{bad:?} accepted");
        }
    }
    use axum::http::Uri;

    /// Which content types get a validator.
    ///
    /// Tested rather than eyeballed because the failure is invisible: an
    /// untagged page still arrives, correctly, just without anything to
    /// revalidate against. Nobody reports that.
    #[test]
    fn only_pages_and_json_are_tagged() {
        use super::taggable;
        // HTML, with the charset the site actually sends.
        assert_eq!(taggable("text/html; charset=utf-8"), Some(true));
        assert_eq!(taggable("text/html"), Some(true));
        // JSON, tagged but not treated as a page — no CSP, no Vary.
        assert_eq!(taggable("application/json"), Some(false));
        assert_eq!(taggable("application/json; charset=utf-8"), Some(false));
        // Everything else passes straight through. The icon sheets are the
        // reason: hashing 140 KB of PNG to save a resend it is not making.
        assert_eq!(taggable("image/png"), None);
        assert_eq!(taggable("text/css"), None);
        assert_eq!(taggable("text/plain; charset=utf-8"), None);
        assert_eq!(taggable(""), None);
    }

    /// Known answers from RFC 4648. A base64 that is subtly wrong produces a
    /// policy that blocks every script on the site, and that failure shows up
    /// in a browser rather than in a build — which is the whole reason this
    /// test exists rather than a glance at the code.
    #[test]
    fn base64_agrees_with_the_rfc() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(input.as_bytes()), want, "base64({input:?})");
        }
    }

    /// The digest of a known string, encoded — the same shape a CSP hash is.
    #[test]
    fn a_script_hash_is_the_digest_of_its_bytes() {
        use sha2::{Digest, Sha256};
        // sha256("abc"), the FIPS 180-2 example, base64 of the raw digest.
        let got = super::base64(&Sha256::digest(b"abc"));
        assert_eq!(got, "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=");
    }

    /// Every script the layout inlines has to be named in the policy, or it
    /// silently stops running. Checked by hashing what `INLINE_SCRIPTS` holds
    /// and looking for each one in the policy string, so adding a script and
    /// forgetting to list it fails here rather than in somebody's browser.
    #[test]
    fn the_policy_names_every_inline_script() {
        use sha2::{Digest, Sha256};
        let policy = super::csp();
        assert!(!crate::views::INLINE_SCRIPTS.is_empty());
        for js in crate::views::INLINE_SCRIPTS {
            let want = format!("\'sha256-{}\'", super::base64(&Sha256::digest(js.as_bytes())));
            assert!(policy.contains(&want), "policy omits a script: {want}");
        }
        assert_eq!(
            policy.matches("\'sha256-").count(),
            crate::views::INLINE_SCRIPTS.len(),
            "policy names a hash that is not one of the scripts"
        );
        // The directives that make the rest mean anything.
        for d in ["default-src \'none\'", "base-uri \'none\'", "form-action \'self\'"] {
            assert!(policy.contains(d), "policy is missing {d}");
        }
        // Framing is the proxy\'s to decide; two policies intersect and this
        // one would silently break the /embed route.
        assert!(!policy.contains("frame-ancestors"));
    }

    /// The old `game:` spelling still parses. A deploy.env written when this
    /// binary served two games should not stop the site coming up; the game
    /// half is simply dropped, because there is one and naming it says
    /// nothing.
    #[test]
    fn sections_are_released_by_name() {
        let r = Released::parse("spells");
        assert!(r.open("spells"));
        assert!(!r.open("items"));

        // The prefixed form means the same thing.
        let r = Released::parse("everquest:spells");
        assert!(r.open("spells"));
        assert!(!r.open("items"));

        // And the two compose, as they always did.
        let r = Released::parse("spells; everquest:quests");
        assert!(r.open("spells"));
        assert!(r.open("quests"));
        assert!(!r.open("items"));

        // The front page is never gated, or a locked site would have no page
        // to explain itself from.
        assert!(Released::parse("spells").open(""));

        // Whitespace and case are the operator's, not the parser's.
        assert!(Released::parse("  Spells , Items  ").open("items"));

        // Unset means everything.
        let r = Released::default();
        assert!(!r.gating());
        assert!(r.open("items"));
    }

    /// A redirect points at what the client actually asked for.
    ///
    /// `Path` decodes what it captures, so building the target from it put a
    /// raw space into a Location header -- `.../item/Cloth Cap`. Browsers
    /// re-encode and follow, which is how it survived; a bare space is still
    /// not legal there.
    #[test]
    fn a_redirect_keeps_the_path_as_it_was_written() {
        let uri: Uri = "/g/everquest-legends/item/Cloth%20Cap".parse().unwrap();
        assert_eq!(raw_rest(&uri, 2), "/item/Cloth%20Cap");

        // The api and embed forms carry one more leading segment.
        let uri: Uri = "/api/g/everquest-legends/spell/451".parse().unwrap();
        assert_eq!(raw_rest(&uri, 3), "/spell/451");
        let uri: Uri = "/embed/g/everquest/spell/451".parse().unwrap();
        assert_eq!(raw_rest(&uri, 3), "/spell/451");

        // Anything the encoding could be lost in survives it.
        let uri: Uri = "/g/eql/faction/Shades%20of%20Alra%2FTest".parse().unwrap();
        assert_eq!(raw_rest(&uri, 2), "/faction/Shades%20of%20Alra%2FTest");

        // A path with fewer segments than the route promised yields nothing
        // rather than a panic or a slice of the wrong thing.
        let uri: Uri = "/g".parse().unwrap();
        assert_eq!(raw_rest(&uri, 2), "");
    }
}
