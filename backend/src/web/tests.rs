//! Check the web notebook's location fields and the anonymous development notebook's media routes.

#[cfg(feature = "local-dev")]
use std::sync::Arc;
#[cfg(feature = "local-dev")]
use std::time::Duration;

#[cfg(feature = "local-dev")]
use api_types::NewEntry;
#[cfg(feature = "local-dev")]
use axum::body::{Body, to_bytes};
#[cfg(feature = "local-dev")]
use axum::http::{Request, StatusCode, header};
#[cfg(feature = "local-dev")]
use sha2::{Digest as _, Sha256};
#[cfg(feature = "local-dev")]
use sqlx::PgPool;
#[cfg(feature = "local-dev")]
use tower::ServiceExt as _;

use super::parse_web_location;
#[cfg(feature = "local-dev")]
use super::router;
#[cfg(feature = "local-dev")]
use crate::auth::DEV_ACCOUNT_ID;
#[cfg(feature = "local-dev")]
use crate::db::{self, AddedAudio, AddedMedia, AddedPhoto, StoredObject};
#[cfg(feature = "local-dev")]
use crate::photo_store::{ObjectKind, PhotoStore};

#[test]
fn a_location_needs_neither_or_both_coordinates() {
    assert!(parse_web_location(" ", "").is_none());
    let location = parse_web_location(" 60.17 ", "24.94").unwrap();
    assert!((location.latitude - 60.17).abs() < f64::EPSILON);
    assert!((location.longitude - 24.94).abs() < f64::EPSILON);
    let half = parse_web_location("60.17", " ").unwrap();
    assert!(half.longitude.is_nan());
    assert!(parse_web_location("", "24.94").unwrap().latitude.is_nan());
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn the_development_notebook_serves_stored_photos_and_clips() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(dir.path().to_path_buf()).unwrap());
    db::ensure_account(&pool, DEV_ACCOUNT_ID).await.unwrap();
    let store = |kind, bytes: &[u8]| {
        let object = StoredObject {
            object_key: PhotoStore::new_object_key(kind),
            byte_size: i32::try_from(bytes.len()).unwrap(),
            sha256: Sha256::digest(bytes).into(),
        };
        let photos = Arc::clone(&photos);
        let bytes = bytes.to_vec();
        async move {
            photos.put(&object.object_key, &bytes).await.unwrap();
            object
        }
    };
    let photo = store(ObjectKind::Photo, b"stored photo bytes").await;
    let clip = store(ObjectKind::Audio, b"stored clip bytes").await;
    let media = AddedMedia {
        photos: vec![AddedPhoto { stored: &photo }],
        audio: Some(AddedAudio {
            stored: &clip,
            duration_ms: 1000,
        }),
    };
    let entry = db::insert_entry(&pool, DEV_ACCOUNT_ID, &NewEntry::new("Media".into(), None), &media)
        .await
        .unwrap()
        .entry;
    let app = router(pool.clone(), photos, Duration::from_secs(5), true);
    let fetch = |path: String| {
        let app = app.clone();
        async move {
            let request = Request::get(path)
                .header(header::HOST, "localhost")
                .body(Body::empty())
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            to_bytes(response.into_body(), 1024).await.unwrap()
        }
    };
    let photo_id = entry.photos.first().unwrap().id;
    let audio_id = entry.audio.unwrap().id;
    assert_eq!(
        fetch(format!("/notes/{}/photos/{photo_id}", entry.id)).await,
        b"stored photo bytes".as_slice()
    );
    assert_eq!(
        fetch(format!("/notes/{}/audio/{audio_id}", entry.id)).await,
        b"stored clip bytes".as_slice()
    );
    db::delete_entry(&pool, DEV_ACCOUNT_ID, entry.id, None).await.unwrap();
}
