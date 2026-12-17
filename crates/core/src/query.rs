//! Searching, filtering, sorting, merging, and exporting the note list, shared by the native apps.

use std::collections::HashSet;
use std::time::SystemTime;

use api_types::{DateSection, ExportedNote, ListKey, compare_listed, date_section, export_notes, text_matches};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::LogEntry;

/// A search over the note list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EntryQuery {
    /// Text that the title or note must contain, ignoring case and surrounding whitespace.
    pub text: String,
    /// Which notes to keep.
    pub filter: EntryFilter,
    /// The order of the result.
    pub sort: EntrySort,
    /// Only notes with this tag, compared after normalization. `None` keeps every note.
    #[uniffi(default)]
    pub tag: Option<String>,
}

/// A run of notes listed under one date heading, in the order they were given.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct EntrySectionGroup {
    /// The heading the notes are listed under.
    pub section: EntrySection,
    /// The notes in this run.
    pub entries: Vec<LogEntry>,
}

/// Which notes the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EntryFilter {
    /// Every note.
    All,
    /// Notes with a saved photo.
    WithPhoto,
    /// Notes with saved coordinates.
    WithLocation,
    /// Notes with a saved audio clip.
    WithAudio,
    /// Notes with an edit waiting in the offline queue.
    Pending,
}

/// A file format the note list can be exported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ExportFormat {
    /// A GeoJSON feature collection for map tools. Notes without coordinates have no geometry.
    GeoJson,
    /// GPX waypoints for GPS devices and hiking apps. Only notes with coordinates are included.
    Gpx,
    /// Comma-separated values for spreadsheets.
    Csv,
}

/// The order of the note list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EntrySort {
    /// Latest observation first.
    Newest,
    /// Earliest observation first.
    Oldest,
    /// Title in natural order, so "Site 2" comes before "Site 10".
    Title,
}

/// The heading a note is listed under when the list is in time order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EntrySection {
    /// Observed today.
    Today,
    /// Observed yesterday.
    Yesterday,
    /// Observed earlier in the current Monday-to-Sunday week.
    ThisWeek,
    /// Observed in a calendar month, including any later date.
    Month {
        /// Calendar year.
        year: i32,
        /// Month of the year, from 1 to 12.
        month: i32,
    },
}

impl From<ExportFormat> for api_types::ExportFormat {
    fn from(format: ExportFormat) -> Self {
        match format {
            ExportFormat::GeoJson => Self::GeoJson,
            ExportFormat::Gpx => Self::Gpx,
            ExportFormat::Csv => Self::Csv,
        }
    }
}

/// Returns the notes that match `query`, in its order.
///
/// `pending_entry_ids` lists the notes with a queued edit, for [`EntryFilter::Pending`].
/// Text matching folds case but keeps diacritics, because Finnish treats "a" and "ä" as different letters.
#[uniffi::export]
#[must_use]
#[expect(clippy::needless_pass_by_value, reason = "UniFFI lowers records as owned values")]
pub fn query_entries(entries: Vec<LogEntry>, query: EntryQuery, pending_entry_ids: Vec<String>) -> Vec<LogEntry> {
    let text = query.text.trim().to_lowercase();
    // A tag no note could carry matches nothing.
    let tag = query.tag.as_deref().map(|tag| api_types::normalize_tag(tag).ok());
    let pending: HashSet<String> = pending_entry_ids.into_iter().collect();
    let mut matches: Vec<LogEntry> = entries
        .into_iter()
        .filter(|entry| match query.filter {
            EntryFilter::All => true,
            EntryFilter::WithPhoto => !entry.photos.is_empty(),
            EntryFilter::WithLocation => entry.location.is_some(),
            EntryFilter::WithAudio => entry.audio.is_some(),
            EntryFilter::Pending => pending.contains(&entry.id),
        })
        .filter(|entry| {
            tag.as_ref()
                .is_none_or(|tag| tag.as_ref().is_some_and(|tag| entry.tags.contains(tag)))
        })
        .filter(|entry| text_matches(&entry.title, entry.note.as_deref(), &text))
        .collect();
    let sort = match query.sort {
        EntrySort::Newest => api_types::EntrySort::Newest,
        EntrySort::Oldest => api_types::EntrySort::Oldest,
        EntrySort::Title => api_types::EntrySort::Title,
    };
    matches.sort_by(|left, right| compare_listed(sort, &list_key(left), &list_key(right)));
    matches
}

