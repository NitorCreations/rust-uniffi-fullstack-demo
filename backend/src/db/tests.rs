//! Check the database module's write errors, identity lock, deletion queue, and change token expiry.

use std::time::Duration;

use jiff::SignedDuration;
use proptest::prelude::*;

use super::*;
use crate::photo_store::{ObjectKind, PhotoStore};

proptest! {
    #[test]
    fn page_cursors_decode_to_the_same_position(
        owner: u128,
        id: u128,
        // Every time that a timestamp can hold.
        micros in -377_705_023_201_000_000..=253_402_207_200_999_999_i64,
    ) {
        let (owner, id) = (Uuid::from_u128(owner), Uuid::from_u128(id));
        let created_at = jiff::Timestamp::from_microsecond(micros).unwrap();
        let cursor = encode_cursor(owner, created_at, id);
        prop_assert_eq!(decode_cursor(&cursor, owner), Some((Timestamp::from(created_at), id)));
        prop_assert_eq!(decode_cursor(&cursor, Uuid::from_u128(!owner.as_u128())), None);
    }

    #[test]
    fn malformed_page_cursors_are_refused(text: String, micros: i64, id in "[0-9a-f-]{0,35}") {
        let owner = Uuid::from_u128(1);
        prop_assert_eq!(decode_cursor(&text, owner), None);
        prop_assert_eq!(decode_cursor(&format!("{owner}:{text}"), owner), None);
        // A UUID without hyphens has 32 digits, which is also a valid spelling.
        prop_assume!(Uuid::parse_str(&id).is_err());
        prop_assert_eq!(decode_cursor(&format!("{owner}:{micros}:{id}"), owner), None);
    }
}

#[test]
fn change_tokens_expire_after_exactly_30_days() {
    assert!(!outlived_retention(SignedDuration::ZERO));
    assert!(!outlived_retention(SignedDuration::from_hours(720)));
    assert!(outlived_retention(
        SignedDuration::from_hours(720).saturating_add(SignedDuration::from_nanos(1))
    ));
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn writes_for_an_account_that_is_gone_are_unauthorized() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let missing = Uuid::now_v7();
    let result = insert_entry(
        &pool,
        missing,
        &NewEntry::new("Orphan".into(), None),
        &AddedMedia::default(),
    )
    .await;
    assert!(
        matches!(result, Err(ApiError::Unauthorized { token_present: true })),
        "{result:?}"
    );
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn provisioning_waits_for_another_holder_of_the_identity_lock() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://lock.example.test";
    let subject = Uuid::now_v7().to_string();
    let mut holder = pool.begin().await.unwrap();
    lock_identity(&mut holder, issuer, &subject).await.unwrap();
    let provisioning = tokio::spawn({
        let pool = pool.clone();
        let subject = subject.clone();
        async move { account_for_identity(&pool, issuer, &subject).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!provisioning.is_finished());
    holder.commit().await.unwrap();
    let account = provisioning.await.unwrap().unwrap().unwrap();
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn the_deletion_queue_reschedules_forgets_and_abandons_only_reservations() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let queued = |key: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar!("SELECT count(*) FROM photo_deletions WHERE object_key = $1", key)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };

    let unreserved = PhotoStore::new_object_key(ObjectKind::Photo);
    assert!(!abandon_upload(&pool, &unreserved).await.unwrap());
    assert_eq!(queued(unreserved).await, Some(0));

    let reserved = PhotoStore::new_object_key(ObjectKind::Photo);
    reserve_upload(&pool, &reserved).await.unwrap();
    assert!(abandon_upload(&pool, &reserved).await.unwrap());
    assert!(!abandon_upload(&pool, &reserved).await.unwrap());
    assert_eq!(queued(reserved.clone()).await, Some(1));

    reschedule_photo_deletion(&pool, &reserved, 60).await.unwrap();
    let delay = sqlx::query_scalar!(
        r#"SELECT extract(epoch FROM next_attempt - now())::float8 AS "seconds!" FROM photo_deletions WHERE object_key = $1"#,
        reserved
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((50.0..=60.0).contains(&delay), "{delay}");

    forget_photo_deletion(&pool, &reserved).await.unwrap();
    assert_eq!(queued(reserved).await, Some(0));
}
