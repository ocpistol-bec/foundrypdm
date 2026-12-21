//! Revision labels. A production release takes labels in the scheme the organization chose
//! (letters A to Z, then AA, by default). A preliminary release takes labels <prefix>1, <prefix>2
//! and so on, with the organization's preliminary prefix (default "P"). Production labels follow
//! production labels only, so a preliminary release does not use up a letter or number.
//!
//! The server picks every automatic label here, so the portal, a direct release and an approved
//! release agree. The next label follows the latest released label, skipping labels in use.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PdmError;

/// The kind of a release. A production release is the release that existed before preliminary
/// releases. A preliminary release sends a version out for approval first. Its labels are
/// <prefix>1, <prefix>2 and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseKind {
    Production,
    Preliminary,
}

impl ReleaseKind {
    /// "production" or "preliminary", as stored in `file_revisions.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            ReleaseKind::Production => "production",
            ReleaseKind::Preliminary => "preliminary",
        }
    }

    /// The kind for a stored or sent text: exactly "production" or "preliminary". None for anything else.
    pub fn parse(s: &str) -> Option<ReleaseKind> {
        match s {
            "production" => Some(ReleaseKind::Production),
            "preliminary" => Some(ReleaseKind::Preliminary),
            _ => None,
        }
    }
}

/// The revision scheme an organization chooses: how the next production label is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RevisionScheme {
    #[default]
    /// A, B, … Z, AA, AB, …
    Letters,
    /// 1, 2, 3, …
    Numbers,
    /// 01, 02, 03, … (at least two digits, growing with the count).
    NumbersPadded,
    /// ASME Y14.35 style letters, skipping I, O, Q, S, X and Z.
    Asme,
}

impl RevisionScheme {
    /// The JSON key for this scheme.
    pub fn as_str(self) -> &'static str {
        match self {
            RevisionScheme::Letters => "letters",
            RevisionScheme::Numbers => "numbers",
            RevisionScheme::NumbersPadded => "numbers-padded",
            RevisionScheme::Asme => "asme",
        }
    }

    /// Parse a stored or sent scheme name. None for anything else.
    pub fn parse(s: &str) -> Option<RevisionScheme> {
        match s {
            "letters" => Some(RevisionScheme::Letters),
            "numbers" => Some(RevisionScheme::Numbers),
            "numbers-padded" => Some(RevisionScheme::NumbersPadded),
            "asme" => Some(RevisionScheme::Asme),
            _ => None,
        }
    }
}

/// The letters the ASME scheme uses, in order: A B C D E F G H J K L M N P R T U V W Y
/// (I, O, Q, S, X and Z skipped).
const ASME_LETTERS: &[char] = &[
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'L', 'M', 'N', 'P', 'R', 'T', 'U', 'V', 'W',
    'Y',
];

/// The organization's revision settings: the production scheme and the preliminary prefix.
/// Stored in `organizations.settings->'revision_scheme'`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RevisionSettings {
    pub scheme: RevisionScheme,
    /// One or more letters, no digit. Default: "P". Preliminary labels are <prefix><number>.
    pub preliminary_prefix: String,
}

impl Default for RevisionSettings {
    fn default() -> Self {
        Self {
            scheme: RevisionScheme::Letters,
            preliminary_prefix: "P".into(),
        }
    }
}

fn bad(msg: String) -> PdmError {
    PdmError::BadRequest(msg)
}

