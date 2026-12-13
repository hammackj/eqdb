//! Checking a tooltip reading before it becomes a fact.
//!
//! Item stats are transcribed by a person or a model looking at a screenshot,
//! which is the least reliable evidence in the database — a `3` read as an
//! `8` is a plausible-looking number that nothing downstream would question.
//!
//! Weapons come with a free defence against exactly that. The tooltip prints
//! damage, delay *and* their ratio, so the three numbers over-determine each
//! other: read any one wrong and the identity breaks. Enforcing it at import
//! turns a silent corruption into a rejected record.
//!
//! Fangol +10 reads 58 damage, 35 delay, ratio 1.657 — and 58/35 is 1.6571,
//! so the reading is self-consistent. Had the damage come out as 53 the ratio
//! would have implied 1.514 and the mismatch would have been caught here.

use crate::bundle::ItemFacts;

/// The tolerance a printed ratio is allowed to differ by.
///
/// The client shows three decimal places, so the printed value is the true
/// quotient rounded. Half a unit in the last place is the honest bound; a
/// little slack past that absorbs a tooltip that rounds rather than truncates.
const RATIO_EPSILON: f64 = 0.002;

/// Why a reading was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Damage, delay and ratio do not agree with each other.
    RatioMismatch { base_dmg: u32, delay: u32, printed: String, implied: String },
    /// A delay of zero would make the ratio meaningless rather than wrong.
    ZeroDelay,
    /// No item name to file it under.
    Nameless,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::RatioMismatch { base_dmg, delay, printed, implied } => write!(
                f,
                "ratio {printed} does not match {base_dmg}/{delay} = {implied}; \
                 one of the three was misread"
            ),
            Problem::ZeroDelay => write!(f, "delay is zero, so the ratio cannot be checked"),
            Problem::Nameless => write!(f, "no item name"),
        }
    }
}

/// Check a reading for the mistakes a transcription makes.
///
/// Returns every problem found rather than the first, so a bad screenshot can
/// be fixed in one pass.
pub fn check(facts: &ItemFacts) -> Vec<Problem> {
    let mut out = Vec::new();

    if facts.item.trim().is_empty() {
        out.push(Problem::Nameless);
    }
    if let Some(p) = check_ratio(facts) {
        out.push(p);
    }
    out
}

