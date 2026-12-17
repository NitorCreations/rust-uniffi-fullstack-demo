//! End-to-end test: the mobile core's `FieldlogClient` against the backend and Postgres.
//!
//! Run `./test.sh --e2e` from the workspace root to test the Compose backend.
//! Without `FIELDLOG_TEST_BASE_URL`, the round trip starts its own server using `DATABASE_URL`.
//! The database must already be initialized from `backend/schema.sql`.
//! These journeys use the same anonymous development account (`AUTH_DEV_ANONYMOUS=true`).
//! Run one journey at a time to keep their independent writes within that account's admission limit.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers may panic")]

use std::env;
use std::sync::Arc;

use api_types::{PHOTO_MAX_BYTES, PHOTO_MAX_DIMENSION};
use backend::telemetry::Telemetry;
use backend::{AppState, AuthConfig, Authenticator, DEV_ACCOUNT_ID, PhotoStore, RouterConfig, build_router, db};
use fieldlog_core::{
    ConflictResolution, EntryAudioEdit, EntryDraft, EntryLocation, EntryPhotoEdit, FieldlogClient, FieldlogError,
    LogEntry, OfflineStore, PendingSave, SyncEngine, SyncRunStatus, SyncTrigger, new_entry_id, validate_title,
};
use oxiarc_jpeg::{InputColor, encode_to_vec};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

