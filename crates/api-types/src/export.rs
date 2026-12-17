//! Note exports as GeoJSON, GPX, and CSV files.
//!
//! The backend, the web notebook, and the mobile core all export through these functions,
//! so a file has the same shape wherever it was made.

use std::borrow::Cow;
use std::fmt::Write as _;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Entry, EntryLocation};

/// The name of an exported file without its extension.
pub const EXPORT_FILE_STEM: &str = "fieldlog-notes";

/// First characters that make a spreadsheet read a cell as a formula.
const CSV_FORMULA_PREFIXES: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// CSV columns, in order.
const CSV_HEADER: [&str; 10] = [
    "id",
    "observed_at",
    "created_at",
    "title",
    "note",
    "latitude",
    "longitude",
    "tags",
    "photos",
    "audio",
];

/// The fields of one note that an export carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExportedNote<'a> {
    /// The note's ID.
    pub id: &'a str,
    /// Short title.
    pub title: &'a str,
    /// Optional free-form note.
    pub note: Option<&'a str>,
    /// Field observation time.
    pub observed_at: Timestamp,
    /// Time the note was first saved.
    pub created_at: Timestamp,
    /// Optional coordinates.
    pub location: Option<EntryLocation>,
    /// Normalized tags in the author's order.
    pub tags: &'a [String],
    /// Number of attached photos. Exports list the count, not the images.
    pub photo_count: usize,
    /// Whether the note has an audio clip. Exports flag the clip, not its sound.
    pub has_audio: bool,
}

/// Parameters of an export request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportQuery {
    /// The file format to export.
    pub format: ExportFormat,
}

/// A file format notes can be exported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    /// An RFC 7946 GeoJSON feature collection with one feature per note.
    /// Notes without coordinates have a null geometry.
    #[serde(rename = "geojson")]
    GeoJson,
    /// GPX 1.1 waypoints. Only notes with coordinates are included.
    Gpx,
    /// RFC 4180 comma-separated values with a header row and one row per note.
    Csv,
}

impl ExportFormat {
    /// The media type an exported file is served with.
    #[must_use]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::GeoJson => "application/geo+json",
            Self::Gpx => "application/gpx+xml",
            Self::Csv => "text/csv; charset=utf-8",
        }
    }

    /// The file name extension without a dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::GeoJson => "geojson",
            Self::Gpx => "gpx",
            Self::Csv => "csv",
        }
    }

    /// The suggested name of an exported file, such as "fieldlog-notes.gpx".
    #[must_use]
    pub fn file_name(self) -> String {
        format!("{EXPORT_FILE_STEM}.{}", self.extension())
    }
}

/// Export stored entries in the given format, in the order given.
#[must_use]
pub fn export_entries(entries: &[Entry], format: ExportFormat) -> String {
    let ids: Vec<String> = entries.iter().map(|entry| entry.id.to_string()).collect();
    let notes: Vec<ExportedNote<'_>> = entries
        .iter()
        .zip(&ids)
        .map(|(entry, id)| ExportedNote {
            id,
            title: &entry.title,
            note: entry.note.as_deref(),
            observed_at: entry.observed_at,
            created_at: entry.created_at,
            location: entry.location,
            tags: &entry.tags,
            photo_count: entry.photos.len(),
            has_audio: entry.audio.is_some(),
        })
        .collect();
    export_notes(&notes, format)
}

