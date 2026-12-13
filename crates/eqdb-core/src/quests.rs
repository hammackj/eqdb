//! Reading a quest's name.
//!
//! Quest names arrive carrying more than a name. The client and the people
//! writing walkthroughs both use the title field to file a quest as well as
//! to call it something:
//!
//! ```text
//! Iksar Race Unlock -- Supplies for Crusader Iktra
//! Potential of the Void - Lord Nagafen - Weekly
//! ```
//!
//! Read literally, those are two unrelated quests with unusually long names,
//! and the four Potential of the Void weeklies sort as four strangers who
//! happen to share a prefix. Split apart they are a **series** and a
//! **title**, which is how a reference page wants to read them: the series
//! groups the list, the title heads the page.
//!
//! # The stored name never changes
//!
//! Splitting happens at display time only. The name in the database stays
//! exactly as it was contributed, and it remains the key and the URL. That
//! matters because this is a guess about punctuation, not a fact from the
//! game: no line in a log says "this quest belongs to a series". A quest
//! whose real title contains a dash would be split wrongly, and when that
//! happens the result is a heading that reads oddly rather than a record that
//! cannot be found or linked to.
//!
//! # What counts as a separator
//!
//! An em dash, an en dash, or a run of hyphens, with space around it. A bare
//! `-` counts too, because "Potential of the Void - Lord Nagafen" uses one,
//! but only with spaces on both sides — enough to leave hyphenated words and
//! names like `Miners Guild 249` alone.
//!
//! A trailing `Weekly` or `Daily` is dropped rather than kept as part of the
//! title. It is a cadence, the quest record already carries it as a field,
//! and the page states it there.

/// Cadence words a quest name repeats from a field it already has.
const CADENCE: &[&str] = &["weekly", "daily", "monthly", "repeatable"];

/// The separators that mark a series off from a title.
const SEPARATORS: &[&str] = &[" — ", " – ", " --- ", " -- ", " - "];

/// A quest name split into the series it belongs to and its own title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// The series, if the name names one.
    pub series: Option<String>,
    /// What to head the page with. Never empty: if splitting would leave
    /// nothing behind, nothing is split.
    pub title: String,
}

/// Split a quest name into its series and its title.
///
/// Returns the name unchanged as the title when it carries no separator, or
/// when splitting it would leave either half empty.
pub fn split(name: &str) -> Name {
    let whole = name.trim();
    let unsplit = || Name {
        series: None,
        title: whole.to_string(),
    };

    let Some(sep) = SEPARATORS.iter().find(|s| whole.contains(*s)) else {
        return unsplit();
    };
    let mut parts: Vec<&str> = whole.split(sep).map(str::trim).collect();

    // "... - Weekly" says twice what the record already carries once.
    while parts.len() > 1 {
        let last = parts[parts.len() - 1].to_ascii_lowercase();
        if CADENCE.contains(&last.as_str()) {
            parts.pop();
        } else {
            break;
        }
    }

    if parts.len() < 2 {
        return unsplit();
    }
    let series = parts.remove(0);
    // Only the first separator marks the series off. Any further ones belong
    // to the title and are put back exactly as they were written.
    let title = parts.join(sep);
    if series.is_empty() || title.is_empty() {
        return unsplit();
    }
    Name {
        series: Some(series.to_string()),
        title,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_em_dash_marks_a_series() {
        let n = split("Iksar Race Unlock — Supplies for Crusader Iktra");
        assert_eq!(n.series.as_deref(), Some("Iksar Race Unlock"));
        assert_eq!(n.title, "Supplies for Crusader Iktra");
    }

    #[test]
    fn a_double_hyphen_marks_one_too() {
        let n = split("Iksar Race Unlock -- Supplies for Crusader Iktra");
        assert_eq!(n.series.as_deref(), Some("Iksar Race Unlock"));
        assert_eq!(n.title, "Supplies for Crusader Iktra");
    }

    #[test]
    fn a_cadence_suffix_is_dropped() {
        // The quest record carries `weekly` as a field and the page says so.
        let n = split("Potential of the Void - Lord Nagafen - Weekly");
        assert_eq!(n.series.as_deref(), Some("Potential of the Void"));
        assert_eq!(n.title, "Lord Nagafen");
    }

    #[test]
    fn an_ordinary_name_is_left_whole() {
        let n = split("Bard Test of Brass");
        assert_eq!(n.series, None);
        assert_eq!(n.title, "Bard Test of Brass");
    }

    #[test]
    fn a_hyphen_inside_a_word_is_not_a_separator() {
        // Spaces on both sides are required, so this stays one name.
        let n = split("Well-Dressed Ogre");
        assert_eq!(n.series, None);
        assert_eq!(n.title, "Well-Dressed Ogre");
    }

    #[test]
    fn a_name_that_is_only_a_series_and_a_cadence_stays_whole() {
        // Dropping "Weekly" would leave no title, so nothing is dropped.
        let n = split("Hunting Grounds - Weekly");
        assert_eq!(n.series, None);
        assert_eq!(n.title, "Hunting Grounds - Weekly");
    }

    #[test]
    fn a_title_of_its_own_may_contain_the_separator() {
        let n = split("The Sleeper - Part One - Part Two");
        assert_eq!(n.series.as_deref(), Some("The Sleeper"));
        assert_eq!(n.title, "Part One - Part Two");
    }
}
