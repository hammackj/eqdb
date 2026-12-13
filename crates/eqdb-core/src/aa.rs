//! Reconciling the AA catalogue against what the parses saw.
//!
//! Two sources say things about the same ability and they do not speak the
//! same language. The wiki gives the **price of each rank** — `2/4/6/9`. The
//! parser records the **running total invested** in an ability at the moment
//! a rank was bought. Comparing them means summing one and not the other, and
//! getting that backwards makes every row look wrong.
//!
//! Neither source is treated as the truth. Where they agree the row says so;
//! where they conflict both figures are shown; where the wiki has a gap and a
//! parse has a number, the number is offered as a *candidate* rather than
//! written into the catalogue. Nothing here edits the wiki's claim.

use serde::Serialize;

/// Match key for an ability name across the two sources.
///
/// The log writes `Warriors Endurance` where the wiki writes
/// `Warrior's Endurance`. Folding case and dropping punctuation reconciles
/// that without a table of exceptions; it is narrow enough that two genuinely
/// different abilities will not collide.
/// Whether an ability is one you press, rather than one that just applies.
///
/// `/alt act <id>` is only meaningful for an activated ability. A passive has
/// an id too, and printing a command that does nothing would be worse than
/// printing none — somebody would put it on a hotbar and wonder.
///
/// The client's own wording is the test. Every activated ability's
/// description says "when activated", and every passive one opens "This
/// passive ability"; of the Shadowknight's 258, 91 say the first and 134 the
/// second. The remaining third say neither, and those are left alone rather
/// than guessed at — no command shown is a smaller error than a wrong one.
pub fn activated(descriptions: &[String]) -> bool {
    descriptions
        .iter()
        .any(|d| d.to_lowercase().contains("when activated"))
}

pub fn aa_key(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the two sources jointly say about one rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agreement {
    /// The catalogue prices the rank and nothing has been observed at it.
    Unobserved,
    /// Catalogue and observation agree on the running total.
    Consistent,
    /// Both have a figure and they differ.
    Conflict,
    /// The catalogue leaves this rank's price unestablished and an
    /// observation supplies what the running total was.
    FillsGap,
    /// Neither source knows: no price on the wiki, nothing seen in play.
    Unknown,
}

impl Agreement {
    pub fn label(self) -> &'static str {
        match self {
            Agreement::Unobserved => "not seen",
            Agreement::Consistent => "agrees",
            Agreement::Conflict => "disagrees",
            Agreement::FillsGap => "fills a gap",
            Agreement::Unknown => "unknown",
        }
    }
}

/// One rank of one ability, with both sources side by side.
#[derive(Debug, Clone, Serialize)]
pub struct RankRow {
    pub rank: u32,
    /// What the catalogue charges for this rank alone.
    pub cost: Option<u32>,
    /// The catalogue's running total through this rank. `None` as soon as any
    /// earlier rank's price is unknown — a total cannot be summed across a
    /// gap, and guessing past one would manufacture a number.
    pub cumulative: Option<u32>,
    /// Running totals actually observed, each with how many characters
    /// reported it. More than one entry means characters disagreed.
    pub observed: Vec<(u32, u32)>,
    pub agreement: Agreement,
}

