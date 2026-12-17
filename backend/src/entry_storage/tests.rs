//! Check which note writes wake the object deletion worker.
#![cfg(feature = "local-dev")]

use std::sync::Arc;
use std::time::Duration;

use api_types::{NewEntry, UpdateEntry};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use super::{EntryMedia, NoteStorage, write_create, write_update};
use crate::db::{self, UpdateOutcome};
use crate::photo_store::PhotoStore;

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn only_edits_that_drop_media_wake_the_deletion_worker() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(dir.path().to_path_buf()).unwrap());
    let notify = Arc::new(Notify::new());
    let storage = || NoteStorage {
        pool: &pool,
        photos: &photos,
        photo_delete_notify: &notify,
    };
    let owner = Uuid::now_v7();
    db::ensure_account(&pool, owner).await.unwrap();
    let entry = write_create(
        storage(),
        owner,
        &NewEntry::new("Note".into(), None),
        &EntryMedia::default(),
    )
    .await
    .unwrap();
    let edit = |title: &str| UpdateEntry {
        title: title.to_owned(),
        note: None,
        location: None,
        tags: Vec::new(),
        request_id: None,
        keep_photo_ids: None,
        keep_audio: None,
        observed_at: None,
    };
    let changes = [
        (edit("Text only"), false),
        (
            UpdateEntry {
                keep_photo_ids: Some(Vec::new()),
                ..edit("Photos dropped")
            },
            true,
        ),
        (
            UpdateEntry {
                keep_audio: Some(false),
                ..edit("Clip dropped")
            },
            true,
        ),
    ];
    for (revision, (update, wakes)) in (1..).zip(changes) {
        let outcome = write_update(
            storage(),
            owner,
            entry.id,
            Some(revision),
            &update,
            &EntryMedia::default(),
        )
        .await
        .unwrap();
        assert!(matches!(outcome, UpdateOutcome::Updated { replayed: false, .. }));
        let woken = tokio::time::timeout(Duration::from_millis(50), notify.notified())
            .await
            .is_ok();
        assert_eq!(woken, wakes, "{}", update.title);
    }
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}
