//! What still reaches a reader as a raw token, across every castable spell.
//!
//! The card this serves counted 28 leftovers in a sample of 300. This renders
//! the whole corpus the way the page and the API do -- `render_full` with the
//! spell's own refs and quoted numbers -- and groups what is left by token, so
//! the next thing to fix is the one at the top rather than the one most
//! recently complained about.
//!
//!     cargo run --release -p eqdb-core --example placeholder-survey -- eqdb.sqlite

use eqdb_core::store::{quoted, Store};
use std::collections::HashMap;

fn main() -> anyhow::Result<()> {
    let db = std::env::args().nth(1).unwrap_or_else(|| "eqdb.sqlite".into());
    let store = Store::open_read_only(std::path::Path::new(&db))?;
    // The list page's own query, unfiltered and unpaged: whatever the site
    // will show is what should be surveyed.
    let (rows, total) = store.spells(
        "", None, false, eqdb_core::store::SpellSort::Name, "", "", None, 1 << 20, 0)?;
    eprintln!("surveying {} of {total} spell(s)", rows.len());
    let ids: Vec<u32> = rows.into_iter().map(|r| r.id).collect();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut examples: HashMap<String, (u32, String, String)> = HashMap::new();
    let (mut seen, mut castable, mut clean) = (0usize, 0usize, 0usize);

    for id in ids {
        let Some(p) = store.spell(id)? else { continue };
        seen += 1;
        if p.description.is_empty() {
            continue;
        }
        castable += 1;
        let d = eqdb_core::spells::duration(p.duration_formula, p.duration_ticks);
        let text = eqdb_core::spells::render_named(
            &p.description, &p.effects, d, &p.refs, quoted(&p), &p.named);
        let left = tokens(&text);
        if left.is_empty() {
            clean += 1;
            continue;
        }
        for t in left {
            *counts.entry(t.clone()).or_default() += 1;
            examples.entry(t).or_insert_with(|| (id, p.name.clone(), text.clone()));
        }
    }

    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    println!("{seen} spells, {castable} with a description, {clean} render clean \
              ({:.1}%)", 100.0 * clean as f64 / castable.max(1) as f64);
    println!("{} distinct token shape(s) still reaching the reader:\n", rows.len());
    for (tok, n) in &rows {
        let (id, name, text) = &examples[tok];
        let at = text.find(tok).unwrap_or(0);
        let from = text[..at].char_indices().rev().nth(45).map(|(i, _)| i).unwrap_or(0);
        let to = text[at..].char_indices().nth(55).map(|(i, _)| at + i).unwrap_or(text.len());
        println!("{:>6}  {:<12}  {} ({})", n, tok, name, id);
        println!("          ...{}...", &text[from..to].replace('\n', " "));
    }
    Ok(())
}

/// A token shape, not a token: `#1` and `#7` are one problem, and listing
/// them apart would bury the shape that matters under its own instances.
fn tokens(s: &str) -> Vec<String> {
    let b: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '{' {
            if let Some(end) = b[i..].iter().position(|&c| c == '}') {
                let inner: String = b[i + 1..i + end].iter().collect();
                if inner.chars().all(|c| c.is_ascii_digit()) && !inner.is_empty() {
                    out.push(format!("{{{inner}}}"));
                    i += end + 1;
                    continue;
                }
            }
        }
        if matches!(c, '#' | '@' | '$' | '%' | '*') {
            let next = b.get(i + 1).copied().unwrap_or(' ');
            if next.is_ascii_digit() {
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                out.push(format!("{c}N"));
                i = j;
                continue;
            }
            if next.is_ascii_alphabetic() {
                out.push(format!("{c}{next}"));
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    out.sort();
    out.dedup();
    out
}
