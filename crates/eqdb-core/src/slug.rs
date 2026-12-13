//! The address a page is reached at.
//!
//! Every name-keyed page used to be `/item/Banded%20Gorget` — the item's own
//! name with its spaces encoded. That is a valid URL and an unpleasant one,
//! and it gets worse the moment a name carries an apostrophe, a colon or a
//! backtick, all of which this game's names do: 16,019 catalogue names hold an
//! apostrophe and 1,265 hold a backtick.
//!
//! # What comes out
//!
//! `[a-z0-9_]+`, and nothing else. Not "mostly safe" — there is no context in
//! which any of it needs escaping or can be misread: an `href`, an HTML
//! attribute, a sitemap entry, a Markdown link, a shell argument, a chat
//! message somebody pastes. Most of the punctuation in these names is in fact
//! legal in a path segment; restricting further is about the places a URL
//! travels to after it leaves the page.
//!
//! # The two rules that are not obvious
//!
//! **An asterisk is spelled out rather than dropped.** 155 item names carry
//! one, and they are the starter items — `Spell: Inner Fire*` is item 9983
//! and `Spell: Inner Fire` is 15267, two different items with the asterisk as
//! the only thing between them. Dropping the character collides 17 such pairs,
//! which would put two items on one page. `_star` is derived from the name, so
//! unlike a numeric suffix it does not depend on what order things were
//! inserted in.
//!
//! **An apostrophe is removed rather than turned into a separator.** It sits
//! inside a word. `djarn_s_amethyst_ring` splits one word into two and reads
//! as a different name; `djarns_amethyst_ring` does not.
//!
//! # It does not reverse
//!
//! Characters are dropped, so a slug cannot be turned back into a name and has
//! to be looked up. That is the price of the strict character set — see
//! `Store::page_keys`, which supplies the index, and `Store::slug_clashes`,
//! which is what says the price buys uniqueness.

/// The address for a name.
///
/// Lower-cases, so it may be given either a display name or an already-keyed
/// one and answers the same.
pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_sep = false;
    for ch in name.trim().to_lowercase().chars() {
        match ch {
            // Part of the name, and the only character here that becomes a
            // word rather than a separator or nothing.
            '*' => {
                if !out.is_empty() {
                    out.push('_');
                }
                out.push_str("star");
                pending_sep = true;
            }
            // Inside a word. Skipped without breaking it. The client writes
            // the backtick and the ordinary apostrophe for the same sound and
            // is not consistent between items, so both go the same way.
            '\'' | '`' | '\u{2019}' => {}
            c if c.is_ascii_alphanumeric() => {
                if pending_sep && !out.is_empty() {
                    out.push('_');
                }
                pending_sep = false;
                out.push(c);
            }
            // Everything else — spaces, punctuation, an em-dash, a letter
            // with an accent — is a break between words. Runs collapse,
            // because "a - b" should not become "a___b".
            _ => pending_sep = true,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes that actually occur, each from a real name on file.
    #[test]
    fn a_slug_is_lowercase_alphanumeric_and_underscores() {
        for (name, want) in [
            ("Banded Gorget", "banded_gorget"),
            // A backtick and an apostrophe in one name. The client writes
            // both and is not consistent between items.
            ("Al`Kabor's Cap of Binding", "alkabors_cap_of_binding"),
            // A colon, which is legal in a path and still goes. 9,000-odd
            // spell scrolls are named this way.
            ("Spell: Shock Spiral of Al`Kabor", "spell_shock_spiral_of_alkabor"),
            // A question mark ends the path, so it cannot survive.
            ("Chocolate Cookie?", "chocolate_cookie"),
            // Runs of separators collapse rather than stacking up.
            ("Potential of the Void - Innoruuk - Weekly",
             "potential_of_the_void_innoruuk_weekly"),
            ("  Fangol  ", "fangol"),
            ("a guard", "a_guard"),
            // A faction, which is a name like any other.
            ("Shades of Alra", "shades_of_alra"),
        ] {
            assert_eq!(slug(name), want, "slug of {name:?}");
        }
    }

    /// The starter items, which are the whole reason `*` is a word.
    ///
    /// `Spell: Inner Fire*` is item 9983 and `Spell: Inner Fire` is 15267 —
    /// two items, and the asterisk is the only thing telling them apart. A
    /// slug that drops it puts them on one page, and it would do that to 17
    /// pairs.
    #[test]
    fn a_starred_starter_item_keeps_its_own_address() {
        assert_eq!(slug("Spell: Inner Fire"), "spell_inner_fire");
        assert_eq!(slug("Spell: Inner Fire*"), "spell_inner_fire_star");
        assert_ne!(slug("Spell: Inner Fire"), slug("Spell: Inner Fire*"));
        // Leading, as one item writes it.
        assert_eq!(slug("*Mischievous Elixir"), "star_mischievous_elixir");
        // And an asterisk mid-name still reads as a word.
        assert_eq!(slug("a * b"), "a_star_b");
    }

    /// A slug never carries anything a URL would have to escape.
    #[test]
    fn nothing_needs_escaping() {
        for name in [
            "Al`Kabor's Cap of Binding",
            "Spell: Shock Spiral of Al`Kabor",
            "Chocolate Cookie?",
            "Now .49999%",
            "Paladin — Soulfire",
            "*Mischievous Elixir",
            "a guard (Freeport)",
            "Kavruul`s Mystic Pouch",
        ] {
            let s = slug(name);
            assert!(
                s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "{name:?} slugged to {s:?}, which is not [a-z0-9_]"
            );
            assert!(!s.starts_with('_') && !s.ends_with('_'), "{s:?} has a loose edge");
            assert!(!s.contains("__"), "{s:?} has a doubled separator");
        }
    }

    /// A name with nothing addressable in it has no slug rather than a bad one.
    #[test]
    fn a_name_with_no_letters_slugs_to_nothing() {
        assert_eq!(slug(""), "");
        assert_eq!(slug("   "), "");
        assert_eq!(slug("---"), "");
    }

    /// Given a key or given the name it came from, the same address.
    #[test]
    fn a_key_and_its_name_slug_alike() {
        for name in ["Banded Gorget", "Al`Kabor's Cap of Binding", "Shades of Alra"] {
            assert_eq!(slug(name), slug(&crate::store::key(name)), "{name:?}");
        }
    }
}
