//! Ordering and date sections of a note list, shared by the web notebook and the native apps.

use std::cmp::Ordering;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::EntryLocation;

/// The one letter whose lowercase form depends on its place in a word, "σ" inside one and "ς" at its end.
const CAPITAL_SIGMA: char = 'Σ';

/// The fields a note list sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListKey<'a, Time, Id> {
    /// The observation time, or whatever time the list shows for the note.
    pub time: Time,
    /// The title, for the title order.
    pub title: &'a str,
    /// The note ID, which breaks ties so the order is stable.
    pub id: Id,
}

/// Splits a title into alternating digit and text runs.
struct Chunks<'a> {
    rest: &'a str,
}

/// The order of a note list.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntrySort {
    /// Latest observation first.
    #[default]
    Newest,
    /// Earliest observation first.
    Oldest,
    /// Title in natural order, so "Site 2" comes before "Site 10".
    Title,
}

/// The heading a note is listed under when the list is in time order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DateSection {
    /// Observed today.
    Today,
    /// Observed yesterday.
    Yesterday,
    /// Observed earlier in the current Monday-to-Sunday week.
    ThisWeek,
    /// Observed in a calendar month, including any later date.
    Month {
        /// Calendar year.
        year: i16,
        /// Month of the year, from 1 to 12.
        month: i8,
    },
}

/// A run of ASCII digits or of other characters in a title.
enum Chunk<'a> {
    Digits(&'a str),
    Text(&'a str),
}

impl<'a> Chunks<'a> {
    const fn new(text: &'a str) -> Self {
        Self { rest: text }
    }
}

impl<'a> Iterator for Chunks<'a> {
    type Item = Chunk<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let first = self.rest.chars().next()?;
        let digits = first.is_ascii_digit();
        let end = self
            .rest
            .char_indices()
            .find(|(_, character)| character.is_ascii_digit() != digits)
            .map_or(self.rest.len(), |(index, _)| index);
        let (chunk, rest) = self.rest.split_at(end);
        self.rest = rest;
        Some(if digits {
            Chunk::Digits(chunk)
        } else {
            Chunk::Text(chunk)
        })
    }
}

/// Compares two notes in a list order.
///
/// Time orders break ties by ID.
/// The title order breaks ties by the newest time, then by ID.
pub fn compare_listed<Time: Ord, Id: Ord>(
    sort: EntrySort,
    left: &ListKey<'_, Time, Id>,
    right: &ListKey<'_, Time, Id>,
) -> Ordering {
    match sort {
        EntrySort::Newest => right.time.cmp(&left.time).then_with(|| left.id.cmp(&right.id)),
        EntrySort::Oldest => left.time.cmp(&right.time).then_with(|| left.id.cmp(&right.id)),
        EntrySort::Title => natural_title_cmp(left.title, right.title)
            .then_with(|| right.time.cmp(&left.time))
            .then_with(|| left.id.cmp(&right.id)),
    }
}

