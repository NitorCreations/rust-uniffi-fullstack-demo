//! Fuzzes decoding of the JSON the mobile core reads back: its offline journal, its entry cache,
//! and the change listing a server returns.
//!
//! Whatever decodes must encode and decode again to the same value, or a restart would change queued work.
#![no_main]

use fieldlog_core::fuzzing::{change_listing_round_trips, entry_cache_round_trips, journal_round_trips};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    assert!(journal_round_trips(data));
    assert!(entry_cache_round_trips(data));
    assert!(change_listing_round_trips(data));
});