static DEVELOPMENT_JOURNEY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn add_list_delete_roundtrip() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let client = FieldlogClient::new(&test_base_url().await).unwrap();

    let created = client
        .add_entry("  Fieldlog E2E test entry  ".into(), None)
        .await
        .unwrap();
    let entries = client.list_entries().await;
    // Delete the temporary entry before asserting so a list failure doesn't leave it behind.
    client.delete_entry(&created.id).await.unwrap();

    assert_eq!(created.title, "Fieldlog E2E test entry", "core trims before sending");
    assert_eq!(created.location, None);
    assert_eq!(Uuid::parse_str(&created.id).unwrap().get_version_num(), 7);
    assert_eq!(
        entries.unwrap().iter().find(|entry| entry.id == created.id),
        Some(&created)
    );
    let entries = client.list_entries().await.unwrap();
    assert!(!entries.iter().any(|entry| entry.id == created.id));

    let err = client.delete_entry(&created.id).await.unwrap_err();
    assert!(matches!(err, FieldlogError::Server { status: 404, .. }), "{err:?}");
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn save_with_location_deduplicates_by_request_id() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let client = FieldlogClient::new(&test_base_url().await).unwrap();
    let request_id = Uuid::now_v7().to_string();
    let location = || EntryLocation {
        latitude: 60.125,
        longitude: 24.9375,
    };
    let draft = || EntryDraft {
        observed_at: Some(std::time::UNIX_EPOCH),
        title: "Fieldlog E2E test entry with location".into(),
        note: Some("Coordinates attached".into()),
        location: Some(location()),
        tags: vec!["birds".into(), "lake".into()],
    };
    let original = EntryDraft {
        title: "  Fieldlog E2E test entry with location  ".into(),
        note: Some("  Coordinates attached  ".into()),
        tags: vec![" Birds ".into(), "LAKE".into(), "birds".into()],
        ..draft()
    };
    let (created, replayed) = tokio::join!(
        client.save_entry(original, &request_id),
        client.save_entry(draft(), &request_id),
    );
    let mut conflicting = Vec::new();
    for changed in [
        EntryDraft {
            title: "Different title".into(),
            ..draft()
        },
        EntryDraft { note: None, ..draft() },
        EntryDraft {
            tags: vec!["lake".into()],
            ..draft()
        },
        EntryDraft {
            observed_at: None,
            ..draft()
        },
        EntryDraft {
            location: Some(EntryLocation {
                longitude: 25.0,
                ..location()
            }),
            ..draft()
        },
        EntryDraft {
            location: None,
            ..draft()
        },
    ] {
        conflicting.push(client.save_entry(changed, &request_id).await);
    }
    let entries = client.list_entries().await;
    let created = created.unwrap();
    client.delete_entry(&created.id).await.unwrap();

    assert_ne!(created.id, request_id, "the server assigns entry IDs");
    assert_eq!(created.revision, 1);
    assert_eq!(created.title, "Fieldlog E2E test entry with location");
    assert_eq!(created.note.as_deref(), Some("Coordinates attached"));
    assert_eq!(created.location, Some(location()));
    assert_eq!(created.tags, ["birds", "lake"]);
    assert_eq!(created.observed_at, Some(std::time::UNIX_EPOCH));
    assert_ne!(created.observed_at, Some(created.created_at));
    assert_eq!(
        replayed.unwrap(),
        created,
        "retry returns the original entry and timestamp"
    );
    for result in conflicting {
        let err = result.unwrap_err();
        assert!(matches!(err, FieldlogError::Server { status: 409, .. }), "{err:?}");
    }
    let entries = entries.unwrap();
    let mut matching = entries.iter().filter(|entry| entry.id == created.id);
    assert_eq!(matching.next(), Some(&created));
    assert!(matching.next().is_none());
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn update_keeps_replaces_and_removes_location() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let client = FieldlogClient::new(&test_base_url().await).unwrap();
    let location = EntryLocation {
        latitude: 60.125,
        longitude: 24.9375,
    };
    let replacement = EntryLocation {
        latitude: 61.5,
        longitude: 25.25,
    };
    let created = client
        .save_entry(
            EntryDraft {
                observed_at: None,
                title: "Original".into(),
                note: Some("Original note".into()),
                location: Some(location),
                tags: Vec::new(),
            },
            &new_entry_id(),
        )
        .await
        .unwrap();
    let id = created.id.clone();
    let draft = |location| EntryDraft {
        observed_at: None,
        title: "Edited".into(),
        note: None,
        location,
        tags: Vec::new(),
    };
    let kept = client.update_entry(&id, draft(Some(location)), Some(1)).await;
    let replaced = client.update_entry(&id, draft(Some(replacement)), Some(2)).await;
    let stale = client.update_entry(&id, draft(Some(location)), Some(2)).await;
    let removed = client.update_entry(&id, draft(None), None).await;
    let entries = client.list_entries().await;
    client.delete_entry(&id).await.unwrap();
    let missing = client.update_entry(&id, draft(None), None).await.unwrap_err();

    let edited = LogEntry {
        title: "Edited".into(),
        note: None,
        revision: 2,
        ..created
    };
    assert_eq!(kept.unwrap(), edited);
    assert_eq!(
        replaced.unwrap(),
        LogEntry {
            location: Some(replacement),
            revision: 3,
            ..edited.clone()
        }
    );
    let stale = stale.unwrap_err();
    assert!(matches!(stale, FieldlogError::Conflict { .. }), "{stale:?}");
    let removed = removed.unwrap();
    assert_eq!(
        removed,
        LogEntry {
            location: None,
            revision: 4,
            ..edited
        }
    );
    assert_eq!(entries.unwrap().iter().find(|entry| entry.id == id), Some(&removed));
    assert!(
        matches!(missing, FieldlogError::Server { status: 404, .. }),
        "{missing:?}"
    );
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
#[expect(
    clippy::too_many_lines,
    reason = "one note goes through create, retry, reorder, replay, and removal of its photos"
)]
async fn photo_round_trips_through_the_mobile_client() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let client = FieldlogClient::new(&test_base_url().await).unwrap();
    let request_id = new_entry_id();
    let draft = EntryDraft {
        observed_at: None,
        title: "Fieldlog E2E photo".into(),
        note: None,
        location: Some(EntryLocation {
            latitude: 60.125,
            longitude: 24.9375,
        }),
        tags: Vec::new(),
    };
    let large_jpeg = large_jpeg();
    let blue = include_bytes!("fixtures/photos/blue-progressive.jpg").to_vec();
    let created = client
        .save_entry_with_media(draft.clone(), &request_id, vec![large_jpeg.clone(), blue.clone()], None)
        .await
        .unwrap();
    let id = created.id.clone();
    let retry = client
        .save_entry_with_media(draft.clone(), &request_id, vec![large_jpeg.clone(), blue.clone()], None)
        .await;
    let [large, small] = created.photos.as_slice() else {
        panic!("expected two photos, got {:?}", created.photos);
    };
    let photos = (
        client.entry_photo(&id, &large.id).await,
        client.entry_photo(&id, &small.id).await,
    );
    let kept = client.update_entry(&id, draft.clone(), Some(1)).await;
    // Keep the second photo first and add another after it.
    let reordered = client
        .update_entry_with_media(
            &id,
            draft.clone(),
            EntryPhotoEdit::Change {
                keep_photo_ids: vec![small.id.clone()],
                add: vec![large_jpeg.clone()],
            },
            EntryAudioEdit::Keep,
            Some(2),
        )
        .await
        .unwrap();
    let dropped_photo = client.entry_photo(&id, &large.id).await;
    let added_photo = client.entry_photo(&id, &reordered.photos[1].id).await;
    let edit_key = new_entry_id();
    let remove_all = || EntryPhotoEdit::Change {
        keep_photo_ids: Vec::new(),
        add: Vec::new(),
    };
    let removed = client
        .update_entry_with_request(
            &id,
            draft.clone(),
            remove_all(),
            EntryAudioEdit::Keep,
            Some(3),
            &edit_key,
        )
        .await;
    let confirmed = client
        .update_entry_with_request(
            &id,
            draft.clone(),
            remove_all(),
            EntryAudioEdit::Keep,
            Some(3),
            &edit_key,
        )
        .await
        .unwrap();
    assert_eq!(confirmed.revision, 4);
    let replayed_create = client
        .save_entry_with_media(draft, &request_id, vec![large_jpeg.clone(), blue.clone()], None)
        .await
        .unwrap();
    assert_eq!(replayed_create, confirmed);
    let missing_photo = client.entry_photo(&id, &small.id).await;
    client.delete_entry(&id).await.unwrap();

    assert_eq!(retry.unwrap(), created);
    assert_eq!(photos.0.unwrap(), large_jpeg);
    assert_eq!(photos.1.unwrap(), blue);
    assert_eq!(
        kept.unwrap(),
        LogEntry {
            revision: 2,
            ..created.clone()
        }
    );
    assert_eq!(reordered.revision, 3);
    assert_eq!(reordered.photos.len(), 2);
    assert_eq!(reordered.photos[0], *small);
    assert!(matches!(dropped_photo, Err(FieldlogError::Server { status: 404, .. })));
    assert_eq!(added_photo.unwrap(), large_jpeg);
    assert_eq!(
        removed.unwrap(),
        LogEntry {
            revision: 4,
            photos: Vec::new(),
            ..created.clone()
        }
    );
    assert!(matches!(missing_photo, Err(FieldlogError::Server { status: 404, .. })));
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn audio_clip_round_trips_through_the_mobile_client_and_offline_queue() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let base_url = test_base_url().await;
    let client = FieldlogClient::new(&base_url).unwrap();
    let clip = include_bytes!("../../crates/api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
    let draft = EntryDraft {
        observed_at: None,
        title: "Fieldlog E2E audio".into(),
        note: None,
        location: None,
        tags: Vec::new(),
    };
    let created = client
        .save_entry_with_media(draft.clone(), &new_entry_id(), Vec::new(), Some(clip.clone()))
        .await
        .unwrap();
    let id = created.id.clone();
    let first = created.audio.clone().unwrap();
    let downloaded = client.entry_audio(&id, &first.id).await;
    let kept = client.update_entry(&id, draft.clone(), Some(1)).await.unwrap();

    // A queued edit replaces the clip from its sidecar, and a later one removes it.
    let dir = tempfile::TempDir::new().unwrap();
    let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
    let engine = SyncEngine::new(Arc::clone(&client), Arc::clone(&store));
    store
        .enqueue(PendingSave {
            request_id: new_entry_id(),
            entry_id: Some(id.clone()),
            draft: draft.clone(),
            photo: EntryPhotoEdit::Keep,
            audio: EntryAudioEdit::Replace { clip: clip.clone() },
            base_revision: Some(2),
            is_delete: false,
        })
        .unwrap();
    let replaced = engine.drain(SyncTrigger::Manual).await;
    let second = replaced.synced_entries.first().and_then(|entry| entry.audio.clone());
    let removed = client
        .update_entry_with_media(&id, draft, EntryPhotoEdit::Keep, EntryAudioEdit::Remove, Some(3))
        .await
        .unwrap();
    let gone = client.entry_audio(&id, &second.as_ref().unwrap().id).await;
    client.delete_entry(&id).await.unwrap();

    assert_eq!(first.duration_ms, 2_067);
    assert_eq!(downloaded.unwrap(), clip);
    assert_eq!(kept.audio, Some(first.clone()));
    assert_eq!(replaced.status, SyncRunStatus::Completed, "{:?}", replaced.failure);
    assert_ne!(second.map(|audio| audio.id), Some(first.id));
    assert_eq!(removed.audio, None);
    assert!(matches!(gone, Err(FieldlogError::Server { status: 404, .. })));
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn sync_engine_streams_queued_photo_create_and_edit_round_trips() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let base_url = test_base_url().await;
    let client = FieldlogClient::new(&base_url).unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
    let engine = SyncEngine::new(Arc::clone(&client), Arc::clone(&store));

    let first_photo = large_jpeg();
    let second_photo = include_bytes!("fixtures/photos/blue-progressive.jpg").to_vec();
    let draft = EntryDraft {
        observed_at: None,
        title: "Streamed offline photo".into(),
        note: Some("Created via SyncEngine".into()),
        location: None,
        tags: Vec::new(),
    };
    store
        .enqueue(PendingSave {
            request_id: new_entry_id(),
            entry_id: None,
            draft: draft.clone(),
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![first_photo.clone()],
            },
            base_revision: None,
            is_delete: false,
            audio: EntryAudioEdit::Keep,
        })
        .unwrap();

    let created = engine.drain(SyncTrigger::Manual).await;
    assert_eq!(created.status, SyncRunStatus::Completed);
    assert!(created.failure.is_none(), "{created:?}");
    assert_eq!(created.synced_entries.len(), 1);
    let entry = created.synced_entries[0].clone();
    assert_eq!(entry.photos.len(), 1);
    assert_eq!(
        client.entry_photo(&entry.id, &entry.photos[0].id).await.unwrap(),
        first_photo
    );

    store
        .enqueue(PendingSave {
            request_id: new_entry_id(),
            entry_id: Some(entry.id.clone()),
            draft: EntryDraft {
                title: "Streamed edited photo".into(),
                ..draft
            },
            photo: EntryPhotoEdit::Change {
                keep_photo_ids: Vec::new(),
                add: vec![second_photo.clone()],
            },
            base_revision: Some(entry.revision),
            is_delete: false,
            audio: EntryAudioEdit::Keep,
        })
        .unwrap();

    let updated = engine.drain(SyncTrigger::Manual).await;
    assert_eq!(updated.status, SyncRunStatus::Completed);
    assert!(updated.failure.is_none(), "{updated:?}");
    assert_eq!(updated.synced_entries.len(), 1);
    assert_eq!(updated.photo_changed_entry_ids, vec![entry.id.clone()]);
    let edited = &updated.synced_entries[0];
    assert_eq!(
        client.entry_photo(&edited.id, &edited.photos[0].id).await.unwrap(),
        second_photo
    );

    client.delete_entry(&entry.id).await.unwrap();
}

