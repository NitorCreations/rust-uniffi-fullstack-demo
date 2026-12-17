//! Fuzzes decoding and validation of entry write metadata, the JSON part of every create and update.
//!
//! Normalizing accepted metadata must be idempotent, and the normalized value must survive a JSON round trip,
//! because the mobile core queues exactly what it validated and the backend validates it again.
#![no_main]

use api_types::{NewEntry, UpdateEntry};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(entry) = serde_json::from_slice::<NewEntry>(data)
        && let Ok(normalized) = entry.normalized()
    {
        assert_eq!(normalized.clone().normalized().as_ref(), Ok(&normalized));
        let json = serde_json::to_vec(&normalized).expect("normalized metadata serializes");
        let decoded: NewEntry = serde_json::from_slice(&json).expect("serialized metadata decodes");
        assert_eq!(decoded, normalized);
    }
    if let Ok(entry) = serde_json::from_slice::<UpdateEntry>(data)
        && let Ok(normalized) = entry.normalized()
    {
        assert_eq!(normalized.clone().normalized().as_ref(), Ok(&normalized));
        let json = serde_json::to_vec(&normalized).expect("normalized metadata serializes");
        let decoded: UpdateEntry = serde_json::from_slice(&json).expect("serialized metadata decodes");
        assert_eq!(decoded, normalized);
    }
});
