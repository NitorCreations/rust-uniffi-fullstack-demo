//! Filtering, sorting, date sections, and paging of the notebook list.

use api_types::{DateSection, Entry, EntrySort, ListKey, compare_listed, date_section, text_matches};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;

/// How many notes one page of the list shows.
const PAGE_SIZE: usize = api_types::ENTRY_PAGE_SIZE as usize;

/// The list controls a browser submits with a search, a filter or sort change, or a request for more notes.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
pub struct ListQuery {
    /// Text that the title or note must contain.
    #[serde(default)]
    pub q: String,
    /// Which notes to show.
    #[serde(default)]
    pub filter: ListFilter,
    /// Only notes with this tag, or every note when blank.
    #[serde(default)]
    pub tag: String,
    /// The order of the list.
    #[serde(default)]
    pub sort: EntrySort,
    /// How many notes the earlier pages showed, or none for the first page.
    #[serde(default)]
    pub offset: Option<usize>,
    /// How many notes the page already shows, so a refresh keeps the pages it appended.
    #[serde(default)]
    pub count: Option<usize>,
    /// The change token the shown list was read at.
    /// A refresh that carries it gets no new list when nothing changed.
    #[serde(default)]
    pub since: Option<String>,
}

/// The notes of one list page, in display order and split into sections.
pub(super) struct ListedPage<'a> {
    /// Runs of notes under one heading, or a single run without a heading in title order.
    pub(super) sections: Vec<ListedSection<'a>>,
    /// How many notes the page shows.
    pub(super) count: usize,
    /// The offset of the next page, when more notes match.
    pub(super) next_offset: Option<usize>,
    /// Whether the first section continues the last section of the previous page.
    pub(super) continues_section: bool,
}

/// A run of notes that share a date section.
pub(super) struct ListedSection<'a> {
    /// The date section, or none in title order.
    pub(super) section: Option<DateSection>,
    /// The notes in display order.
    pub(super) entries: Vec<&'a Entry>,
}

/// Which notes the list shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListFilter {
    /// Every note.
    #[default]
    All,
    /// Notes with a photo.
    Photo,
    /// Notes with coordinates.
    Location,
}

impl ListQuery {
    /// The search text as the list applies it: trimmed and cut to the search limit.
    #[must_use]
    pub fn search(&self) -> String {
        self.q.trim().chars().take(api_types::ENTRY_SEARCH_MAX_CHARS).collect()
    }

    /// The `has_photo` filter for a backend listing query.
    #[must_use]
    pub const fn has_photo(&self) -> Option<bool> {
        match self.filter {
            ListFilter::Photo => Some(true),
            ListFilter::All | ListFilter::Location => None,
        }
    }

    /// The `has_location` filter for a backend listing query.
    #[must_use]
    pub const fn has_location(&self) -> Option<bool> {
        match self.filter {
            ListFilter::Location => Some(true),
            ListFilter::All | ListFilter::Photo => None,
        }
    }

    /// The tag filter in its stored form, or `None` when the list shows every tag.
    #[must_use]
    pub fn tag(&self) -> Option<String> {
        api_types::normalize_tag(&self.tag).ok()
    }

    /// Whether this is a later page of the list.
    pub(super) fn paginated(&self) -> bool {
        self.offset.is_some_and(|offset| offset > 0)
    }

    /// The filter as its form value.
    pub(super) const fn filter_value(&self) -> &'static str {
        match self.filter {
            ListFilter::All => "all",
            ListFilter::Photo => "photo",
            ListFilter::Location => "location",
        }
    }

    /// The sort as its form value.
    pub(super) const fn sort_value(&self) -> &'static str {
        match self.sort {
            EntrySort::Newest => "newest",
            EntrySort::Oldest => "oldest",
            EntrySort::Title => "title",
        }
    }
}

/// Filters, sorts, and pages notes, and splits the page into date sections in the viewer's time zone.
pub(super) fn arrange<'a>(
    entries: &'a [Entry],
    query: &ListQuery,
    now: Timestamp,
    time_zone: &TimeZone,
) -> ListedPage<'a> {
    let text = query.search().to_lowercase();
    let tag = query.tag();
    let mut matches: Vec<&Entry> = entries
        .iter()
        .filter(|entry| match query.filter {
            ListFilter::All => true,
            ListFilter::Photo => !entry.photos.is_empty(),
            ListFilter::Location => entry.location.is_some(),
        })
        .filter(|entry| tag.as_ref().is_none_or(|tag| entry.tags.contains(tag)))
        .filter(|entry| text_matches(&entry.title, entry.note.as_deref(), &text))
        .collect();
    matches.sort_by(|left, right| compare_listed(query.sort, &list_key(left), &list_key(right)));
    let offset = query.offset.unwrap_or(0).min(matches.len());
    let length = query.count.map_or(PAGE_SIZE, |count| count.max(PAGE_SIZE));
    let end = offset.saturating_add(length).min(matches.len());
    let next_offset = (end < matches.len()).then_some(end);
    let page = matches.get(offset..end).unwrap_or_default();
    let today = now.to_zoned_datetime(time_zone.clone()).date();
    let section_of = |entry: &Entry| {
        (query.sort != EntrySort::Title)
            .then(|| date_section(entry.observed_at.to_zoned_datetime(time_zone.clone()).date(), today))
    };
    let previous_section = offset
        .checked_sub(1)
        .and_then(|index| matches.get(index))
        .map(|entry| section_of(entry));
    let mut sections: Vec<ListedSection<'a>> = Vec::new();
    for entry in page {
        let section = section_of(entry);
        match sections.last_mut() {
            Some(last) if last.section == section => last.entries.push(entry),
            _ => sections.push(ListedSection {
                section,
                entries: vec![entry],
            }),
        }
    }
    let continues_section = sections
        .first()
        .is_some_and(|first| first.section.is_some() && previous_section == Some(first.section));
    ListedPage {
        sections,
        count: page.len(),
        next_offset,
        continues_section,
    }
}