impl RevisionSettings {
    /// Check every field: the scheme is known and the prefix is one or more letters, with no
    /// digit. The error names the offending key.
    pub fn validate(&mut self) -> Result<(), PdmError> {
        self.scheme = RevisionScheme::parse(self.scheme.as_str()).ok_or_else(|| {
            bad(format!(
                "unknown revision scheme {:?}",
                self.scheme.as_str()
            ))
        })?;
        let prefix = self.preliminary_prefix.trim();
        if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(bad(
                "the preliminary prefix must be one or more letters, with no digit".into(),
            ));
        }
        self.preliminary_prefix = prefix.to_string();
        Ok(())
    }

    /// A stored value as read back: an unknown scheme reads as the default; a bad or empty prefix
    /// reads as the default prefix, so one stale entry does not break the organization.
    pub fn from_stored(value: Option<&Value>) -> Self {
        let mut s = Self::default();
        if let Some(v) = value {
            if let Some(obj) = v.as_object() {
                if let Some(scheme) = obj.get("scheme").and_then(Value::as_str) {
                    s.scheme = RevisionScheme::parse(scheme).unwrap_or(RevisionScheme::Letters);
                }
                if let Some(prefix) = obj.get("preliminary_prefix").and_then(Value::as_str) {
                    let prefix = prefix.trim();
                    if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
                        s.preliminary_prefix = prefix.to_string();
                    }
                }
            }
        }
        s
    }

    /// The JSON the API answers with and stores:
    /// `{ "scheme": …, "preliminary_prefix": … }`.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "scheme": self.scheme.as_str(),
            "preliminary_prefix": self.preliminary_prefix,
        })
    }

    /// The next automatic label for a release of `kind`. `releases` holds the item's labels with
    /// their kinds, in release order, the latest last. `reserved` holds labels that pending
    /// approval requests ask for, of any kind.
    pub fn next_label(
        &self,
        kind: ReleaseKind,
        releases: &[(String, ReleaseKind)],
        reserved: &[String],
    ) -> String {
        match kind {
            ReleaseKind::Production => {
                // Production labels follow production labels only. Preliminary labels are skipped.
                let production: Vec<String> = releases
                    .iter()
                    .filter(|(_, k)| *k == ReleaseKind::Production)
                    .map(|(label, _)| label.clone())
                    .collect();
                let others: Vec<String> = reserved
                    .iter()
                    .cloned()
                    .chain(
                        releases
                            .iter()
                            .filter(|(_, k)| *k == ReleaseKind::Preliminary)
                            .map(|(label, _)| label.clone()),
                    )
                    .collect();
                self.next_production_label(&production, &others)
            }
            ReleaseKind::Preliminary => {
                let used: HashSet<&str> = releases
                    .iter()
                    .map(|(label, _)| label.as_str())
                    .chain(reserved.iter().map(String::as_str))
                    .collect();
                // The number counts the preliminary releases over the life of the item, from the
                // rows of kind `preliminary`, whatever their prefix (a prefix change must not
                // restart the count).
                let highest = releases
                    .iter()
                    .filter(|(_, k)| *k == ReleaseKind::Preliminary)
                    .filter_map(|(label, _)| trailing_number(label))
                    .max()
                    .unwrap_or(0);
                let mut n = highest + 1;
                while used.contains(format!("{}{}", self.preliminary_prefix, n).as_str()) {
                    n += 1;
                }
                format!("{}{}", self.preliminary_prefix, n)
            }
        }
    }

    /// The next automatic production label. `released` holds the item's labels in release order,
    /// the latest last. `reserved` holds labels that pending approval requests ask for. The next
    /// label is the one after the latest, when the latest is in the order. When it is not (a
    /// label typed by hand, such as "1"), the count of labels decides. A released or reserved
    /// label is skipped.
    fn next_production_label(&self, released: &[String], reserved: &[String]) -> String {
        let used: HashSet<&str> = released
            .iter()
            .chain(reserved)
            .map(String::as_str)
            .collect();
        let mut index = match released.last().and_then(|l| self.alpha_index(l)) {
            Some(i) => i + 1,
            None => released.len(),
        };
        loop {
            let label = self.alpha_label(index);
            if !used.contains(label.as_str()) {
                return label;
            }
            index += 1;
        }
    }

    /// The label at a place in the order for this scheme: 0 is the first label.
    fn alpha_label(&self, index: usize) -> String {
        match self.scheme {
            RevisionScheme::Letters => letter_label(index, 26),
            RevisionScheme::Asme => asme_label(index),
            RevisionScheme::Numbers => (index + 1).to_string(),
            RevisionScheme::NumbersPadded => {
                let n = index + 1;
                if n < 10 {
                    format!("0{n}")
                } else {
                    n.to_string()
                }
            }
        }
    }

    /// The place of a label in this scheme's order, or `None` when the label is not in it.
    fn alpha_index(&self, label: &str) -> Option<usize> {
        match self.scheme {
            RevisionScheme::Letters => letter_index(label, 26),
            RevisionScheme::Asme => letter_index_asme(label),
            RevisionScheme::Numbers => label
                .parse::<usize>()
                .ok()
                .filter(|&n| n >= 1 && n < usize::MAX)
                .map(|n| n - 1),
            RevisionScheme::NumbersPadded => label
                .parse::<usize>()
                .ok()
                .filter(|&n| n >= 1 && n < usize::MAX)
                .map(|n| n - 1),
        }
    }
}