/// Compares titles case-insensitively, with runs of ASCII digits compared by their numeric value.
///
/// Letters compare by code point after lowercasing, so Finnish "ä" and "ö" sort after "z".
#[must_use]
pub fn natural_title_cmp(left: &str, right: &str) -> Ordering {
    let mut left_chunks = Chunks::new(left);
    let mut right_chunks = Chunks::new(right);
    loop {
        match (left_chunks.next(), right_chunks.next()) {
            (None, None) => return left.cmp(right),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_chunk), Some(right_chunk)) => {
                let order = match (left_chunk, right_chunk) {
                    (Chunk::Digits(a), Chunk::Digits(b)) => compare_digits(a, b),
                    (Chunk::Text(a), Chunk::Text(b)) => compare_lowercased(a, b),
                    (Chunk::Digits(_), Chunk::Text(_)) => Ordering::Less,
                    (Chunk::Text(_), Chunk::Digits(_)) => Ordering::Greater,
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Whether a note's title or text contains already lowercased search text.
///
/// Matching folds case but keeps diacritics, because Finnish treats "a" and "ä" as different letters.
#[must_use]
pub fn text_matches(title: &str, note: Option<&str>, lowercase_text: &str) -> bool {
    lowercase_text.is_empty()
        || title.to_lowercase().contains(lowercase_text)
        || note.is_some_and(|note| note.to_lowercase().contains(lowercase_text))
}

/// Formats coordinates as "latitude, longitude" with five decimals and a decimal point in every locale.
///
/// Five decimals locate a point to about one meter.
/// A locale-independent form keeps copied or shared coordinates readable by maps and other apps,
/// where a Finnish decimal comma would be mistaken for the separator between the two numbers.
#[must_use]
pub fn format_coordinates(location: EntryLocation) -> String {
    format!("{:.5}, {:.5}", location.latitude, location.longitude)
}

/// Builds the plain text a note is shared as: its title, observation date, note, and coordinates.
///
/// `observed_date` is the date as the reader sees it, so the shared text follows their locale.
/// Parts are separated by blank lines, and blank parts are left out.
#[must_use]
pub fn share_text(title: &str, observed_date: &str, note: Option<&str>, location: Option<EntryLocation>) -> String {
    let coordinates = location.map(format_coordinates);
    [Some(title), Some(observed_date), note, coordinates.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The section a note observed on `date` is listed under, seen on `today` in the same time zone.
#[must_use]
pub fn date_section(date: Date, today: Date) -> DateSection {
    let yesterday = today.yesterday().ok();
    if date == today {
        DateSection::Today
    } else if Some(date) == yesterday {
        DateSection::Yesterday
    } else if date < today && same_week(date, today) {
        DateSection::ThisWeek
    } else {
        DateSection::Month {
            year: date.year(),
            month: date.month(),
        }
    }
}

/// Whether two dates fall in the same Monday-to-Sunday week.
fn same_week(left: Date, right: Date) -> bool {
    let (left, right) = (left.iso_week_date(), right.iso_week_date());
    left.year() == right.year() && left.week() == right.week()
}

/// Compares two runs of text by code point after lowercasing, without building the lowercase strings.
fn compare_lowercased(left: &str, right: &str) -> Ordering {
    // Lowercasing letter by letter matches lowercasing the whole run for every letter but a capital sigma.
    if left.contains(CAPITAL_SIGMA) || right.contains(CAPITAL_SIGMA) {
        return left.to_lowercase().cmp(&right.to_lowercase());
    }
    left.chars()
        .flat_map(char::to_lowercase)
        .cmp(right.chars().flat_map(char::to_lowercase))
}

/// Compares two runs of ASCII digits by value without parsing, so any length works.
fn compare_digits(left: &str, right: &str) -> Ordering {
    let left_value = left.trim_start_matches('0');
    let right_value = right.trim_start_matches('0');
    left_value
        .len()
        .cmp(&right_value.len())
        .then_with(|| left_value.cmp(right_value))
        .then_with(|| left.len().cmp(&right.len()))
}

#[cfg(test)]
mod tests {
    use jiff::ToSpan as _;
    use jiff::civil::date;
    use proptest::prelude::*;

    use super::*;

    /// The section's place in a newest-first list, where a later section is greater.
    fn section_rank(section: DateSection) -> (u8, i16, i8) {
        match section {
            DateSection::Month { year, month } => (0, year, month),
            DateSection::ThisWeek => (1, 0, 0),
            DateSection::Yesterday => (2, 0, 0),
            DateSection::Today => (3, 0, 0),
        }
    }

    /// Titles from a few characters, so that equal prefixes, numbers, and case differences are common.
    fn close_titles() -> impl Strategy<Value = String> {
        prop_oneof!["[0a]{0,1}", "[01 aAäÄΣσς]{0,5}", any::<String>()]
    }

    proptest! {
        #[test]
        fn every_list_order_is_total(
            items in prop::array::uniform3((0_i64..3, close_titles(), 0_u8..3)),
            sort in prop::sample::select(vec![EntrySort::Newest, EntrySort::Oldest, EntrySort::Title]),
        ) {
            let [a, b, c] = items.each_ref().map(|(time, title, id)| ListKey { time: *time, title, id: *id });
            prop_assert_eq!(compare_listed(sort, &a, &a), Ordering::Equal);
            prop_assert_eq!(compare_listed(sort, &a, &b), compare_listed(sort, &b, &a).reverse());
            if compare_listed(sort, &a, &b).is_le() && compare_listed(sort, &b, &c).is_le() {
                prop_assert!(compare_listed(sort, &a, &c).is_le());
            }
            // Only notes that share an ID can be equal.
            prop_assert!(a.id == b.id || compare_listed(sort, &a, &b).is_ne());
        }

        #[test]
        fn date_sections_never_move_backwards_in_time(
            today in 0_i64..40_000,
            ages in prop::array::uniform2(prop_oneof![0_i64..8, 0_i64..800]),
        ) {
            let today = date(1950, 1, 1).checked_add(today.days()).unwrap();
            let [newer, older] = [ages[0].min(ages[1]), ages[0].max(ages[1])]
                .map(|age| date_section(today.checked_sub(age.days()).unwrap(), today));
            prop_assert!(section_rank(newer) >= section_rank(older), "{newer:?} before {older:?}");
        }
    }

    #[test]
    fn text_compares_as_its_lowercase_strings_do() {
        let samples = [
            "", "a", "A", "ab", "Ab", "aB", "b", "Z", "z", "ä", "Ä", "Ö", "ö", "å", "Å", "ß", "ẞ", "İ", "i", "I", "ı",
            "ΟΔΟΣ", "οδος", "οδοσ", "Σ", "σ", "ς", "ΣΑ", "σα", "aΣ", "aσ", "aς", "Ǆ", "ǆ", "ǅ", "é", "É", "e\u{301}",
            "😀", "Kuusi", "kuusi", "KUUSI", "Kuusi ", "kuusI!",
        ];
        for left in samples {
            for right in samples {
                assert_eq!(
                    compare_lowercased(left, right),
                    left.to_lowercase().cmp(&right.to_lowercase()),
                    "{left:?} against {right:?}"
                );
            }
        }
    }

    fn sorted(sort: EntrySort, items: &[(i64, &'static str, u8)]) -> Vec<u8> {
        let mut items = items.to_vec();
        items.sort_by(|left, right| {
            compare_listed(
                sort,
                &ListKey {
                    time: left.0,
                    title: left.1,
                    id: left.2,
                },
                &ListKey {
                    time: right.0,
                    title: right.1,
                    id: right.2,
                },
            )
        });
        items.into_iter().map(|item| item.2).collect()
    }

    #[test]
    fn titles_sort_numbers_by_value_ignore_case_and_put_finnish_letters_last() {
        let items = [
            (1, "Site 10", 1),
            (2, "site 2", 2),
            (3, "Site", 3),
            (4, "Site 02", 4),
            (5, "beta", 5),
            (6, "Ääni", 6),
            (7, "Zeta", 7),
        ];
        assert_eq!(sorted(EntrySort::Title, &items), [5, 3, 2, 4, 1, 7, 6]);
    }

    #[test]
    fn time_orders_break_ties_by_id() {
        let items = [(10, "B", 2), (50, "Late", 9), (10, "A", 1)];
        assert_eq!(sorted(EntrySort::Newest, &items), [9, 1, 2]);
        assert_eq!(sorted(EntrySort::Oldest, &items), [1, 2, 9]);
    }

    #[test]
    fn shared_text_skips_blank_parts_and_keeps_a_decimal_point() {
        let location = EntryLocation {
            latitude: 60.125,
            longitude: 24.937_51,
        };
        assert_eq!(format_coordinates(location), "60.12500, 24.93751");
        assert_eq!(
            share_text("Heron", "4.10.2026", Some("  "), Some(location)),
            "Heron\n\n4.10.2026\n\n60.12500, 24.93751"
        );
        assert_eq!(
            share_text("Heron", "4 Oct 2026", Some("Grey"), None),
            "Heron\n\n4 Oct 2026\n\nGrey"
        );
    }

    #[test]
    fn search_folds_case_but_keeps_diacritics() {
        assert!(text_matches("Nesting box", None, "nest"));
        assert!(text_matches("Birch", Some("Woodpecker NEST"), "nest"));
        assert!(text_matches("Ääni", None, "ää"));
        assert!(!text_matches("Ääni", None, "aani"));
        assert!(text_matches("Anything", None, ""));
    }

    #[test]
    fn sections_follow_today_yesterday_the_monday_week_and_months() {
        // 2026-12-17 is a Thursday, so its week started on Monday 2026-12-14.
        let today = date(2026, 12, 17);
        for (observed, section) in [
            (date(2026, 12, 17), DateSection::Today),
            (date(2026, 12, 16), DateSection::Yesterday),
            (date(2026, 12, 14), DateSection::ThisWeek),
            (date(2026, 12, 13), DateSection::Month { year: 2026, month: 12 }),
            (date(2026, 11, 30), DateSection::Month { year: 2026, month: 11 }),
            (date(2026, 12, 18), DateSection::Month { year: 2026, month: 12 }),
        ] {
            assert_eq!(date_section(observed, today), section, "{observed}");
        }
        // On a Monday, Sunday is yesterday and nothing earlier is in this week.
        let monday = date(2026, 12, 14);
        assert_eq!(date_section(date(2026, 12, 13), monday), DateSection::Yesterday);
        assert_eq!(
            date_section(date(2026, 12, 12), monday),
            DateSection::Month { year: 2026, month: 12 }
        );
        // The week of 2026-12-31 runs into January.
        assert_eq!(
            date_section(date(2026, 12, 29), date(2027, 1, 1)),
            DateSection::ThisWeek
        );
    }
}