fn list_key(entry: &Entry) -> ListKey<'_, Timestamp, uuid::Uuid> {
    ListKey {
        time: entry.observed_at,
        title: &entry.title,
        id: entry.id,
    }
}

#[cfg(test)]
mod tests {
    use api_types::EntryLocation;

    use super::*;

    fn entry(title: &str, observed_at: &str, id: u128) -> Entry {
        Entry {
            id: uuid::Uuid::from_u128(id),
            revision: 1,
            title: title.to_owned(),
            note: None,
            observed_at: observed_at.parse().unwrap(),
            created_at: observed_at.parse().unwrap(),
            location: None,
            photos: Vec::new(),
            audio: None,
            tags: Vec::new(),
        }
    }

    fn titles(page: &ListedPage<'_>) -> Vec<(Option<DateSection>, Vec<String>)> {
        page.sections
            .iter()
            .map(|section| {
                (
                    section.section,
                    section.entries.iter().map(|entry| entry.title.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn notes_are_sectioned_by_the_viewers_date_and_title_order_has_no_sections() {
        let helsinki = jiff::tz::db().get("Europe/Helsinki").unwrap();
        // 22:30 UTC on Wednesday is already Thursday in Helsinki.
        let now: Timestamp = "2026-12-17T10:00:00Z".parse().unwrap();
        let entries = [
            entry("Late Wednesday", "2026-12-16T22:30:00Z", 1),
            entry("Tuesday", "2026-12-15T12:00:00Z", 2),
            entry("November", "2026-11-20T12:00:00Z", 3),
        ];
        let page = arrange(&entries, &ListQuery::default(), now, &helsinki);
        assert_eq!(
            titles(&page),
            [
                (Some(DateSection::Today), vec!["Late Wednesday".to_owned()]),
                (Some(DateSection::ThisWeek), vec!["Tuesday".to_owned()]),
                (
                    Some(DateSection::Month { year: 2026, month: 11 }),
                    vec!["November".to_owned()]
                ),
            ]
        );
        let by_title = ListQuery {
            sort: EntrySort::Title,
            ..ListQuery::default()
        };
        assert_eq!(
            titles(&arrange(&entries, &by_title, now, &helsinki)),
            [(
                None,
                vec!["Late Wednesday".to_owned(), "November".to_owned(), "Tuesday".to_owned()]
            )]
        );
    }

    #[test]
    fn filters_and_pages_apply_before_sections() {
        let now: Timestamp = "2026-12-17T10:00:00Z".parse().unwrap();
        let mut entries: Vec<Entry> = (0..60)
            .map(|index| entry(&format!("Note {index}"), "2026-12-01T12:00:00Z", index))
            .collect();
        if let Some(first) = entries.first_mut() {
            first.photos = vec![api_types::EntryPhoto {
                id: uuid::Uuid::from_u128(1),
                byte_size: 12,
            }];
            first.location = Some(EntryLocation {
                latitude: 60.0,
                longitude: 24.0,
            });
        }
        let first = arrange(&entries, &ListQuery::default(), now, &TimeZone::UTC);
        assert_eq!((first.count, first.next_offset), (50, Some(50)));
        let second = ListQuery {
            offset: Some(50),
            ..ListQuery::default()
        };
        let second = arrange(&entries, &second, now, &TimeZone::UTC);
        assert_eq!((second.count, second.next_offset), (10, None));
        assert!(second.continues_section);
        assert!(!first.continues_section);
        let refreshed = ListQuery {
            count: Some(55),
            ..ListQuery::default()
        };
        let refreshed = arrange(&entries, &refreshed, now, &TimeZone::UTC);
        assert_eq!((refreshed.count, refreshed.next_offset), (55, Some(55)));
        let photos = ListQuery {
            filter: ListFilter::Photo,
            q: "  NOTE 0 ".to_owned(),
            ..ListQuery::default()
        };
        assert_eq!(arrange(&entries, &photos, now, &TimeZone::UTC).count, 1);
        let beyond = ListQuery {
            offset: Some(500),
            ..ListQuery::default()
        };
        assert_eq!(arrange(&entries, &beyond, now, &TimeZone::UTC).count, 0);
    }

    #[test]
    fn filters_map_to_backend_listing_flags_and_form_values() {
        let with = |filter| ListQuery {
            filter,
            ..ListQuery::default()
        };
        assert_eq!(
            [ListFilter::All, ListFilter::Photo, ListFilter::Location].map(|filter| {
                let query = with(filter);
                (query.has_photo(), query.has_location(), query.filter_value())
            }),
            [
                (None, None, "all"),
                (Some(true), None, "photo"),
                (None, Some(true), "location"),
            ]
        );
    }

    #[test]
    fn sorts_map_to_their_form_values() {
        let values = [EntrySort::Newest, EntrySort::Oldest, EntrySort::Title].map(|sort| {
            ListQuery {
                sort,
                ..ListQuery::default()
            }
            .sort_value()
        });
        assert_eq!(values, ["newest", "oldest", "title"]);
    }

    #[test]
    fn only_a_positive_offset_is_a_later_page() {
        let at = |offset| ListQuery {
            offset,
            ..ListQuery::default()
        };
        assert!(!at(None).paginated());
        assert!(!at(Some(0)).paginated());
        assert!(at(Some(1)).paginated());
        assert!(at(Some(50)).paginated());
    }
}
