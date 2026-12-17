//! Check that searching narrows owner-scoped pages before they are cut, so later pages continue the search,
//! and that a page ending with the last entry offers no continuation.

use super::*;

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn search_pages_continue_through_matches_only() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    let other = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    ensure_account(&pool, other).await.unwrap();
    // 54 titles and one note mention lichen in varying case, and five notes do not.
    sqlx::query!(
        "INSERT INTO entries (id, owner_id, title, note, created_at)
         SELECT uuidv7(), $1,
                CASE WHEN n <= 54 THEN 'Lichen ' || n WHEN n = 55 THEN 'Rock' ELSE 'Moss ' || n END,
                CASE WHEN n = 55 THEN 'grey LICHEN on granite' END,
                now() - make_interval(secs => n)
         FROM generate_series(1, 60) AS n",
        owner,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO entries (id, owner_id, title) VALUES (uuidv7(), $1, 'Lichen elsewhere')",
        other
    )
    .execute(&pool)
    .await
    .unwrap();

    let search = EntryPageQuery {
        q: Some("lichen".to_owned()),
        ..EntryPageQuery::default()
    };
    let first = entry_page(&pool, owner, &search).await.unwrap();
    assert_eq!(first.entries.len(), usize::from(api_types::ENTRY_PAGE_SIZE));
    assert_eq!(first.entries.first().unwrap().title, "Lichen 1");
    let cursor = first.next_cursor.clone().unwrap();
    let second = entry_page(
        &pool,
        owner,
        &EntryPageQuery {
            cursor: Some(cursor),
            ..search.clone()
        },
    )
    .await
    .unwrap();
    let titles: Vec<_> = second.entries.iter().map(|entry| entry.title.as_str()).collect();
    assert_eq!(titles, ["Lichen 51", "Lichen 52", "Lichen 53", "Lichen 54", "Rock"]);
    assert_eq!(second.next_cursor, None);

    let everything = entry_page(&pool, owner, &EntryPageQuery::default()).await.unwrap();
    assert_eq!(everything.entries.len(), usize::from(api_types::ENTRY_PAGE_SIZE));
    assert!(everything.entries.iter().all(|entry| entry.photos.is_empty()));
}

#[tokio::test]
#[ignore = "requires disposable Postgres initialized from backend/schema.sql"]
async fn a_page_that_ends_with_the_last_entry_has_no_continuation() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let owner = Uuid::now_v7();
    ensure_account(&pool, owner).await.unwrap();
    for title in ["One", "Two", "Three"] {
        insert_entry(&pool, owner, &NewEntry::new(title.into(), None), &AddedMedia::default())
            .await
            .unwrap();
    }
    let page = |limit| EntryPageQuery {
        limit: Some(limit),
        ..EntryPageQuery::default()
    };
    let exact = entry_page(&pool, owner, &page(3)).await.unwrap();
    assert_eq!(exact.entries.len(), 3);
    assert_eq!(exact.next_cursor, None);
    let shorter = entry_page(&pool, owner, &page(2)).await.unwrap();
    assert_eq!(shorter.entries.len(), 2);
    assert!(shorter.next_cursor.is_some());
    sqlx::query!("DELETE FROM accounts WHERE id = $1", owner)
        .execute(&pool)
        .await
        .unwrap();
}