/// The label at a place in a base-`base` letter order, using the first `base` letters of the
/// alphabet: 0 is "A", base-1 is the last single letter, base is "AA".
fn letter_label(index: usize, base: usize) -> String {
    let mut n = index + 1;
    let mut s = String::new();
    while n > 0 {
        n -= 1;
        s.insert(0, char::from(b'A' + (n % base) as u8));
        n /= base;
    }
    s
}

/// The place of a label in the base-26 letter order, or `None` when the label is not in it
/// (such as "1" or "a"). Labels longer than six letters are treated as not in the order.
fn letter_index(label: &str, base: usize) -> Option<usize> {
    if label.is_empty() || label.len() > 6 || !label.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let n = label
        .bytes()
        .fold(0usize, |n, b| n * base + usize::from(b - b'A' + 1));
    Some(n - 1)
}

/// The place of a label in the ASME letter order, or `None` when the label is not in it.
fn letter_index_asme(label: &str) -> Option<usize> {
    if label.is_empty() || label.len() > 6 || !label.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let mut n = 0usize;
    for b in label.bytes() {
        let c = b as char;
        let pos = ASME_LETTERS.iter().position(|&l| l == c)?;
        n = n * ASME_LETTERS.len() + (pos + 1);
    }
    Some(n - 1)
}

/// The label at a place in the ASME letter order: 0 is "A", 19 is "Y", 20 is "AA".
fn asme_label(index: usize) -> String {
    let mut n = index + 1;
    let mut s = String::new();
    let base = ASME_LETTERS.len();
    while n > 0 {
        n -= 1;
        s.insert(0, ASME_LETTERS[n % base]);
        n /= base;
    }
    s
}