/// Export notes in the given format, in the order given.
#[must_use]
pub fn export_notes(notes: &[ExportedNote<'_>], format: ExportFormat) -> String {
    match format {
        ExportFormat::GeoJson => geojson(notes),
        ExportFormat::Gpx => gpx(notes),
        ExportFormat::Csv => csv(notes),
    }
}

fn geojson(notes: &[ExportedNote<'_>]) -> String {
    let features: Vec<Value> = notes
        .iter()
        .map(|note| {
            json!({
                "type": "Feature",
                "id": note.id,
                // GeoJSON positions are longitude first.
                "geometry": note.location.map(|location| json!({
                    "type": "Point",
                    "coordinates": [location.longitude, location.latitude],
                })),
                "properties": {
                    "title": note.title,
                    "note": note.note,
                    "observed_at": note.observed_at.to_string(),
                    "created_at": note.created_at.to_string(),
                    "tags": note.tags,
                    "photos": note.photo_count,
                    "audio": note.has_audio,
                },
            })
        })
        .collect();
    json!({"type": "FeatureCollection", "features": features}).to_string()
}

fn gpx(notes: &[ExportedNote<'_>]) -> String {
    let mut out = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<gpx version=\"1.1\" creator=\"Fieldlog\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n",
    ));
    for note in notes {
        let Some(location) = note.location else { continue };
        // Writing to a String can't fail.
        let _ = write!(
            out,
            "  <wpt lat=\"{}\" lon=\"{}\">\n    <time>{}</time>\n    <name>{}</name>\n",
            location.latitude,
            location.longitude,
            note.observed_at,
            xml_text(note.title),
        );
        if let Some(text) = note.note {
            let _ = writeln!(out, "    <desc>{}</desc>", xml_text(text));
        }
        if !note.tags.is_empty() {
            let _ = writeln!(out, "    <type>{}</type>", xml_text(&note.tags.join(", ")));
        }
        out.push_str("  </wpt>\n");
    }
    out.push_str("</gpx>\n");
    out
}

fn csv(notes: &[ExportedNote<'_>]) -> String {
    let mut out = CSV_HEADER.join(",");
    out.push_str("\r\n");
    for note in notes {
        let latitude = note.location.map(|location| location.latitude.to_string());
        let longitude = note.location.map(|location| location.longitude.to_string());
        let tags = note.tags.join(", ");
        // Only the columns holding the user's text can start a formula.
        // The others are written by the export, and a negative coordinate has to stay a number.
        let row = [
            csv_field(note.id),
            Cow::Owned(note.observed_at.to_string()),
            Cow::Owned(note.created_at.to_string()),
            csv_text(note.title),
            csv_text(note.note.unwrap_or_default()),
            Cow::Owned(latitude.unwrap_or_default()),
            Cow::Owned(longitude.unwrap_or_default()),
            csv_text(&tags),
            Cow::Owned(note.photo_count.to_string()),
            Cow::Owned(note.has_audio.to_string()),
        ];
        out.push_str(&row.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Quotes the user's text for a CSV field.
/// Text a spreadsheet would run as a formula gets a leading `'`, which makes the cell plain text.
fn csv_text(text: &str) -> Cow<'_, str> {
    if text.starts_with(CSV_FORMULA_PREFIXES) {
        Cow::Owned(csv_field(&format!("'{text}")).into_owned())
    } else {
        csv_field(text)
    }
}

/// Quotes a CSV field that holds a comma, quote, or line break, doubling its quotes.
fn csv_field(field: &str) -> Cow<'_, str> {
    if field.contains([',', '"', '\r', '\n']) {
        Cow::Owned(format!("\"{}\"", field.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(field)
    }
}

/// Escapes text for an XML element and drops characters XML 1.0 can't hold.
fn xml_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(character),
            control if control.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0190d4c0-0000-7000-8000-000000000001";

    fn note<'a>(
        title: &'a str,
        note: Option<&'a str>,
        location: Option<EntryLocation>,
        tags: &'a [String],
    ) -> ExportedNote<'a> {
        ExportedNote {
            id: ID,
            title,
            note,
            observed_at: "2026-10-04T09:15:00Z".parse().unwrap(),
            created_at: "2026-10-04T10:00:00Z".parse().unwrap(),
            location,
            tags,
            photo_count: 2,
            has_audio: note.is_some(),
        }
    }

    const HELSINKI: EntryLocation = EntryLocation {
        latitude: 60.17,
        longitude: 24.94,
    };

    #[test]
    fn geojson_is_a_feature_collection_with_longitude_first() {
        let tags = vec!["birds".to_owned()];
        let notes = [
            note("Heron", Some("At dawn"), Some(HELSINKI), &tags),
            note("Moss", None, None, &[]),
        ];
        let value: Value = serde_json::from_str(&export_notes(&notes, ExportFormat::GeoJson)).unwrap();
        assert_eq!(value["type"], "FeatureCollection");
        let features = value["features"].as_array().unwrap();
        assert_eq!(features.len(), 2);
        assert_eq!(features[0]["type"], "Feature");
        assert_eq!(features[0]["id"], ID);
        assert_eq!(
            features[0]["geometry"],
            json!({"type": "Point", "coordinates": [24.94, 60.17]})
        );
        assert_eq!(features[0]["properties"]["title"], "Heron");
        assert_eq!(features[0]["properties"]["observed_at"], "2026-10-04T09:15:00Z");
        assert_eq!(features[0]["properties"]["tags"], json!(["birds"]));
        assert_eq!(features[0]["properties"]["photos"], 2);
        assert_eq!(features[0]["properties"]["audio"], true);
        assert_eq!(features[1]["properties"]["audio"], false);
        assert_eq!(features[1]["geometry"], Value::Null);
        assert_eq!(features[1]["properties"]["note"], Value::Null);
    }

    #[test]
    fn gpx_lists_located_notes_as_escaped_waypoints() {
        let tags = vec!["birds".to_owned(), "lake".to_owned()];
        let notes = [
            note(
                "Heron & <egret>",
                Some("Line one\nline two\u{7}"),
                Some(HELSINKI),
                &tags,
            ),
            note("Unlocated", None, None, &[]),
        ];
        let gpx = export_notes(&notes, ExportFormat::Gpx);
        assert!(gpx.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\""));
        assert!(gpx.contains("xmlns=\"http://www.topografix.com/GPX/1/1\""));
        assert_eq!(gpx.matches("<wpt ").count(), 1);
        assert!(gpx.contains("<wpt lat=\"60.17\" lon=\"24.94\">"));
        assert!(gpx.contains("<time>2026-10-04T09:15:00Z</time>"));
        assert!(gpx.contains("<name>Heron &amp; &lt;egret&gt;</name>"));
        assert!(gpx.contains("<desc>Line one\nline two</desc>"));
        assert!(gpx.contains("<type>birds, lake</type>"));
        assert!(!gpx.contains("Unlocated"));
        assert!(gpx.ends_with("</gpx>\n"));
    }

    #[test]
    fn csv_quotes_fields_with_separators_quotes_or_line_breaks() {
        let tags = vec!["birds".to_owned(), "lake".to_owned()];
        let notes = [
            note("Heron, grey", Some("Said \"hello\"\nthen left"), Some(HELSINKI), &tags),
            note("Moss", None, None, &[]),
        ];
        let csv = export_notes(&notes, ExportFormat::Csv);
        let expected = format!(
            "id,observed_at,created_at,title,note,latitude,longitude,tags,photos,audio\r\n\
             {ID},2026-10-04T09:15:00Z,2026-10-04T10:00:00Z,\"Heron, grey\",\"Said \"\"hello\"\"\nthen left\",60.17,24.94,\"birds, lake\",2,true\r\n\
             {ID},2026-10-04T09:15:00Z,2026-10-04T10:00:00Z,Moss,,,,,2,false\r\n"
        );
        assert_eq!(csv, expected);
    }

    #[test]
    fn csv_text_a_spreadsheet_would_run_as_a_formula_is_prefixed() {
        let tags = vec!["@home".to_owned()];
        let south = EntryLocation {
            latitude: -33.9,
            longitude: -18.4,
        };
        let notes = [
            note(
                "=HYPERLINK(\"https://example.org\",\"x\")",
                Some("+1"),
                Some(south),
                &tags,
            ),
            note("-2", Some("\tcmd"), None, &[]),
            note("a=b", Some("\rc"), None, &[]),
        ];
        let csv = export_notes(&notes, ExportFormat::Csv);
        let stamps = "2026-10-04T09:15:00Z,2026-10-04T10:00:00Z";
        let expected = format!(
            "id,observed_at,created_at,title,note,latitude,longitude,tags,photos,audio\r\n\
             {ID},{stamps},\"'=HYPERLINK(\"\"https://example.org\"\",\"\"x\"\")\",'+1,-33.9,-18.4,'@home,2,true\r\n\
             {ID},{stamps},'-2,'\tcmd,,,,2,true\r\n\
             {ID},{stamps},a=b,\"'\rc\",,,,2,true\r\n"
        );
        assert_eq!(csv, expected);
    }

    #[test]
    fn formats_parse_from_their_query_names_and_name_their_files() {
        for (name, format) in [
            ("geojson", ExportFormat::GeoJson),
            ("gpx", ExportFormat::Gpx),
            ("csv", ExportFormat::Csv),
        ] {
            assert_eq!(serde_json::from_value::<ExportFormat>(json!(name)).unwrap(), format);
            assert_eq!(format.file_name(), format!("fieldlog-notes.{name}"));
        }
        assert_eq!(ExportFormat::Csv.media_type(), "text/csv; charset=utf-8");
    }

    #[test]
    fn stored_entries_export_with_their_photo_count_and_audio() {
        let entry: Entry = serde_json::from_value(json!({
            "id": ID,
            "revision": 3,
            "title": "Heron",
            "note": "At dawn",
            "observed_at": "2026-10-04T09:15:00Z",
            "created_at": "2026-10-04T10:00:00Z",
            "location": {"latitude": 60.17, "longitude": 24.94},
            "photos": [
                {"id": "0190d4c0-0000-7000-8000-000000000002", "byte_size": 10},
                {"id": "0190d4c0-0000-7000-8000-000000000003", "byte_size": 20},
                {"id": "0190d4c0-0000-7000-8000-000000000004", "byte_size": 30}
            ],
            "audio": {"id": "0190d4c0-0000-7000-8000-000000000005", "byte_size": 40, "duration_ms": 2000},
            "tags": ["birds"]
        }))
        .unwrap();
        let bare = Entry {
            title: "Moss".to_owned(),
            note: None,
            location: None,
            photos: Vec::new(),
            audio: None,
            tags: Vec::new(),
            ..entry
        };
        let expected = format!(
            "id,observed_at,created_at,title,note,latitude,longitude,tags,photos,audio\r\n\
             {ID},2026-10-04T09:15:00Z,2026-10-04T10:00:00Z,Heron,At dawn,60.17,24.94,birds,3,true\r\n\
             {ID},2026-10-04T09:15:00Z,2026-10-04T10:00:00Z,Moss,,,,,0,false\r\n"
        );
        assert_eq!(export_entries(&[entry, bare], ExportFormat::Csv), expected);
    }
}