/// Lists the tags the notes carry, most used first and then alphabetically, for tag suggestions and filters.
#[uniffi::export]
#[must_use]
pub fn all_tags(entries: &[LogEntry]) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for tag in entries.iter().flat_map(|entry| &entry.tags) {
        match counts.iter_mut().find(|(known, _)| known == tag) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => counts.push((tag, 1)),
        }
    }
    counts.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    counts.into_iter().map(|(tag, _)| tag.to_owned()).collect()
}

/// Exports notes as the text of a GeoJSON, GPX, or CSV file, in the order given.
///
/// The backend and the web notebook export the same formats, so a file has the same shape everywhere.
#[uniffi::export]
#[must_use]
pub fn export_entries(entries: &[LogEntry], format: ExportFormat) -> String {
    let notes: Vec<ExportedNote<'_>> = entries
        .iter()
        .map(|entry| ExportedNote {
            id: &entry.id,
            title: &entry.title,
            note: entry.note.as_deref(),
            observed_at: timestamp(display_time(entry)),
            created_at: timestamp(entry.created_at),
            location: entry.location.map(Into::into),
            tags: &entry.tags,
            photo_count: entry.photos.len(),
            has_audio: entry.audio.is_some(),
        })
        .collect();
    export_notes(&notes, format.into())
}

/// The suggested name of an exported file, such as "fieldlog-notes.gpx".
#[uniffi::export]
#[must_use]
pub fn export_file_name(format: ExportFormat) -> String {
    api_types::ExportFormat::from(format).file_name()
}

/// The media type of an exported file, for a share sheet or a saved file.
#[uniffi::export]
#[must_use]
pub fn export_media_type(format: ExportFormat) -> String {
    api_types::ExportFormat::from(format).media_type().to_owned()
}

/// The time the list shows and sorts by: the field observation time, or the creation time without one.
#[uniffi::export]
#[must_use]
pub fn display_time(entry: &LogEntry) -> SystemTime {
    entry.observed_at.unwrap_or(entry.created_at)
}

/// Splits notes that are already in time order into runs under Today, Yesterday, This week, and month headings.
///
/// Dates are calendar days in `time_zone`, an IANA name such as "Europe/Helsinki",
/// and an unknown name falls back to UTC.
/// The web notebook uses the same rules, so a note gets the same heading everywhere.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI lowers strings and sequences as owned values"
)]
pub fn group_entries(entries: Vec<LogEntry>, now: SystemTime, time_zone: String) -> Vec<EntrySectionGroup> {
    let zone = TimeZone::get(&time_zone).unwrap_or(TimeZone::UTC);
    let today = local_date(now, &zone);
    let mut groups: Vec<EntrySectionGroup> = Vec::new();
    for entry in entries {
        let section = entry_section(date_section(local_date(display_time(&entry), &zone), today));
        match groups.last_mut() {
            Some(group) if group.section == section => group.entries.push(entry),
            _ => groups.push(EntrySectionGroup {
                section,
                entries: vec![entry],
            }),
        }
    }
    groups
}

/// Replaces or adds `saved` notes, drops `removed_ids`, and returns the list newest first.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI lowers sequences as an owned vector"
)]
pub fn merge_entries(entries: Vec<LogEntry>, saved: Vec<LogEntry>, removed_ids: Vec<String>) -> Vec<LogEntry> {
    let replaced: HashSet<&str> = saved
        .iter()
        .map(|entry| entry.id.as_str())
        .chain(removed_ids.iter().map(String::as_str))
        .collect();
    let mut merged: Vec<LogEntry> = entries
        .into_iter()
        .filter(|entry| !replaced.contains(entry.id.as_str()))
        .collect();
    let mut seen = HashSet::new();
    // The last copy of a note saved twice is the newest one.
    for entry in saved.into_iter().rev() {
        if seen.insert(entry.id.clone()) && !removed_ids.contains(&entry.id) {
            merged.push(entry);
        }
    }
    sort_newest_first(&mut merged);
    merged
}