/// The damage/delay/ratio identity, when all three are present.
///
/// Absent numbers are not a problem: plenty of items are not weapons, and a
/// reading that simply did not capture the ratio is incomplete rather than
/// wrong.
pub fn check_ratio(facts: &ItemFacts) -> Option<Problem> {
    let (Some(dmg), Some(delay), Some(ratio)) = (facts.base_dmg, facts.delay, facts.ratio)
    else {
        return None;
    };
    if delay == 0 {
        return Some(Problem::ZeroDelay);
    }
    let implied = dmg as f64 / delay as f64;
    if (implied - ratio).abs() <= RATIO_EPSILON {
        return None;
    }
    Some(Problem::RatioMismatch {
        base_dmg: dmg,
        delay,
        printed: format!("{ratio:.3}"),
        implied: format!("{implied:.3}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weapon(dmg: u32, delay: u32, ratio: f64) -> ItemFacts {
        ItemFacts {
            item: "Fangol".into(),
            base_dmg: Some(dmg),
            delay: Some(delay),
            ratio: Some(ratio),
            ..Default::default()
        }
    }

    #[test]
    fn a_real_reading_passes() {
        // Fangol +10, exactly as the tooltip printed it.
        assert_eq!(check_ratio(&weapon(58, 35, 1.657)), None);
    }

    #[test]
    fn a_misread_digit_is_caught() {
        // 58 misread as 53: the printed ratio no longer follows.
        let p = check_ratio(&weapon(53, 35, 1.657)).expect("should be caught");
        assert!(matches!(p, Problem::RatioMismatch { .. }));
        // And the message says what it should have been.
        assert!(p.to_string().contains("1.514"), "{p}");
    }

    #[test]
    fn a_non_weapon_is_not_a_problem() {
        // Third Riddle for the Troll has no damage at all.
        let note = ItemFacts { item: "Third Riddle for the Troll".into(), ..Default::default() };
        assert_eq!(check(&note), vec![]);
    }

    #[test]
    fn every_problem_is_reported_not_just_the_first() {
        let f = ItemFacts { item: "  ".into(), ..weapon(58, 0, 1.657) };
        let ps = check(&f);
        assert_eq!(ps.len(), 2, "{ps:?}");
    }
}

/// Where an item's icon sits in the sheets `tools/extract-item-icons.py`
/// writes.
///
/// The companion to [`crate::spells::IconSlot`], and deliberately not the same
/// arithmetic. Two things differ, and both were got wrong here before the
/// client's own UI files were read:
///
///   * **An item's icon number starts at 500**, not zero, so `dragitem1` holds
///     500–535 and the index has to have the base taken off it first.
///   * **The grid fills top-to-bottom**, not left-to-right.
///     `EQUI_DragItems.xml` declares `<Grid>true</Grid>` with
///     `<Vertical>true</Vertical>`, which is the whole answer. Read row-major
///     every icon lands somewhere wrong and looks plausible doing it — a Cloth
///     Cap comes out a skull on a chain.
///
/// Checked against the pixels: 639 is a cloth cap and 572 is a coiled cord,
/// which is what the catalogue says they are.
pub const ICON_BASE: u32 = 500;
const ICON_PIXELS: u32 = 40;
const ICONS_PER_COL: u32 = 6;
const ICONS_PER_SHEET: u32 = 36;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconSlot {
    /// 1-based, matching the file names the extractor writes.
    pub sheet: u32,
    pub row: u32,
    pub col: u32,
}

impl IconSlot {
    /// `None` for an icon below the base, which is not an item icon at all —
    /// zero is what the catalogue stores when it does not know one.
    pub fn of(icon: u32) -> Option<IconSlot> {
        let index = icon.checked_sub(ICON_BASE)?;
        let slot = index % ICONS_PER_SHEET;
        Some(IconSlot {
            sheet: index / ICONS_PER_SHEET + 1,
            // Vertical fill: the slot walks down a column before moving right.
            col: slot / ICONS_PER_COL,
            row: slot % ICONS_PER_COL,
        })
    }

    /// The CSS offset that puts this icon in a 40×40 window.
    pub fn offset(&self) -> (i32, i32) {
        (
            -((self.col * ICON_PIXELS) as i32),
            -((self.row * ICON_PIXELS) as i32),
        )
    }
}

#[cfg(test)]
mod icon_tests {
    use super::IconSlot;

    /// The worked example from the extractor's own header, which was checked
    /// against the pixels: icon 639 is a cloth cap.
    #[test]
    fn a_cloth_cap_lands_where_the_client_puts_it() {
        let s = IconSlot::of(639).unwrap();
        assert_eq!((s.sheet, s.col, s.row), (4, 5, 1));
        assert_eq!(s.offset(), (-200, -40));
    }

    #[test]
    fn the_first_icon_is_the_first_slot_of_the_first_sheet() {
        let s = IconSlot::of(500).unwrap();
        assert_eq!((s.sheet, s.col, s.row), (1, 0, 0));
        assert_eq!(s.offset(), (0, 0));

        // And the sheet turns over after thirty-six.
        assert_eq!(IconSlot::of(535).unwrap().sheet, 1);
        assert_eq!(IconSlot::of(536).unwrap().sheet, 2);
    }

    /// Zero is what the catalogue stores for "no icon known", and it is below
    /// the base rather than being slot zero.
    #[test]
    fn an_icon_below_the_base_is_not_an_icon() {
        assert!(IconSlot::of(0).is_none());
        assert!(IconSlot::of(499).is_none());
    }
}

/// A tribute benefit: the tribute window sends each tier of each benefit as
/// an item ("Benefit: Flurry 03", "Hero's Deftness Benefit RoS", "Trophy
/// Benefit: All Heroics 1"). Not loot, so the item list keeps them apart.
/// By name: no field of the item says so. "Benefit Awareness III" and
/// "Tonic of Benefit Affinity" are potions and do not match.
pub fn is_tribute(name: &str) -> bool {
    let n = name.trim();
    if n.starts_with("Benefit:") || n.starts_with("Trophy Benefit:") {
        return true;
    }
    if n.ends_with(" Benefit") {
        return true;
    }
    // "… Benefit RoS": an expansion's short name after it.
    match n.rsplit_once(' ') {
        Some((head, tail)) => {
            head.ends_with(" Benefit")
                && (2..=5).contains(&tail.len())
                && tail.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && tail.chars().all(|c| c.is_ascii_alphabetic())
        }
        None => false,
    }
}

/// `is_tribute` as SQL over a `name` column, for the item list.
pub const TRIBUTE_SQL: &str = "(name GLOB 'Benefit:*' OR name GLOB 'Trophy Benefit:*' \
    OR name GLOB '* Benefit' OR name GLOB '* Benefit [A-Z][A-Za-z]' \
    OR name GLOB '* Benefit [A-Z][A-Za-z][A-Za-z]' \
    OR name GLOB '* Benefit [A-Z][A-Za-z][A-Za-z][A-Za-z]' \
    OR name GLOB '* Benefit [A-Z][A-Za-z][A-Za-z][A-Za-z][A-Za-z]')";

#[cfg(test)]
mod tribute_tests {
    use super::is_tribute;

    #[test]
    fn benefits_and_not_potions() {
        for n in ["Benefit: Flurry 03", "Hero's Deftness Benefit RoS", "Ardor of the Hero 10 Benefit",
                  "Trophy Benefit: All Heroics 1", "Aura of Preservation 3 Benefit"] {
            assert!(is_tribute(n), "{n}");
        }
        for n in ["Benefit Awareness III", "5 Dose Benefit Awareness III", "Tonic of Benefit Affinity IV",
                  "Robe of Benefits", "Fellowship Kit: Aura of Benefit Conservation", "Benefit"] {
            assert!(!is_tribute(n), "{n}");
        }
    }
}
