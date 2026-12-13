//! The events calendar page and the home page's "on now" panel.
//!
//! The game keeps its calendar in US Pacific time. Pages are rendered in
//! Pacific, which is right without a script; LOCALTIME_JS then rewrites each
//! `<time class="lt">` into the reader's own zone, keeping Pacific in the
//! tooltip. The month grid stays on Pacific days, as the game's own does.

use eqdb_core::calendar::{pacific_to_utc, Occurrence};
use maud::{html, Markup, PreEscaped};
use time::{Date, Duration, Month, PrimitiveDateTime};

/// One run of an event, ready to show.
pub struct Row {
    pub title: String,
    pub start: PrimitiveDateTime,
    pub end: PrimitiveDateTime,
    pub unlock: bool,
    pub yearly: bool,
    pub hot: bool,
}

impl Row {
    pub fn from(o: &Occurrence) -> Row {
        Row {
            title: o.entry.title(),
            start: o.start,
            end: o.end,
            unlock: o.entry.unlock(),
            yearly: o.entry.yearly(),
            hot: o.entry.kind == 3,
        }
    }

    /// Whole days: starts at midnight and ends at 11 PM, as the holidays do.
    fn whole_days(&self) -> bool {
        self.start.hour() == 0 && self.end.hour() == 23
    }

    fn class(&self) -> &'static str {
        if self.unlock {
            "ev unlock"
        } else if self.hot {
            "ev hot"
        } else {
            "ev"
        }
    }

    fn kind(&self) -> &'static str {
        if self.unlock {
            "Progression unlock"
        } else if self.hot {
            "Hot zones"
        } else if self.yearly {
            "Every year"
        } else {
            "Once"
        }
    }
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
                            "Nov", "Dec"];

fn hour12(h: u8) -> String {
    match h {
        0 => "12 AM".into(),
        12 => "12 PM".into(),
        h if h < 12 => format!("{h} AM"),
        h => format!("{} PM", h - 12),
    }
}

fn day_text(t: PrimitiveDateTime, year: bool) -> String {
    let m = MONTHS[t.month() as usize - 1];
    if year { format!("{m} {}, {}", t.day(), t.year()) } else { format!("{m} {}", t.day()) }
}

/// A Pacific time as `<time>`: Pacific text the script may localise.
/// `f` is "d" for a date, "t" for a date and hour.
fn when(t: PrimitiveDateTime, f: &str, year: bool) -> Markup {
    let utc = pacific_to_utc(t);
    let iso = format!("{:04}-{:02}-{:02}T{:02}:{:02}:00Z", utc.year(), utc.month() as u8, utc.day(),
                      utc.hour(), utc.minute());
    let text = match f {
        "t" => format!("{}, {}", day_text(t, year), hour12(t.hour())),
        "h" => hour12(t.hour()),
        _ => day_text(t, year),
    };
    html! { time.lt datetime=(iso) data-f=(f) data-y=(if year { "1" } else { "" }) { (text) } }
}

/// "Dec 3 – Jan 7", or "Dec 10, 2 PM – 8 PM" for a few hours.
fn span(r: &Row, year: bool) -> Markup {
    if r.whole_days() {
        html! { span.rng { (when(r.start, "d", year)) " – " (when(r.end, "d", year)) } }
    } else if r.start.date() == r.end.date() {
        html! { span.rng { (when(r.start, "t", year)) " – " (when(r.end, "h", year)) } }
    } else {
        html! { span.rng { (when(r.start, "t", year)) " – " (when(r.end, "t", year)) } }
    }
}

pub struct EventsPage {
    pub today: Date,
    /// The month shown, as its first day.
    pub month: Date,
    pub running: Vec<Row>,
    pub upcoming: Vec<Row>,
    /// Every run overlapping the grid's weeks.
    pub grid: Vec<Row>,
    /// Every run starting in the month's year.
    pub year: Vec<Row>,
    pub unlocks: bool,
}

fn month_param(d: Date) -> String {
    format!("{:04}-{:02}", d.year(), d.month() as u8)
}

fn href(month: Date, unlocks: bool) -> String {
    format!("/events?month={}{}", month_param(month), if unlocks { "" } else { "&unlocks=0" })
}

pub fn first_of(d: Date) -> Date {
    d.replace_day(1).expect("day 1")
}

/// The grid's first Sunday and how many weeks it shows.
pub fn grid_range(month: Date) -> (Date, i64) {
    let first = first_of(month);
    let start = first - Duration::days(first.weekday().number_days_from_sunday() as i64);
    let next = first_of(first + Duration::days(32));
    let last = next - Duration::days(1);
    let end = last + Duration::days(6 - last.weekday().number_days_from_sunday() as i64);
    (start, ((end - start).whole_days() + 1) / 7)
}

fn note() -> Markup {
    html! {
        p.sub { span.tzn { "Times are US Pacific." } }
    }
}

fn list(rows: &[Row], until_only: bool) -> Markup {
    html! {
        ul.events {
            @for r in rows {
                li class=(r.class()) {
                    span.evn { (r.title) }
                    " · "
                    span.when {
                        @if until_only {
                            "until " (when(r.end, if r.whole_days() { "d" } else { "t" }, false))
                        } @else {
                            (span(r, false))
                        }
                    }
                    @if r.unlock { " " span.tag { "progression" } }
                }
            }
        }
    }
}

