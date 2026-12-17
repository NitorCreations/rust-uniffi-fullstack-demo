//! Check cross-client accounting at the byte boundary without storing participant data.

use sqlx::AssertSqlSafe;
use sqlx::postgres::PgPoolOptions;

use super::*;
use crate::photo_store::{ObjectKind, PhotoStore};

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn web_and_native_share_text_and_photo_quota() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    let targets = fill_quota(&pool, owner).await;
    let id = *targets.last().unwrap();
    let edit = UpdateEntry {
        title: "é".into(),
        note: None,
        location: None,
        tags: Vec::new(),
        request_id: Some(Uuid::now_v7()),
        keep_photo_ids: None,
        keep_audio: None,
        observed_at: None,
    };
    assert!(matches!(
        update_entry(&pool, owner, id, Some(1), &edit, &AddedMedia::default()).await,
        Err(ApiError::AccountQuota)
    ));
    assert_eq!(get_entry(&pool, owner, id).await.unwrap().unwrap().revision, 1);
    let edit = UpdateEntry {
        keep_photo_ids: Some(Vec::new()),
        ..edit
    };
    let replacement = StoredObject {
        object_key: PhotoStore::new_object_key(ObjectKind::Photo),
        byte_size: 1,
        sha256: Sha256::digest([1_u8]).into(),
    };
    assert!(matches!(
        update_entry(
            &pool,
            owner,
            id,
            Some(1),
            &edit,
            &AddedMedia {
                photos: vec![AddedPhoto { stored: &replacement }],
                audio: None,
            },
        )
        .await
        .unwrap(),
        UpdateOutcome::Updated { replayed: false, .. }
    ));
    let text_edit = UpdateEntry {
        note: Some("more text".into()),
        request_id: None,
        keep_photo_ids: None,
        ..edit
    };
    assert!(matches!(
        update_entry(&pool, owner, id, Some(2), &text_edit, &AddedMedia::default())
            .await
            .unwrap(),
        UpdateOutcome::Updated { replayed: false, .. }
    ));
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn audio_clips_count_against_the_same_quota() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    let id = *fill_quota(&pool, owner).await.last().unwrap();
    // Even a one-byte clip no longer fits.
    let clip = StoredObject {
        object_key: PhotoStore::new_object_key(ObjectKind::Audio),
        byte_size: 1,
        sha256: Sha256::digest([2_u8]).into(),
    };
    let with_clip = AddedMedia {
        photos: Vec::new(),
        audio: Some(AddedAudio {
            stored: &clip,
            duration_ms: 1000,
        }),
    };
    let same_text = UpdateEntry {
        title: "x".into(),
        note: None,
        location: None,
        tags: Vec::new(),
        request_id: None,
        keep_photo_ids: None,
        keep_audio: None,
        observed_at: None,
    };
    assert!(matches!(
        update_entry(&pool, owner, id, Some(1), &same_text, &with_clip).await,
        Err(ApiError::AccountQuota)
    ));
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn deleted_notes_hold_their_quota_until_they_are_purged() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    for id in fill_quota(&pool, owner).await {
        assert!(matches!(
            delete_entry(&pool, owner, id, None).await.unwrap(),
            DeleteOutcome::Deleted
        ));
    }
    // The deleted notes can be restored and their photos are still stored, so they still fill the account.
    let entry = NewEntry::new("After delete".into(), None);
    assert!(matches!(
        insert_entry(&pool, owner, &entry, &AddedMedia::default()).await,
        Err(ApiError::AccountQuota)
    ));

    sqlx::query!(
        "UPDATE entries SET deleted_at = now() - make_interval(secs => $2::int) WHERE owner_id = $1",
        owner,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap() + 1
    )
    .execute(&pool)
    .await
    .unwrap();
    prune_receipts(&pool).await.unwrap();
    assert!(
        !insert_entry(&pool, owner, &entry, &AddedMedia::default())
            .await
            .unwrap()
            .replayed
    );
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn a_failing_cleanup_step_does_not_keep_deleted_notes_from_being_purged() {
    // One connection, so the search path set below applies to every statement of the cleanup.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("DATABASE_URL").unwrap())
        .await
        .unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    let id = insert_entry(
        &pool,
        owner,
        &NewEntry::new("Expired".into(), None),
        &AddedMedia::default(),
    )
    .await
    .unwrap()
    .entry
    .id;
    sqlx::query!(
        "UPDATE entries SET deleted_at = now() - make_interval(secs => $2::int) WHERE id = $1",
        id,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap() + 1
    )
    .execute(&pool)
    .await
    .unwrap();
    // A `web_login_attempts` table without its columns shadows the real one,
    // so the first cleanup statement fails for this connection only.
    let schema = format!("broken_{}", Uuid::now_v7().simple());
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"CREATE SCHEMA "{schema}";
           CREATE TABLE "{schema}".web_login_attempts (id int);
           SET search_path = "{schema}", public"#
    )))
    .execute(&pool)
    .await
    .unwrap();

    assert!(prune_receipts(&pool).await.is_err());
    let remaining = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM entries WHERE id = $1"#, id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);

    sqlx::raw_sql(AssertSqlSafe(format!(r#"DROP SCHEMA "{schema}" CASCADE"#)))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn an_account_may_hold_exactly_its_content_byte_limit() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    let id = *fill_quota(&pool, owner).await.last().unwrap();
    // Swapping one single-byte title for another keeps the account at exactly 33_554_432 bytes.
    let same_size = UpdateEntry {
        title: "y".into(),
        note: None,
        location: None,
        tags: Vec::new(),
        request_id: None,
        keep_photo_ids: None,
        keep_audio: None,
        observed_at: None,
    };
    assert!(matches!(
        update_entry(&pool, owner, id, Some(1), &same_size, &AddedMedia::default())
            .await
            .unwrap(),
        UpdateOutcome::Updated { replayed: false, .. }
    ));
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn an_account_may_hold_exactly_4096_mutation_receipts() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    let seed = insert_entry(
        &pool,
        owner,
        &NewEntry::new("Seed".into(), None),
        &AddedMedia::default(),
    )
    .await
    .unwrap()
    .entry
    .id;
    // Rows 2 through 4095, so the account holds 4094 receipts.
    sqlx::query!("INSERT INTO mutation_receipts (owner_id, request_id, entry_id, digest) SELECT $1, uuidv7(), $2, decode(repeat('00',32),'hex') FROM generate_series(2,$3::bigint)", owner, seed, 4095_i64).execute(&pool).await.unwrap();
    let create = |title: &str| NewEntry {
        request_id: Some(Uuid::now_v7()),
        ..NewEntry::new(title.into(), None)
    };
    insert_entry(&pool, owner, &create("Receipt 4095"), &AddedMedia::default())
        .await
        .unwrap();
    insert_entry(&pool, owner, &create("Receipt 4096"), &AddedMedia::default())
        .await
        .unwrap();
    assert!(matches!(
        insert_entry(&pool, owner, &create("Receipt 4097"), &AddedMedia::default()).await,
        Err(ApiError::AccountQuota)
    ));
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}

/// Fill the account's content quota exactly with synthetic photo rows on new entries, and return the entries.
async fn fill_quota(pool: &PgPool, owner: Uuid) -> Vec<Uuid> {
    // Precisely fill the quota with synthetic byte lengths over several maximum-size attachments.
    let content_limit = usize::try_from(api_types::ACCOUNT_CONTENT_BYTE_LIMIT).unwrap();
    let count = content_limit.div_ceil(api_types::PHOTO_MAX_BYTES);
    let targets = sqlx::query_scalar!(
        "INSERT INTO entries (id, owner_id, title) SELECT uuidv7(), $1, 'x' FROM generate_series(1, $2::bigint) RETURNING id",
        owner,
        i64::try_from(count).unwrap()
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut remaining = content_limit.checked_sub(count).unwrap();
    let digest = Sha256::digest(b"synthetic");
    for id in &targets {
        let size = remaining.min(api_types::PHOTO_MAX_BYTES);
        let key = PhotoStore::new_object_key(ObjectKind::Photo);
        sqlx::query!(
            "INSERT INTO entry_photos (id, entry_id, position, object_key, byte_size, sha256) VALUES (uuidv7(), $1, 0, $2, $3, $4)",
            id,
            key,
            i32::try_from(size).unwrap(),
            digest.as_slice(),
        )
        .execute(pool)
        .await
        .unwrap();
        remaining = remaining.checked_sub(size).unwrap();
    }
    assert_eq!(remaining, 0);
    targets
}
