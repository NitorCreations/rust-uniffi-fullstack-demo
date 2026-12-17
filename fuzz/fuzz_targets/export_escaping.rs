//! Fuzzes note export in every format.
//!
//! Whatever a note holds, the CSV must keep one record per note,
//! with the title intact apart from the `'` that keeps a spreadsheet from running it as a formula,
//! the GeoJSON must stay valid JSON with the title intact,
//! and the GPX must hold only characters XML 1.0 allows, with no markup coming from note text.
#![no_main]

use api_types::{EntryLocation, ExportFormat, ExportedNote, export_notes};
use arbitrary::Arbitrary;
use jiff::Timestamp;
use libfuzzer_sys::fuzz_target;

/// The free-form parts of a note that an export has to escape.
#[derive(Arbitrary, Debug)]
struct FuzzNote {
    title: String,
    note: Option<String>,
    tags: Vec<String>,
    located: bool,
}

const ID: &str = "0190d4c0-0000-7000-8000-000000000001";
const CSV_COLUMNS: usize = 10;
const CSV_TITLE_COLUMN: usize = 3;

fuzz_target!(|notes: Vec<FuzzNote>| {
    let exported: Vec<ExportedNote<'_>> = notes
        .iter()
        .map(|note| ExportedNote {
            id: ID,
            title: &note.title,
            note: note.note.as_deref(),
            observed_at: Timestamp::UNIX_EPOCH,
            created_at: Timestamp::UNIX_EPOCH,
            location: note.located.then_some(EntryLocation {
                latitude: 60.17,
                longitude: 24.94,
            }),
            tags: &note.tags,
            photo_count: 1,
            has_audio: false,
        })
        .collect();

    let records = parse_csv(&export_notes(&exported, ExportFormat::Csv));
    assert_eq!(records.len(), notes.len() + 1);
    for (record, note) in records.iter().skip(1).zip(&notes) {
        assert_eq!(record.len(), CSV_COLUMNS);
        let title = &record[CSV_TITLE_COLUMN];
        if note.title.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            assert_eq!(title.strip_prefix('\''), Some(note.title.as_str()));
        } else {
            assert_eq!(title, &note.title);
        }
    }

    let geojson: serde_json::Value =
        serde_json::from_str(&export_notes(&exported, ExportFormat::GeoJson)).expect("GeoJSON is valid JSON");
    let features = geojson["features"].as_array().expect("features is an array");
    assert_eq!(features.len(), notes.len());
    for (feature, note) in features.iter().zip(&notes) {
        assert_eq!(feature["properties"]["title"].as_str(), Some(note.title.as_str()));
    }

    let gpx = export_notes(&exported, ExportFormat::Gpx);
    assert!(gpx.chars().all(is_xml_char), "GPX holds a character XML 1.0 forbids");
    let waypoints = notes.iter().filter(|note| note.located).count();
    assert_eq!(gpx.matches("<wpt ").count(), waypoints);
    assert_eq!(gpx.matches("</wpt>").count(), waypoints);
    assert_eq!(gpx.matches("<name>").count(), waypoints);
});

/// Whether XML 1.0 allows the character in a document.
fn is_xml_char(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

/// Split RFC 4180 text into records of unquoted fields.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => {
                characters.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => record.push(std::mem::take(&mut field)),
            '\r' if !quoted && characters.peek() == Some(&'\n') => {
                characters.next();
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            other => field.push(other),
        }
    }
    records
}