/// Sorts notes by [`display_time`], newest first, with the ID breaking ties so the order is stable.
pub fn sort_newest_first(entries: &mut [LogEntry]) {
    entries.sort_by(|left, right| compare_listed(api_types::EntrySort::Newest, &list_key(left), &list_key(right)));
}

fn list_key(entry: &LogEntry) -> ListKey<'_, SystemTime, &str> {
    ListKey {
        time: display_time(entry),
        title: &entry.title,
        id: &entry.id,
    }
}

/// The calendar date of `time` in `zone`, treating a time outside jiff's range as the Unix epoch.
fn local_date(time: SystemTime, zone: &TimeZone) -> jiff::civil::Date {
    timestamp(time).to_zoned_datetime(zone.clone()).date()
}

/// `time` as a timestamp, treating a time outside jiff's range as the Unix epoch.
fn timestamp(time: SystemTime) -> Timestamp {
    Timestamp::try_from(time).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn entry_section(section: DateSection) -> EntrySection {
    match section {
        DateSection::Today => EntrySection::Today,
        DateSection::Yesterday => EntrySection::Yesterday,
        DateSection::ThisWeek => EntrySection::ThisWeek,
        DateSection::Month { year, month } => EntrySection::Month {
            year: i32::from(year),
            month: i32::from(month),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::EntryLocation;

    fn entry(id: &str, title: &str, created_secs: u64) -> LogEntry {
        LogEntry {
            id: id.to_owned(),
            revision: 1,
            title: title.to_owned(),
            note: None,
            created_at: UNIX_EPOCH.checked_add(Duration::from_secs(created_secs)).unwrap(),
            location: None,
            photos: Vec::new(),
            observed_at: None,
            tags: Vec::new(),
            audio: None,
        }
    }

    fn query(text: &str, filter: EntryFilter, sort: EntrySort) -> EntryQuery {
        EntryQuery {
            text: text.to_owned(),
            filter,
            sort,
            tag: None,
        }
    }

    fn ids(entries: &[LogEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    #[test]
    fn exports_use_the_shared_formats_and_the_display_time() {
        let located = LogEntry {
            location: Some(EntryLocation {
                latitude: 60.17,
                longitude: 24.94,
            }),
            tags: vec!["birds".into()],
            observed_at: Some(UNIX_EPOCH.checked_add(Duration::from_secs(60)).unwrap()),
            ..entry("heron", "Heron, grey", 1)
        };
        let entries = vec![located, entry("moss", "Moss", 2)];
        let csv = export_entries(&entries, ExportFormat::Csv);
        assert_eq!(
            csv.lines().nth(1),
            Some("heron,1970-01-01T00:01:00Z,1970-01-01T00:00:01Z,\"Heron, grey\",,60.17,24.94,birds,0,false")
        );
        assert_eq!(
            csv.lines().nth(2),
            Some("moss,1970-01-01T00:00:02Z,1970-01-01T00:00:02Z,Moss,,,,,0,false")
        );
        let gpx = export_entries(&entries, ExportFormat::Gpx);
        assert_eq!(gpx.matches("<wpt ").count(), 1);
        assert!(export_entries(&entries, ExportFormat::GeoJson).contains(r#""coordinates":[24.94,60.17]"#));
        assert_eq!(export_file_name(ExportFormat::GeoJson), "fieldlog-notes.geojson");
        assert_eq!(export_media_type(ExportFormat::Gpx), "application/gpx+xml");
    }

    #[test]
    fn tag_filter_normalizes_the_tag_and_all_tags_ranks_by_use() {
        let tagged = |id: &str, tags: &[&str]| LogEntry {
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            ..entry(id, id, 1)
        };
        let entries = vec![
            tagged("heron", &["birds", "lake"]),
            tagged("moss", &["plants"]),
            tagged("tit", &["birds"]),
        ];
        let by_tag = |tag: &str| EntryQuery {
            tag: Some(tag.to_owned()),
            ..query("", EntryFilter::All, EntrySort::Title)
        };
        assert_eq!(
            ids(&query_entries(entries.clone(), by_tag(" Birds "), Vec::new())),
            ["heron", "tit"]
        );
        assert_eq!(query_entries(entries.clone(), by_tag("a,b"), Vec::new()), Vec::new());
        assert_eq!(all_tags(&entries), ["birds", "lake", "plants"]);
        assert_eq!(crate::normalized_tag(" Lake ".to_owned()).as_deref(), Some("lake"));
        assert_eq!(crate::normalized_tag(" ".to_owned()), None);
    }

    #[test]
    fn title_sort_orders_numbers_by_value_and_ignores_case() {
        let entries = vec![
            entry("ten", "Site 10", 1),
            entry("two", "site 2", 2),
            entry("plain", "Site", 3),
            entry("padded", "Site 02", 4),
            entry("beta", "beta", 5),
        ];
        let sorted = query_entries(entries, query("", EntryFilter::All, EntrySort::Title), vec![]);
        assert_eq!(ids(&sorted), ["beta", "plain", "two", "padded", "ten"]);
    }

    #[test]
    fn finnish_letters_sort_after_z_and_do_not_match_their_base_letter() {
        let entries = vec![entry("a", "Ääni", 1), entry("z", "Zeta", 2), entry("o", "Saari", 3)];
        let sorted = query_entries(entries.clone(), query("", EntryFilter::All, EntrySort::Title), vec![]);
        assert_eq!(ids(&sorted), ["o", "z", "a"]);
        let found = query_entries(
            entries.clone(),
            query("ää", EntryFilter::All, EntrySort::Newest),
            vec![],
        );
        assert_eq!(ids(&found), ["a"]);
        let base = query_entries(entries, query("aani", EntryFilter::All, EntrySort::Newest), vec![]);
        assert_eq!(ids(&base), Vec::<&str>::new());
    }

    #[test]
    fn search_matches_title_or_note_ignoring_case_and_whitespace() {
        let mut noted = entry("noted", "Birch", 1);
        noted.note = Some("Woodpecker NEST".to_owned());
        let entries = vec![noted, entry("titled", "Nesting box", 2), entry("other", "Pine", 3)];
        let found = query_entries(entries, query("  nest ", EntryFilter::All, EntrySort::Newest), vec![]);
        assert_eq!(ids(&found), ["titled", "noted"]);
    }

    #[test]
    fn filters_keep_photos_locations_or_pending_edits() {
        let mut photo = entry("photo", "Photo", 1);
        photo.photos = vec![crate::EntryPhoto {
            id: "photo".into(),
            byte_size: 12,
        }];
        let mut located = entry("located", "Located", 2);
        located.location = Some(EntryLocation {
            latitude: 60.0,
            longitude: 24.0,
        });
        let entries = vec![photo, located, entry("plain", "Plain", 3)];
        let newest = |filter| {
            query_entries(
                entries.clone(),
                query("", filter, EntrySort::Newest),
                vec!["plain".to_owned()],
            )
        };
        assert_eq!(ids(&newest(EntryFilter::All)), ["plain", "located", "photo"]);
        assert_eq!(ids(&newest(EntryFilter::WithPhoto)), ["photo"]);
        assert_eq!(ids(&newest(EntryFilter::WithLocation)), ["located"]);
        assert_eq!(ids(&newest(EntryFilter::Pending)), ["plain"]);
    }

    #[test]
    fn time_sorts_use_the_observation_time_and_break_ties_by_id() {
        let mut observed_late = entry("observed", "Observed", 1);
        observed_late.observed_at = UNIX_EPOCH.checked_add(Duration::from_secs(50));
        let entries = vec![entry("b", "B", 10), observed_late, entry("a", "A", 10)];
        assert_eq!(
            Some(display_time(&entries[1])),
            UNIX_EPOCH.checked_add(Duration::from_secs(50))
        );
        let newest = query_entries(entries.clone(), query("", EntryFilter::All, EntrySort::Newest), vec![]);
        assert_eq!(ids(&newest), ["observed", "a", "b"]);
        let oldest = query_entries(entries, query("", EntryFilter::All, EntrySort::Oldest), vec![]);
        assert_eq!(ids(&oldest), ["a", "b", "observed"]);
    }

    #[test]
    fn merge_replaces_adds_and_removes_notes_newest_first() {
        let current = vec![
            entry("old", "Old", 1),
            entry("kept", "Kept", 2),
            entry("gone", "Gone", 3),
        ];
        let mut edited = entry("old", "Edited", 1);
        edited.revision = 2;
        let mut stale = edited.clone();
        stale.title = "Stale".to_owned();
        let merged = merge_entries(
            current,
            vec![stale, edited, entry("new", "New", 4)],
            vec!["gone".to_owned()],
        );
        assert_eq!(ids(&merged), ["new", "kept", "old"]);
        assert_eq!(merged[2].title, "Edited");
    }

    /// A note observed at `utc`, an RFC 3339 time.
    fn observed(id: &str, utc: &str) -> LogEntry {
        let time: Timestamp = utc.parse().unwrap();
        LogEntry {
            observed_at: Some(SystemTime::try_from(time).unwrap()),
            ..entry(id, id, 0)
        }
    }

    fn sections(groups: &[EntrySectionGroup]) -> Vec<(EntrySection, Vec<&str>)> {
        groups
            .iter()
            .map(|group| (group.section, ids(&group.entries)))
            .collect()
    }

    #[test]
    fn groups_follow_local_calendar_days() {
        // Thursday 17 December 2026, at noon in Helsinki.
        let now = SystemTime::try_from("2026-12-17T10:00:00Z".parse::<Timestamp>().unwrap()).unwrap();
        let entries = vec![
            observed("past-midnight", "2026-12-16T23:30:00Z"),
            observed("yesterday", "2026-12-16T12:00:00Z"),
            observed("monday", "2026-12-14T12:00:00Z"),
            observed("sunday", "2026-12-13T12:00:00Z"),
            observed("november", "2026-11-30T12:00:00Z"),
        ];

        let helsinki = group_entries(entries.clone(), now, "Europe/Helsinki".to_owned());
        assert_eq!(
            sections(&helsinki),
            [
                (EntrySection::Today, vec!["past-midnight"]),
                (EntrySection::Yesterday, vec!["yesterday"]),
                (EntrySection::ThisWeek, vec!["monday"]),
                (EntrySection::Month { year: 2026, month: 12 }, vec!["sunday"]),
                (EntrySection::Month { year: 2026, month: 11 }, vec!["november"]),
            ]
        );

        let unknown = group_entries(entries, now, "Nowhere/Unknown".to_owned());
        assert_eq!(
            sections(&unknown).first(),
            Some(&(EntrySection::Yesterday, vec!["past-midnight", "yesterday"]))
        );
    }

    #[test]
    fn groups_keep_the_given_order() {
        let now = SystemTime::try_from("2026-12-17T10:00:00Z".parse::<Timestamp>().unwrap()).unwrap();
        let oldest_first = vec![
            observed("november", "2026-11-30T12:00:00Z"),
            observed("today", "2026-12-17T08:00:00Z"),
        ];
        let groups = group_entries(oldest_first, now, "UTC".to_owned());
        assert_eq!(
            sections(&groups),
            [
                (EntrySection::Month { year: 2026, month: 11 }, vec!["november"]),
                (EntrySection::Today, vec!["today"]),
            ]
        );
        assert_eq!(
            group_entries(Vec::new(), now, "UTC".to_owned()),
            Vec::<EntrySectionGroup>::new()
        );
    }
}
