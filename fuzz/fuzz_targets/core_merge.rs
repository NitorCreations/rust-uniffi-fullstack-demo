//! Fuzzes the merge of cached notes with newly saved and removed ones.
//!
//! The merged list holds each note once, none of the removed ones, every saved one that was not removed,
//! and every cached one that was neither saved again nor removed.
#![no_main]

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use arbitrary::Arbitrary;
use fieldlog_core::{LogEntry, merge_entries};
use libfuzzer_sys::fuzz_target;

/// A note reduced to what the merge reads: its identity, its revision, and its place in time.
#[derive(Arbitrary, Debug)]
struct FuzzEntry {
    id: u8,
    revision: u8,
    created_seconds: u16,
    observed_seconds: Option<u16>,
}

fuzz_target!(|input: (Vec<FuzzEntry>, Vec<FuzzEntry>, Vec<u8>)| {
    let (cached, saved, removed) = input;
    // The cache never holds a note twice.
    let mut cached_ids = HashSet::new();
    let cached: Vec<LogEntry> = cached
        .iter()
        .filter(|entry| cached_ids.insert(entry.id))
        .map(entry)
        .collect();
    let saved: Vec<LogEntry> = saved.iter().map(entry).collect();
    let removed: Vec<String> = removed.iter().map(ToString::to_string).collect();

    let merged = merge_entries(cached.clone(), saved.clone(), removed.clone());

    let merged_ids: HashSet<&str> = merged.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(merged_ids.len(), merged.len(), "a note appears twice");
    assert!(removed.iter().all(|id| !merged_ids.contains(id.as_str())));
    for entry in saved.iter().chain(&cached) {
        assert_eq!(merged_ids.contains(entry.id.as_str()), !removed.contains(&entry.id));
    }
    for saved_entry in saved.iter().rev() {
        if let Some(kept) = merged.iter().find(|entry| entry.id == saved_entry.id) {
            let newest = saved.iter().rev().find(|entry| entry.id == saved_entry.id);
            assert_eq!(Some(kept), newest, "an older copy of a saved note won");
        }
    }
});

fn entry(fuzzed: &FuzzEntry) -> LogEntry {
    let time = |seconds: u16| SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(seconds));
    LogEntry {
        id: fuzzed.id.to_string(),
        revision: u64::from(fuzzed.revision),
        title: String::new(),
        note: None,
        created_at: time(fuzzed.created_seconds),
        location: None,
        photos: Vec::new(),
        observed_at: fuzzed.observed_seconds.map(time),
        tags: Vec::new(),
        audio: None,
    }
}