#[tokio::test]
#[ignore = "needs a running backend or Postgres, see module docs"]
async fn queued_deletes_apply_only_to_the_revision_they_saw() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let base_url = test_base_url().await;
    let client = FieldlogClient::new(&base_url).unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let store = OfflineStore::new(dir.path().to_str().unwrap(), &base_url).unwrap();
    let engine = SyncEngine::new(Arc::clone(&client), Arc::clone(&store));
    let draft = EntryDraft {
        observed_at: None,
        title: "Queued delete".into(),
        note: None,
        location: None,
        tags: Vec::new(),
    };
    let created = client.save_entry(draft.clone(), &new_entry_id()).await.unwrap();
    let edited = client
        .update_entry(
            &created.id,
            EntryDraft {
                title: "Changed elsewhere".into(),
                ..draft
            },
            Some(created.revision),
        )
        .await
        .unwrap();

    store.enqueue_delete(&created.id, Some(created.revision)).unwrap();
    let stale = engine.drain(SyncTrigger::Manual).await;
    assert_eq!(stale.deleted_entry_ids, Vec::<String>::new());
    assert_eq!(stale.conflicts.len(), 1);
    assert!(
        client
            .list_entries()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == created.id)
    );
    engine
        .resolve_conflict(
            stale.conflicts[0].request_id.clone(),
            ConflictResolution::KeepServer,
            None,
            None,
        )
        .unwrap();

    store.enqueue_delete(&created.id, Some(edited.revision)).unwrap();
    let deleted = engine.drain(SyncTrigger::Manual).await;
    assert!(deleted.failure.is_none(), "{deleted:?}");
    assert_eq!(deleted.deleted_entry_ids, vec![created.id.clone()]);
    assert!(
        !client
            .list_entries()
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == created.id)
    );

    // Deleting a note that is already gone counts as done.
    store.enqueue_delete(&created.id, Some(edited.revision)).unwrap();
    let again = engine.drain(SyncTrigger::Manual).await;
    assert!(again.failure.is_none(), "{again:?}");
    assert_eq!(again.pending, Some(Vec::new()));
}