/// Build the rank table for one ability.
///
/// `observed` is `(rank, invested, observations)` in any order.
pub fn reconcile(costs: &[Option<u32>], ranks: u32, observed: &[(u32, u32, u32)]) -> Vec<RankRow> {
    let n = ranks.max(costs.len() as u32);
    let mut rows = Vec::new();
    // Runs until the first unknown price, then stops for good: every total
    // after a gap is unknowable, not merely unknown at that one rank.
    let mut running: Option<u32> = Some(0);

    for i in 0..n {
        let rank = i + 1;
        let cost = costs.get(i as usize).copied().flatten();
        running = match (running, cost) {
            (Some(sum), Some(c)) => Some(sum + c),
            _ => None,
        };

        let mut obs: Vec<(u32, u32)> = observed
            .iter()
            .filter(|(r, _, _)| *r == rank)
            .map(|(_, invested, count)| (*invested, *count))
            .collect();
        obs.sort_unstable();

        let agreement = match (running, obs.is_empty()) {
            (Some(_), true) => Agreement::Unobserved,
            (None, true) => Agreement::Unknown,
            (None, false) => Agreement::FillsGap,
            (Some(sum), false) => {
                if obs.iter().all(|(invested, _)| *invested == sum) {
                    Agreement::Consistent
                } else {
                    Agreement::Conflict
                }
            }
        };

        rows.push(RankRow { rank, cost, cumulative: running, observed: obs, agreement });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_and_case_do_not_split_an_ability() {
        assert_eq!(aa_key("Warrior's Endurance"), aa_key("Warriors Endurance"));
        assert_eq!(aa_key("Symphonic Aura: Enabled"), "symphonic aura enabled");
        assert_ne!(aa_key("Combat Agility"), aa_key("Combat Fury"));
    }

    #[test]
    fn catalogue_costs_are_summed_before_comparing() {
        // Circular Breathing: wiki 2/3/4/5, and a parse saw 2, 5, 9 invested.
        // Those agree — but only once the wiki's per-rank prices are summed.
        let costs = [Some(2), Some(3), Some(4), Some(5)];
        let observed = [(1, 2, 1), (2, 5, 1), (3, 9, 1)];
        let rows = reconcile(&costs, 4, &observed);

        assert_eq!(rows[0].cumulative, Some(2));
        assert_eq!(rows[1].cumulative, Some(5));
        assert_eq!(rows[2].cumulative, Some(9));
        assert_eq!(rows[3].cumulative, Some(14));

        assert_eq!(rows[0].agreement, Agreement::Consistent);
        assert_eq!(rows[1].agreement, Agreement::Consistent);
        assert_eq!(rows[2].agreement, Agreement::Consistent);
        // Nobody has bought the fourth rank.
        assert_eq!(rows[3].agreement, Agreement::Unobserved);
    }

    #[test]
    fn two_characters_disagreeing_is_reported_not_resolved() {
        // Combat Agility: wiki 2/4/6, so rank 3 should total 12. One
        // character reported 12 and another 6.
        let costs = [Some(2), Some(4), Some(6)];
        let observed = [(3, 12, 1), (3, 6, 1)];
        let rows = reconcile(&costs, 3, &observed);

        assert_eq!(rows[2].agreement, Agreement::Conflict);
        // Both survive, smallest first, neither picked as the winner.
        assert_eq!(rows[2].observed, vec![(6, 1), (12, 1)]);
        assert_eq!(rows[2].cumulative, Some(12));
    }

    #[test]
    fn an_observation_past_a_gap_fills_it_rather_than_conflicting() {
        // Alchemy Mastery: wiki 3/?/?. The total at rank 2 is unknowable
        // from the catalogue, so an observation there is new information.
        let costs = [Some(3), None, None];
        let observed = [(2, 8, 1)];
        let rows = reconcile(&costs, 3, &observed);

        assert_eq!(rows[0].cumulative, Some(3));
        assert_eq!(rows[1].cumulative, None);
        assert_eq!(rows[1].agreement, Agreement::FillsGap);
        // And the gap poisons every later total rather than resuming.
        assert_eq!(rows[2].cumulative, None);
        assert_eq!(rows[2].agreement, Agreement::Unknown);
    }

    #[test]
    fn a_free_rank_is_not_an_unknown_one() {
        // Zero is a real price; it must keep the running total alive.
        let rows = reconcile(&[Some(0), Some(5)], 2, &[]);
        assert_eq!(rows[0].cumulative, Some(0));
        assert_eq!(rows[1].cumulative, Some(5));
        assert_eq!(rows[0].agreement, Agreement::Unobserved);
    }
}

#[cfg(test)]
mod activated_tests {
    use super::activated;

    #[test]
    fn an_activated_ability_is_one_the_client_says_is_activated() {
        assert!(activated(&["Leech Touch I, when activated, instantly drains \
                            900 health from your target.".to_string()]));
    }

    #[test]
    fn a_passive_one_is_not() {
        assert!(!activated(&["This passive ability increases your mana \
                             regeneration by 1 point.".to_string()]));
    }

    /// A later rank saying it is enough: the earlier ones describe the same
    /// ability and the client is not always consistent about repeating it.
    #[test]
    fn any_rank_saying_so_is_enough() {
        assert!(activated(&[
            "Grants you the ability to breathe fire.".to_string(),
            "Breath of Atathus II, when activated, unleashes a breath attack.".to_string(),
        ]));
    }

    /// Nothing said either way means nothing shown. A command that does not
    /// work is worse than no command.
    #[test]
    fn silence_is_not_taken_for_yes() {
        assert!(!activated(&["Grants you the ability to call upon your \
                             dragon bloodline.".to_string()]));
        assert!(!activated(&[]));
    }
}
