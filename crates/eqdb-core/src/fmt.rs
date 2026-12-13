//! Turning stored numbers into the forms a player recognises.

use time::format_description::well_known::Iso8601;
use time::OffsetDateTime;

/// Coin, in the denominations the game uses.
///
/// Everything is stored in copper because that is the only unit that adds up;
/// it is only ever shown split.
pub fn copper(total: u64) -> String {
    if total == 0 {
        return "0c".to_string();
    }
    let (p, g, s, c) = (total / 1000, (total / 100) % 10, (total / 10) % 10, total % 10);
    let mut out = Vec::new();
    if p > 0 {
        out.push(format!("{p}p"));
    }
    if g > 0 {
        out.push(format!("{g}g"));
    }
    if s > 0 {
        out.push(format!("{s}s"));
    }
    if c > 0 {
        out.push(format!("{c}c"));
    }
    out.join(" ")
}

/// A date, in UTC, because that is the domain the timestamps live in.
///
/// EverQuest writes local time with no offset, so the parser reads it as UTC
/// and every comparison stays inside that convention. Formatting it back the
/// same way recovers the wall clock the player actually saw; converting to a
/// "real" timezone here would shift it away from that.
pub fn date(unix: i64) -> String {
    match OffsetDateTime::from_unix_timestamp(unix) {
        Ok(t) => t
            .format(&Iso8601::DATE)
            .unwrap_or_else(|_| unix.to_string()),
        Err(_) => "—".to_string(),
    }
}

pub fn datetime(unix: i64) -> String {
    match OffsetDateTime::from_unix_timestamp(unix) {
        Ok(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year(),
            t.month() as u8,
            t.day(),
            t.hour(),
            t.minute()
        ),
        Err(_) => "—".to_string(),
    }
}

/// Thousands separators, so a six-digit kill count can be read at a glance.
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A lower bound on a drop rate, phrased as one.
///
/// Kills are counted whether or not the corpse was looted, so sightings over
/// kills understates the truth by however many corpses were walked past. The
/// wording carries that: `≥` is the whole point, and a missing denominator
/// produces no number at all rather than a hopeful one.
pub fn drop_floor(looted: u64, kills: u64) -> String {
    if kills == 0 {
        return "no kills on file".to_string();
    }
    // More sightings than kills is not a rate above certainty, it is a kill
    // count that is missing some kills — loot from a corpse somebody else got
    // credit for, most often. "≥100%" is the true statement; the raw counts
    // sit beside it for anyone who wants to see the discrepancy.
    if looted >= kills {
        return "≥100%".to_string();
    }
    let pct = (looted as f64 / kills as f64) * 100.0;
    if pct >= 10.0 {
        format!("≥{pct:.0}%")
    } else if pct >= 1.0 {
        format!("≥{pct:.1}%")
    } else {
        format!("≥{pct:.2}%")
    }
}

/// The label for a zone variant: open world, or an instance at a tier.
pub fn place(zone: &str, mode: &str, difficulty: u8) -> String {
    match mode {
        "open" => zone.to_string(),
        m if difficulty > 0 => format!("{zone} ({m} T{difficulty})"),
        m => format!("{zone} ({m})"),
    }
}

/// The first sixteen hex characters of a digest, which is what every id and
/// tag derived from a hash here is cut down to.
///
/// Spelled out rather than left to `{:x}`: sha2 0.11 stopped formatting its
/// output as hex, and these strings are stored, so they must not change.
pub fn short_hex(digest: &[u8]) -> String {
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_hex_is_the_head_of_the_digest() {
        use sha2::{Digest, Sha256};
        // SHA-256("abc"), from FIPS 180-2.
        assert_eq!(short_hex(&Sha256::digest(b"abc")), "ba7816bf8f01cfea");
        assert_eq!(short_hex(&[0x0a, 0xff]), "0aff");
    }

    #[test]
    fn coin_splits_into_denominations() {
        assert_eq!(copper(0), "0c");
        assert_eq!(copper(1), "1c");
        assert_eq!(copper(1234), "1p 2g 3s 4c");
        assert_eq!(copper(1000), "1p");
        assert_eq!(copper(505), "5g 5c");
    }

    #[test]
    fn a_floor_says_it_is_a_floor() {
        assert_eq!(drop_floor(0, 0), "no kills on file");
        assert_eq!(drop_floor(1, 4), "≥25%");
        assert_eq!(drop_floor(3, 100), "≥3.0%");
        assert_eq!(drop_floor(1, 1000), "≥0.10%");
        // Certainty is the ceiling, however the counts came out.
        assert_eq!(drop_floor(15, 15), "≥100%");
        assert_eq!(drop_floor(2, 1), "≥100%");
    }

    #[test]
    fn counts_get_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }
}