#[tokio::test]
#[ignore = "needs a running development backend or Postgres, see module docs"]
async fn web_notebook_shows_edits_saved_by_the_mobile_client() {
    let _journey = DEVELOPMENT_JOURNEY.lock().await;
    let base_url = test_base_url().await;
    let mobile = FieldlogClient::new(&base_url).unwrap();
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let marker = Uuid::now_v7();
    let title = format!("Mobile notebook {marker}");
    let before = format!("Before edit {marker}");
    let after = format!("After edit {marker}");
    let draft = |note: &str| EntryDraft {
        observed_at: None,
        title: title.clone(),
        note: Some(note.into()),
        location: None,
        tags: Vec::new(),
    };
    let id = mobile.save_entry(draft(&before), &new_entry_id()).await.unwrap().id;

    let before_page = web_page(&browser, &format!("{base_url}/notes/{id}")).await;
    let update = mobile.update_entry(&id, draft(&after), Some(1)).await;
    let after_page = web_page(&browser, &format!("{base_url}/notes/{id}")).await;
    let list_page = web_page(&browser, &format!("{base_url}/notes")).await;
    mobile.delete_entry(&id).await.unwrap();

    assert!(before_page.unwrap().contains(&before));
    assert_eq!(update.unwrap().note.as_deref(), Some(after.as_str()));
    let after_page = after_page.unwrap();
    assert!(after_page.contains(&after));
    assert!(!after_page.contains(&before));
    let list_page = list_page.unwrap();
    assert!(list_page.contains(&format!("href=\"/notes/{id}\"")));
    assert!(list_page.contains(&after));
}