/// The trailing number of a label whose leading run is letters followed by digits:
/// "P1" gives 1, "R10" gives 10. None when there are no digits, a leading zero, more than
/// nine digits, or anything but letters before the digits.
fn trailing_number(label: &str) -> Option<u64> {
    let digits_start = label.bytes().position(|b| b.is_ascii_digit())?;
    let digits = &label[digits_start..];
    if digits.is_empty() || digits.len() > 9 || digits.starts_with('0') {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = &label[..digits_start];
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    digits.parse().ok()
}

/// The number of a preliminary label: "P1" gives 1, "P10" gives 10. None for any other label.
/// A label has the organization's prefix, then 1 to 9 digits, and the first digit is not zero.
pub fn preliminary_number_with_settings(settings: &RevisionSettings, label: &str) -> Option<u64> {
    let prefix = settings.preliminary_prefix.as_str();
    let digits = label.strip_prefix(prefix)?;
    if digits.is_empty() || digits.len() > 9 || digits.starts_with('0') {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// True for a label that has the form of this organization's preliminary label: the prefix and
/// one or more digits. It includes "P0" and "P01", which `preliminary_number` refuses.
pub fn looks_preliminary_with_settings(settings: &RevisionSettings, label: &str) -> bool {
    label
        .strip_prefix(settings.preliminary_prefix.as_str())
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Check a label that a user typed for a release of this kind. Ok for an empty label, which the
/// server replaces. Err with the reason otherwise.
pub fn check_typed_label_with_settings(
    settings: &RevisionSettings,
    kind: ReleaseKind,
    label: &str,
) -> Result<(), String> {
    match kind {
        ReleaseKind::Production if looks_preliminary_with_settings(settings, label) => {
            Err(format!(
                "revision label '{label}' has the form of a preliminary label ({} and a number). \
             Choose another label, or make a preliminary release.",
                settings.preliminary_prefix
            ))
        }
        ReleaseKind::Preliminary if preliminary_number_with_settings(settings, label).is_none() => {
            Err(format!(
                "a preliminary release takes a label of the form {} and a number, such as {}1. \
                 Leave the label empty to get the next one.",
                settings.preliminary_prefix, settings.preliminary_prefix
            )
            .to_string())
        }
        _ => Ok(()),
    }
}

// ── Backward-compatible wrappers (default scheme: letters, default prefix: "P") ──────────────

/// The number of a preliminary label with the default prefix "P": "P1" gives 1. None for any
/// other label.
pub fn preliminary_number(label: &str) -> Option<u64> {
    preliminary_number_with_settings(&RevisionSettings::default(), label)
}

/// True for a label that has the form of a preliminary label with the default prefix "P".
pub fn looks_preliminary(label: &str) -> bool {
    looks_preliminary_with_settings(&RevisionSettings::default(), label)
}

/// Check a label that a user typed for a release of this kind, with the default scheme and
/// prefix.
pub fn check_typed_label(kind: ReleaseKind, label: &str) -> Result<(), String> {
    check_typed_label_with_settings(&RevisionSettings::default(), kind, label)
}

/// The next automatic label with the default scheme and prefix.
pub fn next_label(
    kind: ReleaseKind,
    releases: &[(String, ReleaseKind)],
    reserved: &[String],
) -> String {
    RevisionSettings::default().next_label(kind, releases, reserved)
}

/// The label at a place in the letter order: 0 is "A", 25 is "Z", 26 is "AA", 51 is "AZ", 52 is
/// "BA".
pub fn alpha_label(index: usize) -> String {
    RevisionSettings::default().alpha_label(index)
}

/// The place of a label in the letter order, or `None` when the label is not in it (such as "1"
/// or "a"). Labels longer than six letters are treated as not in the order.
pub fn alpha_index(label: &str) -> Option<usize> {
    RevisionSettings::default().alpha_index(label)
}

/// The next automatic label. `released` holds the item's labels in release order, the latest
/// last. `reserved` holds labels that pending approval requests ask for. The next label is the
/// one after the latest, when the latest is in the order. When it is not (a label typed by hand,
/// such as "1"), the count of labels decides. A released or reserved label is skipped.
pub fn next_revision_label(released: &[String], reserved: &[String]) -> String {
    RevisionSettings::default().next_production_label(released, reserved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    fn rel(l: &[(&str, ReleaseKind)]) -> Vec<(String, ReleaseKind)> {
        l.iter().map(|(s, k)| (s.to_string(), *k)).collect()
    }

    fn settings(scheme: RevisionScheme, prefix: &str) -> RevisionSettings {
        RevisionSettings {
            scheme,
            preliminary_prefix: prefix.to_string(),
        }
    }

    #[test]
    fn scheme_as_str_and_parse_round_trip() {
        for scheme in [
            RevisionScheme::Letters,
            RevisionScheme::Numbers,
            RevisionScheme::NumbersPadded,
            RevisionScheme::Asme,
        ] {
            assert_eq!(RevisionScheme::parse(scheme.as_str()), Some(scheme));
        }
        assert_eq!(
            RevisionScheme::parse("letters"),
            Some(RevisionScheme::Letters)
        );
        assert_eq!(
            RevisionScheme::parse("numbers"),
            Some(RevisionScheme::Numbers)
        );
        assert_eq!(
            RevisionScheme::parse("numbers-padded"),
            Some(RevisionScheme::NumbersPadded)
        );
        assert_eq!(RevisionScheme::parse("asme"), Some(RevisionScheme::Asme));
        assert_eq!(RevisionScheme::parse("Letters"), None);
        assert_eq!(RevisionScheme::parse(""), None);
    }

    #[test]
    fn labels_run_a_to_z_then_aa() {
        let cases = [
            (0, "A"),
            (1, "B"),
            (25, "Z"),
            (26, "AA"),
            (51, "AZ"),
            (52, "BA"),
            (701, "ZZ"),
            (702, "AAA"),
        ];
        for (i, label) in cases {
            assert_eq!(alpha_label(i), label);
            assert_eq!(alpha_index(label), Some(i));
        }
        for label in ["", "a", "1", "A1", "ABCDEFG", "É"] {
            assert_eq!(alpha_index(label), None, "{label:?}");
        }
    }

    #[test]
    fn letters_scheme_follows_the_default() {
        let s = RevisionSettings::default();
        assert_eq!(s.scheme, RevisionScheme::Letters);
        assert_eq!(s.preliminary_prefix, "P");
        assert_eq!(s.next_label(ReleaseKind::Production, &[], &[]), "A");
        assert_eq!(s.next_production_label(&labels(&["A", "B"]), &[]), "C");
        assert_eq!(s.next_label(ReleaseKind::Preliminary, &[], &[]), "P1");
        assert_eq!(
            s.next_label(
                ReleaseKind::Preliminary,
                &rel(&[("P1", ReleaseKind::Preliminary)]),
                &[]
            ),
            "P2"
        );
    }

    #[test]
    fn numbers_scheme_counts_production_labels() {
        let s = settings(RevisionScheme::Numbers, "P");
        assert_eq!(s.next_label(ReleaseKind::Production, &[], &[]), "1");
        assert_eq!(s.next_production_label(&labels(&["1"]), &[]), "2");
        assert_eq!(s.next_production_label(&labels(&["1", "2"]), &[]), "3");
        assert_eq!(s.alpha_index("1"), Some(0));
        assert_eq!(s.alpha_index("2"), Some(1));
        assert_eq!(s.alpha_index("0"), None);
        assert_eq!(s.alpha_index("A"), None);
    }

    #[test]
    fn numbers_padded_scheme_pads_to_two_digits() {
        let s = settings(RevisionScheme::NumbersPadded, "P");
        assert_eq!(s.next_label(ReleaseKind::Production, &[], &[]), "01");
        assert_eq!(s.next_production_label(&labels(&["01"]), &[]), "02");
        assert_eq!(s.next_production_label(&labels(&["09"]), &[]), "10");
        assert_eq!(s.next_production_label(&labels(&["99"]), &[]), "100");
    }

    #[test]
    fn asme_scheme_skips_i_o_q_s_x_z() {
        let s = settings(RevisionScheme::Asme, "P");
        // A B C D E F G H (skip I) J K L M N (skip O) P (skip Q) R (skip S) T U V W (skip X) Y (skip Z)
        assert_eq!(s.next_label(ReleaseKind::Production, &[], &[]), "A");
        assert_eq!(s.next_production_label(&labels(&["A"]), &[]), "B");
        assert_eq!(
            s.next_production_label(&labels(&["H"]), &[]),
            "J",
            "I is skipped"
        );
        assert_eq!(
            s.next_production_label(&labels(&["N"]), &[]),
            "P",
            "O and Q are skipped"
        );
        assert_eq!(
            s.next_production_label(&labels(&["P"]), &[]),
            "R",
            "Q and S are skipped"
        );
        assert_eq!(
            s.next_production_label(&labels(&["W"]), &[]),
            "Y",
            "X and Z are skipped"
        );
        assert_eq!(s.next_production_label(&labels(&["Y"]), &[]), "AA");
        assert_eq!(s.alpha_index("H"), Some(7));
        assert_eq!(s.alpha_index("I"), None);
        assert_eq!(s.alpha_index("J"), Some(8));
        assert_eq!(s.alpha_index("P"), Some(13));
        assert_eq!(s.alpha_index("Q"), None);
        assert_eq!(s.alpha_index("R"), Some(14));
        assert_eq!(s.alpha_index("Y"), Some(19));
        assert_eq!(s.alpha_index("AA"), Some(20));
    }

    #[test]
    fn the_next_label_follows_the_latest_release() {
        let s = RevisionSettings::default();
        assert_eq!(s.next_label(ReleaseKind::Production, &[], &[]), "A");
        assert_eq!(
            s.next_production_label(&labels(&["A"]), &labels(&["B"])),
            "C",
            "a label that a pending request asks for is skipped"
        );
        assert_eq!(s.next_production_label(&labels(&["A", "B"]), &[]), "C");
        assert_eq!(
            s.next_production_label(&labels(&["Y", "Z"]), &[]),
            "AA",
            "AA follows Z"
        );
        assert_eq!(s.next_production_label(&labels(&["Z", "AA"]), &[]), "AB");
        assert_eq!(
            s.next_production_label(&labels(&["A", "Q"]), &[]),
            "R",
            "after a typed label"
        );
        assert_eq!(
            s.next_production_label(&labels(&["C", "A"]), &[]),
            "B",
            "the latest release, not the highest"
        );
        assert_eq!(
            s.next_production_label(&labels(&["B", "A"]), &[]),
            "C",
            "a label in use is skipped"
        );
        assert_eq!(
            s.next_production_label(&labels(&["A", "1"]), &[]),
            "C",
            "a label outside the order: count, then skip"
        );
    }

    #[test]
    fn release_kind_round_trips_its_text() {
        for kind in [ReleaseKind::Production, ReleaseKind::Preliminary] {
            assert_eq!(ReleaseKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ReleaseKind::parse("Production"), None);
        assert_eq!(ReleaseKind::parse(""), None);
    }

    #[test]
    fn preliminary_number_reads_the_org_prefix() {
        let s = settings(RevisionScheme::Letters, "P");
        for (label, n) in [("P1", 1), ("P10", 10), ("P999999999", 999_999_999)] {
            assert_eq!(
                preliminary_number_with_settings(&s, label),
                Some(n),
                "{label}"
            );
            assert!(looks_preliminary_with_settings(&s, label), "{label}");
        }
        for label in ["P", "P0", "P01", "p1", "P1A", "AP1", "P1234567890", "A", ""] {
            assert_eq!(
                preliminary_number_with_settings(&s, label),
                None,
                "{label:?}"
            );
        }
        for label in ["P0", "P01", "P007", "P1"] {
            assert!(looks_preliminary_with_settings(&s, label), "{label:?}");
        }
        for label in ["P", "A", "PA", "1", "p1", "AP1"] {
            assert!(!looks_preliminary_with_settings(&s, label), "{label:?}");
        }

        // Another prefix: "P1" is no longer preliminary for this org.
        let r = settings(RevisionScheme::Letters, "R");
        assert_eq!(preliminary_number_with_settings(&r, "P1"), None);
        assert!(!looks_preliminary_with_settings(&r, "P1"));
        assert_eq!(preliminary_number_with_settings(&r, "R1"), Some(1));
        assert!(looks_preliminary_with_settings(&r, "R1"));
    }

    #[test]
    fn trailing_number_reads_any_prefix() {
        // Whatever prefix the rows were made with, the number is what counts.
        assert_eq!(trailing_number("P1"), Some(1));
        assert_eq!(trailing_number("R2"), Some(2));
        assert_eq!(trailing_number("P10"), Some(10));
        assert_eq!(trailing_number("A"), None);
        assert_eq!(trailing_number("1"), None);
        assert_eq!(trailing_number("P0"), None);
        assert_eq!(trailing_number("P01"), None);
        assert_eq!(trailing_number("PA1"), Some(1));
    }

    #[test]
    fn preliminary_count_survives_a_prefix_change() {
        // P1 and P2 were made with prefix "P"; the prefix changes to "R"; the next is R3.
        let old = settings(RevisionScheme::Letters, "P");
        let new = settings(RevisionScheme::Letters, "R");
        let released = rel(&[
            ("P1", ReleaseKind::Preliminary),
            ("P2", ReleaseKind::Preliminary),
        ]);
        assert_eq!(
            old.next_label(ReleaseKind::Preliminary, &released, &[]),
            "P3",
            "old prefix keeps counting"
        );
        assert_eq!(
            new.next_label(ReleaseKind::Preliminary, &released, &[]),
            "R3",
            "new prefix continues the count"
        );
    }

    #[test]
    fn preliminary_number_skips_production_rows() {
        let s = RevisionSettings::default();
        assert_eq!(
            s.next_label(
                ReleaseKind::Preliminary,
                &rel(&[
                    ("P1", ReleaseKind::Preliminary),
                    ("A", ReleaseKind::Production)
                ]),
                &[]
            ),
            "P2"
        );
        assert_eq!(
            s.next_label(
                ReleaseKind::Preliminary,
                &rel(&[
                    ("P1", ReleaseKind::Preliminary),
                    ("P2", ReleaseKind::Production)
                ]),
                &[]
            ),
            "P3",
            "a production row with a P label is not counted as preliminary"
        );
    }

    #[test]
    fn typed_labels_must_match_their_kind() {
        let s = RevisionSettings::default();
        for label in ["P1", "P01", "P0"] {
            assert!(
                check_typed_label_with_settings(&s, ReleaseKind::Production, label).is_err(),
                "{label}"
            );
        }
        for label in ["A", "PA", "1"] {
            assert!(
                check_typed_label_with_settings(&s, ReleaseKind::Production, label).is_ok(),
                "{label}"
            );
        }
        for label in ["P1", "P12"] {
            assert!(
                check_typed_label_with_settings(&s, ReleaseKind::Preliminary, label).is_ok(),
                "{label}"
            );
        }
        for label in ["A", "P0", "P01", "p1"] {
            assert!(
                check_typed_label_with_settings(&s, ReleaseKind::Preliminary, label).is_err(),
                "{label}"
            );
        }
        let refused = check_typed_label_with_settings(&s, ReleaseKind::Production, "P1").err();
        assert!(refused.is_some_and(|m| m.contains("has the form of a preliminary label")));

        // With a different prefix, the old "P" form is allowed for production.
        let r = settings(RevisionScheme::Letters, "R");
        assert!(check_typed_label_with_settings(&r, ReleaseKind::Production, "P1").is_ok());
        assert!(check_typed_label_with_settings(&r, ReleaseKind::Preliminary, "P1").is_err());
    }

    #[test]
    fn preliminary_and_production_labels_follow_their_own_kind() {
        let s = RevisionSettings::default();
        let p = ReleaseKind::Preliminary;
        let pr = ReleaseKind::Production;
        assert_eq!(s.next_label(p, &rel(&[]), &[]), "P1");
        assert_eq!(s.next_label(p, &rel(&[("P1", p)]), &[]), "P2");
        assert_eq!(
            s.next_label(pr, &rel(&[("P1", p), ("P2", p)]), &[]),
            "A",
            "production follows production only"
        );
        assert_eq!(
            s.next_label(p, &rel(&[("P1", p), ("P2", p), ("A", pr)]), &[]),
            "P3"
        );
        assert_eq!(
            s.next_label(pr, &rel(&[("P1", p), ("P2", p), ("A", pr), ("P3", p)]), &[]),
            "B"
        );
    }

    #[test]
    fn next_label_skips_reserved_and_used_labels() {
        let s = RevisionSettings::default();
        let p = ReleaseKind::Preliminary;
        let pr = ReleaseKind::Production;
        assert_eq!(
            s.next_label(p, &rel(&[("P1", p)]), &labels(&["P2"])),
            "P3",
            "a label that a pending request asks for is skipped"
        );
        assert_eq!(
            s.next_label(p, &rel(&[("P1", p), ("P2", pr)]), &[]),
            "P3",
            "a production row with a P label is skipped"
        );
        assert_eq!(s.next_label(pr, &rel(&[("P1", p)]), &labels(&["A"])), "B");
        assert_eq!(
            s.next_label(p, &rel(&[("P1", p), ("P5", p)]), &[]),
            "P6",
            "a typed preliminary label moves the count on"
        );
    }

    #[test]
    fn each_scheme_has_the_p1_p2_a_p3_b_order() {
        // With letters: P1, P2, A, P3, B.
        let s = RevisionSettings::default();
        let p = ReleaseKind::Preliminary;
        let pr = ReleaseKind::Production;
        assert_eq!(s.next_label(p, &rel(&[]), &[]), "P1");
        assert_eq!(s.next_label(p, &rel(&[("P1", p)]), &[]), "P2");
        assert_eq!(s.next_label(pr, &rel(&[("P1", p), ("P2", p)]), &[]), "A");
        assert_eq!(
            s.next_label(p, &rel(&[("P1", p), ("P2", p), ("A", pr)]), &[]),
            "P3"
        );
        assert_eq!(
            s.next_label(pr, &rel(&[("P1", p), ("P2", p), ("A", pr), ("P3", p)]), &[]),
            "B"
        );

        // With numbers: P1, P2, 1, P3, 2.
        let n = settings(RevisionScheme::Numbers, "P");
        assert_eq!(n.next_label(p, &rel(&[]), &[]), "P1");
        assert_eq!(n.next_label(p, &rel(&[("P1", p)]), &[]), "P2");
        assert_eq!(n.next_label(pr, &rel(&[("P1", p), ("P2", p)]), &[]), "1");
        assert_eq!(
            n.next_label(p, &rel(&[("P1", p), ("P2", p), ("1", pr)]), &[]),
            "P3"
        );
        assert_eq!(
            n.next_label(pr, &rel(&[("P1", p), ("P2", p), ("1", pr), ("P3", p)]), &[]),
            "2"
        );
    }

    #[test]
    fn settings_validate_accepts_known_schemes_and_letter_prefixes() {
        let mut s = settings(RevisionScheme::Asme, "R");
        assert!(s.validate().is_ok());
        assert_eq!(s.preliminary_prefix, "R");
        let mut s = settings(RevisionScheme::Numbers, "  X  ");
        assert!(s.validate().is_ok());
        assert_eq!(s.preliminary_prefix, "X");
    }

    #[test]
    fn settings_validate_rejects_bad_scheme_and_prefix() {
        assert_eq!(RevisionScheme::parse("roman"), None);

        let mut s = settings(RevisionScheme::Letters, "P1");
        assert!(s.validate().is_err());
        let mut s = settings(RevisionScheme::Letters, "1");
        assert!(s.validate().is_err());
        let mut s = settings(RevisionScheme::Letters, "");
        assert!(s.validate().is_err());
        let mut s = settings(RevisionScheme::Letters, "P 1");
        assert!(s.validate().is_err());
    }

    #[test]
    fn settings_from_stored_falls_back_to_defaults() {
        assert_eq!(
            RevisionSettings::from_stored(None),
            RevisionSettings::default()
        );
        let stored = serde_json::json!({ "scheme": "numbers", "preliminary_prefix": "N" });
        let s = RevisionSettings::from_stored(Some(&stored));
        assert_eq!(s.scheme, RevisionScheme::Numbers);
        assert_eq!(s.preliminary_prefix, "N");
        // Unknown scheme reads as the default.
        let stored = serde_json::json!({ "scheme": "roman", "preliminary_prefix": "N" });
        let s = RevisionSettings::from_stored(Some(&stored));
        assert_eq!(s.scheme, RevisionScheme::Letters);
        // Bad prefix reads as the default prefix.
        let stored = serde_json::json!({ "scheme": "numbers", "preliminary_prefix": "1" });
        let s = RevisionSettings::from_stored(Some(&stored));
        assert_eq!(s.preliminary_prefix, "P");
        // to_json round trips.
        assert_eq!(
            s.to_json(),
            serde_json::json!({ "scheme": "numbers", "preliminary_prefix": "P" })
        );
    }
}