pub fn events(p: &EventsPage) -> Markup {
    let (gstart, weeks) = grid_range(p.month);
    let prev = first_of(p.month - Duration::days(1));
    let next = first_of(p.month + Duration::days(32));
    let shown: Vec<&Row> = p.grid.iter().filter(|r| p.unlocks || !r.unlock).collect();
    html! {
        h1 { "Events" }
        (note())

        h2 { "On now" }
        @if p.running.is_empty() { p.unknown { "Nothing on the calendar right now." } }
        @else { (list(&p.running, true)) }

        h2 { "Coming up" }
        @if p.upcoming.is_empty() { p.unknown { "Nothing in the next 60 days." } }
        @else { (list(&p.upcoming, false)) }

        h2 { (Month::try_from(p.month.month() as u8).map(|m| m.to_string()).unwrap_or_default())
             " " (p.month.year()) }
        p.calnav {
            a href=(href(prev, p.unlocks)) { "‹ " (MONTHS[prev.month() as usize - 1]) }
            " · "
            a href=(href(first_of(p.today), p.unlocks)) { "this month" }
            " · "
            a href=(href(next, p.unlocks)) { (MONTHS[next.month() as usize - 1]) " ›" }
            span.sep { " | " }
            @if p.unlocks {
                a href=(href(p.month, false)) { "hide progression unlocks" }
            } @else {
                a href=(href(p.month, true)) { "show progression unlocks" }
            }
        }
        .cal {
            .dow { @for d in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] { div { (d) } } }
            @for w in 0..weeks {
                @let ws = gstart + Duration::days(w * 7);
                @let we = ws + Duration::days(6);
                .wk {
                    @for i in 0..7i64 {
                        @let d = ws + Duration::days(i);
                        @let cls = if d == p.today { "dn today" }
                                   else if d.month() != p.month.month() { "dn out" } else { "dn" };
                        div class=(cls) style={ "grid-column:" (i + 1) } { (d.day()) }
                    }
                    @for r in shown.iter().filter(|r| r.start.date() <= we && r.end.date() >= ws) {
                        @let a = (r.start.date().max(ws) - ws).whole_days() + 1;
                        @let b = (r.end.date().min(we) - ws).whole_days() + 2;
                        @let cont = r.start.date() < ws;
                        @let more = r.end.date() > we;
                        div class={ (r.class()) " bar" @if cont { " cont" } @if more { " more" } }
                            style={ "grid-column:" (a) "/" (b) }
                            title={ (r.title) " · " (day_text(r.start, true)) " – " (day_text(r.end, true))
                                    @if !r.whole_days() { ", " (hour12(r.start.hour())) "–" (hour12(r.end.hour())) " Pacific" } } {
                            @if !r.whole_days() { span.hr { (when(r.start, "h", false)) " " } }
                            (r.title)
                        }
                    }
                }
            }
        }

        h2 { "All of " (p.month.year()) }
        @let rows: Vec<&Row> = p.year.iter().filter(|r| p.unlocks || !r.unlock).collect();
        @if rows.is_empty() { p.unknown { "Nothing on file for this year." } }
        @else {
            table.evtable {
                thead { tr { th { "Event" } th { "When" } th { "" } } }
                tbody {
                    @for r in rows {
                        tr class=(r.class()) {
                            td { (r.title) }
                            td.when { (span(r, false)) }
                            td.unknown { (r.kind()) }
                        }
                    }
                }
            }
        }
        script { (PreEscaped(LOCALTIME_JS)) }
    }
}

/// The home page's panel: what is on, and what starts in the next fortnight.
pub fn home_panel(running: &[Row], soon: &[Row]) -> Markup {
    html! {
        section.onnow {
            h2 { "Events on now" }
            @if running.is_empty() { p.unknown { "Nothing on the calendar right now." } }
            @else { (list(running, true)) }
            @if !soon.is_empty() {
                h3 { "Starting soon" }
                (list(soon, false))
            }
            p { a href="/events" { "event calendar →" } }
        }
        script { (PreEscaped(LOCALTIME_JS)) }
    }
}

/// Rewrites each `<time class="lt">` into the reader's own zone, keeping the
/// Pacific text in its tooltip.
pub const LOCALTIME_JS: &str = r#"
(function () {
  var t = document.querySelectorAll('time.lt');
  if (!t.length || !window.Intl) return;
  for (var i = 0; i < t.length; i++) {
    var el = t[i], d = new Date(el.getAttribute('datetime'));
    if (isNaN(d)) continue;
    var o = { month: 'short', day: 'numeric' };
    if (el.getAttribute('data-y')) o.year = 'numeric';
    // Always the hour: a Pacific midnight is another day's morning elsewhere.
    o.hour = 'numeric';
    el.title = el.textContent + ' Pacific';
    el.textContent = el.getAttribute('data-f') === 'h'
      ? d.toLocaleTimeString([], { hour: 'numeric' }) : d.toLocaleString([], o);
  }
  // A range inside one local day names the day once: "Dec 10, 4 PM – 10 PM".
  var r = document.querySelectorAll('.rng');
  for (var k = 0; k < r.length; k++) {
    var p = r[k].querySelectorAll('time.lt');
    if (p.length !== 2) continue;
    var a = new Date(p[0].getAttribute('datetime')), b = new Date(p[1].getAttribute('datetime'));
    if (a.toDateString() === b.toDateString())
      p[1].textContent = b.toLocaleTimeString([], { hour: 'numeric' });
  }
  var z = Intl.DateTimeFormat().resolvedOptions().timeZone;
  var n = document.querySelectorAll('.tzn');
  for (var j = 0; j < n.length; j++) n[j].textContent = 'Times are in your zone (' + z + '); hover one for Pacific.';
})();
"#;