#[tokio::test]
async fn validation_happens_in_core_before_network() {
    // Port 9 (discard) is never served, so reaching the network would fail with `Network`.
    let client = FieldlogClient::new("http://127.0.0.1:9").unwrap();
    let err = client.add_entry("   ".into(), None).await.unwrap_err();
    assert!(matches!(err, FieldlogError::InvalidInput { .. }), "{err:?}");
    assert_eq!(validate_title("   ".into()).as_deref(), Some("title must not be empty"));
    assert_eq!(validate_title("ok".into()), None);
}

fn large_jpeg() -> Vec<u8> {
    let height = 1152;
    let pixel_bytes = usize::from(PHOTO_MAX_DIMENSION)
        .saturating_mul(usize::from(height))
        .saturating_mul(3);
    // Deterministic noise puts the raw JPEG above 2 MiB while staying within the photo limit.
    let mut random = 0x5317_c0de_u32;
    let pixels: Vec<_> = std::iter::repeat_with(|| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random.to_le_bytes()
    })
    .flatten()
    .take(pixel_bytes)
    .collect();
    let jpeg = encode_to_vec(&pixels, PHOTO_MAX_DIMENSION, height, InputColor::Rgb, 90).unwrap();
    assert!(
        (2_097_153..=PHOTO_MAX_BYTES).contains(&jpeg.len()),
        "JPEG was {} bytes",
        jpeg.len()
    );
    jpeg
}

async fn web_page(browser: &reqwest::Client, url: &str) -> Result<String, reqwest::Error> {
    browser.get(url).send().await?.error_for_status()?.text().await
}

async fn test_base_url() -> String {
    match env::var_os("FIELDLOG_TEST_BASE_URL") {
        Some(base_url) => base_url.into_string().expect("FIELDLOG_TEST_BASE_URL must be Unicode"),
        None => spawn_server().await,
    }
}

async fn spawn_server() -> String {
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new().connect(&database_url).await.unwrap();
    db::ensure_account(&pool, DEV_ACCOUNT_ID).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let telemetry = Arc::new(Telemetry::new().unwrap());
    let auth = AuthConfig {
        oidc: None,
        dev_anonymous: true,
    };
    let photo_dir = env::temp_dir().join(format!("fieldlog-client-e2e-photos-{}", Uuid::now_v7()));
    let photos = Arc::new(PhotoStore::local_dir(photo_dir).unwrap());
    let state = AppState::new(pool, Arc::new(Authenticator::new(auth).unwrap()), photos);
    let config = RouterConfig {
        docs_enabled: true,
        ..RouterConfig::default()
    };
    let app = build_router(state, telemetry, &config, None);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{address}")
}
