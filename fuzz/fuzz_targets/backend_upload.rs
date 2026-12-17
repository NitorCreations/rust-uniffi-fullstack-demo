//! Fuzzes multipart receipt of entry writes and browser note forms.
//!
//! Whatever the body holds, a received upload must stay within the part limits
//! that later validation and storage rely on.
#![no_main]

use std::sync::LazyLock;

use api_types::{AUDIO_MAX_BYTES, ENTRY_METADATA_MAX_BYTES, MAX_PHOTOS_PER_ENTRY, PHOTO_MAX_BYTES};
use axum::body::Body;
use axum::extract::Request;
use axum::http::header;
use backend::fuzzing::{receive_entry_upload, receive_web_note_upload};
use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime builds")
});

const CONTENT_TYPE: &str = "multipart/form-data; boundary=fuzz";

fuzz_target!(|data: &[u8]| {
    RUNTIME.block_on(async {
        if let Ok(upload) = receive_entry_upload(request(data)).await {
            assert!(upload.metadata_bytes <= ENTRY_METADATA_MAX_BYTES);
            assert!(upload.photo_bytes.len() <= MAX_PHOTOS_PER_ENTRY);
            assert!(upload.photo_bytes.iter().all(|bytes| *bytes <= PHOTO_MAX_BYTES));
            assert!(upload.audio_bytes.is_none_or(|bytes| bytes <= AUDIO_MAX_BYTES));
        }
        if let Ok(upload) = receive_web_note_upload(request(data)).await {
            assert!(upload.photo_bytes.len() <= MAX_PHOTOS_PER_ENTRY);
            assert!(upload.photo_bytes.iter().all(|bytes| *bytes <= PHOTO_MAX_BYTES));
        }
    });
});

fn request(body: &[u8]) -> Request {
    Request::builder()
        .header(header::CONTENT_TYPE, CONTENT_TYPE)
        .body(Body::from(body.to_vec()))
        .expect("a static request builds")
}
