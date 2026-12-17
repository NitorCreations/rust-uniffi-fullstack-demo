//! Database queries.
//!
//! Every entry query is scoped to the owning account,
//! so another account's entry looks the same as a missing one.
//! The workspace's `.sqlx` metadata enables compile-time checks for these queries.
//! See the backend README for regenerating it against `schema.sql`.

use crate::errors::ApiError;
use crate::web_auth::{SESSION_IDLE_SECONDS, SESSION_LIFETIME_SECONDS};
use api_types::{
    AudioError, Entry, EntryAudio, EntryChanges, EntryLocation, EntryPage, EntryPageQuery, EntryPhoto,
    MAX_PHOTOS_PER_ENTRY, NewEntry, UpdateEntry, ValidationError,
};
use jiff_sqlx::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

/// Marks the audio clip's hash in a mutation digest.
const MUTATION_AUDIO_TAG: &[u8] = b"audio";

#[cfg(test)]
mod page_tests;
#[cfg(test)]
mod quota_tests;
#[cfg(test)]
mod tests;

/// Validated object metadata stored in `entry_photos` or `entry_audio`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredObject {
    /// Opaque object-storage key, such as `photos/<uuid>.jpg` or `audio/<uuid>.m4a`.
    pub object_key: String,
    /// Exact byte length of the validated object.
    pub byte_size: i32,
    /// SHA-256 digest of the validated bytes.
    pub sha256: [u8; 32],
}

/// Stored photo or audio reference returned for owner-scoped downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRef {
    /// Opaque object-storage key, such as `photos/<uuid>.jpg` or `audio/<uuid>.m4a`.
    pub object_key: String,
    /// Expected SHA-256 digest of the stored bytes.
    pub sha256: Vec<u8>,
}

/// Result of creating an entry with optional replay deduplication.
#[derive(Debug, Clone, PartialEq)]
pub struct InsertOutcome {
    /// The created or replayed entry.
    pub entry: Entry,
    /// Whether an existing mutation receipt satisfied this request without writing new data.
    pub replayed: bool,
}

/// The account's entries that match a list query, read in one snapshot.
#[derive(Debug)]
pub struct MatchingEntries {
    /// The matching entries, newest first.
    pub entries: Vec<Entry>,
    /// The change token of the snapshot, for [`entry_changes`] to report later writes.
    pub since: String,
}

/// A decoded change listing token.
pub(crate) struct ChangeToken {
    /// The oldest transaction still running when the previous listing was read.
    xid: u64,
    /// When the previous listing was read, to refuse tokens older than the deletion retention.
    issued: jiff::Timestamp,
}

struct EntryRow {
    id: Uuid,
    revision: i64,
    title: String,
    note: Option<String>,
    created_at: Timestamp,
    observed_at: Timestamp,
    latitude: Option<f64>,
    longitude: Option<f64>,
    photo_ids: Vec<Uuid>,
    photo_sizes: Vec<i32>,
    audio_id: Option<Uuid>,
    audio_size: Option<i32>,
    audio_duration_ms: Option<i32>,
    tags: Vec<String>,
}

/// What a listing of an account's live entries is narrowed to. The default matches every entry.
#[derive(Default)]
struct EntryFilter<'a> {
    /// Trimmed text that the title or note must contain, or empty for none.
    search: &'a str,
    /// Only entries observed at or after this time.
    observed_from: Option<Timestamp>,
    /// Only entries observed before this time.
    observed_to: Option<Timestamp>,
    /// Only entries with a photo when true, or without one when false.
    has_photo: Option<bool>,
    /// Only entries with a location when true, or without one when false.
    has_location: Option<bool>,
    /// Only entries carrying this tag, in its stored form.
    tag: Option<String>,
    /// Only entries sorted after the one created at this time, the last entry of the previous page.
    after_created_at: Option<Timestamp>,
    /// The ID of that last entry, which orders entries created at the same time.
    after_id: Option<Uuid>,
    /// Only entries written by this transaction ID or a later one.
    changed_since: Option<String>,
    /// The most entries to return, or `None` for all of them.
    limit: Option<i64>,
}

/// The outcome of one statement of the expired-data cleanup.
struct CleanupStep {
    /// What the statement removes, for the log.
    removes: &'static str,
    /// The statement's result.
    result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
}

/// One stored object of an entry, named by its ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaId {
    /// One of the entry's photos.
    Photo(Uuid),
    /// The entry's audio clip.
    Audio(Uuid),
}

/// Result of a conditional entry delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// The entry was deleted.
    Deleted,
    /// The account has no entry with this ID, or it is already deleted.
    NotFound,
    /// The entry exists but its revision differs from the expected one.
    Conflict {
        /// The entry's current revision.
        current: u64,
    },
}

/// Result of a conditional entry update.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateOutcome {
    /// The entry was replaced or satisfied by an identical replay.
    Updated {
        /// The updated or replayed entry.
        entry: Box<Entry>,
        /// Whether an existing mutation receipt satisfied this request without writing new data.
        replayed: bool,
    },
    /// The account has no entry with this ID.
    NotFound,
    /// The entry exists but its revision differs from the expected one.
    Conflict {
        /// The entry's current revision.
        current: u64,
    },
}

/// A validated photo uploaded for a write.
#[derive(Clone, Copy)]
pub(crate) struct AddedPhoto<'a> {
    /// Where the uploaded object is stored, with the digest its replay receipt covers.
    pub stored: &'a StoredObject,
}

/// A validated audio clip uploaded for a write.
#[derive(Clone, Copy)]
pub(crate) struct AddedAudio<'a> {
    /// Where the uploaded object is stored, with the digest its replay receipt covers.
    pub stored: &'a StoredObject,
    /// The clip's playing time in milliseconds.
    pub duration_ms: u32,
}

/// The photos and audio clip uploaded for one write.
#[derive(Clone, Default)]
pub(crate) struct AddedMedia<'a> {
    /// New photos, in display order after the kept ones.
    pub photos: Vec<AddedPhoto<'a>>,
    /// A new audio clip, replacing any existing one.
    pub audio: Option<AddedAudio<'a>>,
}

/// The SHA-256 digests of a write's new photos and audio clip, which its replay receipt covers.
#[derive(Clone, Default)]
pub(crate) struct MediaDigests {
    /// The digest of each new photo, in order.
    pub photos: Vec<[u8; 32]>,
    /// The digest of the new audio clip.
    pub audio: Option<[u8; 32]>,
}

/// The browser has an expiring cookie. A device may need its receipt after a long offline period.
#[derive(Clone, Copy)]
pub(crate) enum ReceiptKind {
    Browser,
    Device,
}

impl From<EntryRow> for Entry {
    fn from(row: EntryRow) -> Self {
        Self {
            id: row.id,
            revision: row.revision.unsigned_abs(),
            title: row.title,
            note: row.note,
            created_at: row.created_at.to_jiff(),
            observed_at: row.observed_at.to_jiff(),
            location: row
                .latitude
                .zip(row.longitude)
                .map(|(latitude, longitude)| EntryLocation { latitude, longitude }),
            photos: row
                .photo_ids
                .into_iter()
                .zip(row.photo_sizes)
                .map(|(id, size)| EntryPhoto {
                    id,
                    byte_size: size.unsigned_abs(),
                })
                .collect(),
            audio: row
                .audio_id
                .zip(row.audio_size)
                .zip(row.audio_duration_ms)
                .map(|((id, size), duration_ms)| EntryAudio {
                    id,
                    byte_size: size.unsigned_abs(),
                    duration_ms: duration_ms.unsigned_abs(),
                }),
            tags: row.tags,
        }
    }
}

impl<'a> EntryFilter<'a> {
    /// The search and filters of a list query, without its cursor and limit.
    fn from_query(query: &'a EntryPageQuery) -> Result<Self, ApiError> {
        let search = query.q.as_deref().map_or("", str::trim);
        if search.chars().count() > api_types::ENTRY_SEARCH_MAX_CHARS {
            return Err(ApiError::InvalidPage);
        }
        let tag = query
            .tag
            .as_deref()
            .map(api_types::normalize_tag)
            .transpose()
            .map_err(|_| ApiError::InvalidPage)?;
        Ok(Self {
            search,
            observed_from: query.observed_from.map(Timestamp::from),
            observed_to: query.observed_to.map(Timestamp::from),
            has_photo: query.has_photo,
            has_location: query.has_location,
            tag,
            ..Self::default()
        })
    }
}

impl AddedMedia<'_> {
    /// The digests the write's replay receipt covers, as recorded when each object was uploaded.
    pub(crate) fn digests(&self) -> MediaDigests {
        MediaDigests {
            photos: self.photos.iter().map(|photo| photo.stored.sha256).collect(),
            audio: self.audio.map(|audio| audio.stored.sha256),
        }
    }
}

/// Return the account linked to a verified identity, creating both on first sign-in.
///
/// Returns `None` for an identity whose account was deleted, so it is never provisioned again.
///
/// # Errors
/// Returns an error if a query fails.
pub async fn account_for_identity(pool: &PgPool, issuer: &str, subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
    if let Some(id) = find_identity(pool, issuer, subject).await? {
        return Ok(Some(id));
    }
    let mut transaction = pool.begin().await?;
    lock_identity(&mut transaction, issuer, subject).await?;
    let deleted = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM deleted_identities WHERE issuer = $1 AND subject = $2) AS "deleted!""#,
        issuer,
        subject,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if deleted {
        transaction.rollback().await?;
        return Ok(None);
    }
    let new_id = Uuid::now_v7();
    sqlx::query!("INSERT INTO accounts (id) VALUES ($1)", new_id)
        .execute(&mut *transaction)
        .await?;
    // The identity lock makes a concurrent first request for the same identity wait, then link nothing.
    let linked = sqlx::query_scalar!(
        "INSERT INTO account_identities (issuer, subject, account_id) VALUES ($1, $2, $3)
         ON CONFLICT (issuer, subject) DO NOTHING RETURNING account_id",
        issuer,
        subject,
        new_id,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if let Some(id) = linked {
        transaction.commit().await?;
        tracing::info!("created account for a new identity");
        return Ok(Some(id));
    }
    transaction.rollback().await?;
    find_identity(pool, issuer, subject).await
}

/// Delete the account linked to an identity with all its entries and photos,
/// and remember every identity of the account so none of them can create a new account.
///
/// Returns false for a tombstoned identity. Even a stale live link cannot authorize another deletion.
/// Clients recover a lost acknowledgement through their original receipt.
///
/// # Errors
/// Returns an error if a query fails. Nothing is deleted then.
pub(crate) async fn delete_account(
    pool: &PgPool,
    issuer: &str,
    subject: &str,
    receipt: &[u8],
    kind: ReceiptKind,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    lock_identity(&mut transaction, issuer, subject).await?;
    let deleted = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM deleted_identities WHERE issuer = $1 AND subject = $2) AS "deleted!""#,
        issuer,
        subject,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if deleted {
        transaction.rollback().await?;
        return Ok(false);
    }
    sqlx::query!(
        "INSERT INTO deleted_identities (issuer, subject)
         SELECT $1, $2
         UNION
         SELECT linked.issuer, linked.subject
         FROM account_identities requester
         JOIN account_identities linked ON linked.account_id = requester.account_id
         WHERE requester.issuer = $1 AND requester.subject = $2
         ON CONFLICT (issuer, subject) DO NOTHING",
        issuer,
        subject,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "INSERT INTO web_deletion_receipts (token_hash, issuer, subject, expires_at)
         VALUES ($1, $2, $3, CASE WHEN $4 THEN now() + interval '1 day' END)",
        receipt,
        issuer,
        subject,
        matches!(kind, ReceiptKind::Browser),
    )
    .execute(&mut *transaction)
    .await?;
    let deleted = sqlx::query_scalar!(
        "DELETE FROM accounts
         WHERE id = (SELECT account_id FROM account_identities WHERE issuer = $1 AND subject = $2)
         RETURNING id",
        issuer,
        subject,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    transaction.commit().await?;
    if deleted.is_some() {
        tracing::info!("deleted account");
    }
    Ok(true)
}

/// Return deletion completion status only for a committed, unexpired deletion receipt.
pub(crate) async fn deletion_status(pool: &PgPool, digest: &[u8]) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT false AS "pending!" FROM web_deletion_receipts
           WHERE token_hash = $1 AND (expires_at IS NULL OR expires_at > now())"#,
        digest,
    )
    .fetch_optional(pool)
    .await
}

/// Create an account with a fixed ID if it does not exist yet.
///
/// # Errors
/// Returns an error if the insert fails.
pub async fn ensure_account(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("INSERT INTO accounts (id) VALUES ($1) ON CONFLICT (id) DO NOTHING", id)
        .execute(pool)
        .await?;
    Ok(())
}

/// List the account's entries, newest first.
///
/// # Errors
/// Returns an error if the query fails.
pub async fn list_entries(pool: &PgPool, owner: Uuid) -> Result<Vec<Entry>, sqlx::Error> {
    let filter = EntryFilter {
        limit: Some(i64::from(api_types::ACCOUNT_ENTRY_LIMIT)),
        ..EntryFilter::default()
    };
    select_entries(pool, owner, &filter).await
}

/// List a single owner-scoped metadata page, narrowed by `filter` before pagination.
/// The continuation contains the immutable sort key, not a row reference,
/// so deleting the boundary row does not interrupt traversal.
///
/// # Errors
/// Rejects an invalid limit or continuation and returns database failures.
pub(crate) async fn entry_page(pool: &PgPool, owner: Uuid, query: &EntryPageQuery) -> Result<EntryPage, ApiError> {
    let limit = query.limit.unwrap_or(api_types::ENTRY_PAGE_SIZE);
    if !(1..=api_types::ENTRY_PAGE_SIZE).contains(&limit) {
        return Err(ApiError::InvalidPage);
    }
    let (after_created_at, after_id) = query
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, owner).ok_or(ApiError::InvalidPage))
        .transpose()?
        .unzip();
    let filter = EntryFilter {
        after_created_at,
        after_id,
        limit: Some(i64::from(limit).saturating_add(1)),
        ..EntryFilter::from_query(query)?
    };
    let mut entries = select_entries(pool, owner, &filter).await?;
    let more = entries.len() > usize::from(limit);
    entries.truncate(usize::from(limit));
    let next_cursor = entries
        .last()
        .filter(|_| more)
        .map(|last| encode_cursor(owner, last.created_at, last.id));
    Ok(EntryPage { entries, next_cursor })
}

/// Read every entry of the account that matches the query's search and filters, ignoring its cursor and limit,
/// with the change token of the same snapshot.
///
/// An account holds at most [`api_types::ACCOUNT_ENTRY_LIMIT`] entries, so the result stays small.
///
/// # Errors
/// Rejects over-long search text and returns database failures.
pub async fn matching_entries(pool: &PgPool, owner: Uuid, query: &EntryPageQuery) -> Result<MatchingEntries, ApiError> {
    let filter = EntryFilter::from_query(query)?;
    let mut transaction = begin_snapshot(pool).await?;
    let since = snapshot_token(&mut transaction).await?;
    let entries = select_entries(&mut *transaction, owner, &filter).await?;
    transaction.commit().await?;
    Ok(MatchingEntries { entries, since })
}

/// Read one of the account's entries and check whether it has a photo without fetching its bytes.
///
/// # Errors
/// Returns an error if the query fails.
pub async fn get_entry(pool: &PgPool, owner: Uuid, id: Uuid) -> Result<Option<Entry>, sqlx::Error> {
    find_entry(pool, owner, id).await
}

/// Insert the entry, its photos in order, its audio clip, and optional replay receipt atomically.
pub(crate) async fn insert_entry(
    pool: &PgPool,
    owner: Uuid,
    entry: &NewEntry,
    added: &AddedMedia<'_>,
) -> Result<InsertOutcome, ApiError> {
    let id = Uuid::now_v7();
    let mut transaction = pool.begin().await?;
    lock_quota(&mut transaction, owner).await?;
    if let Some(key) = entry.request_id {
        let digest = mutation_digest(&("create", entry), &added.digests())?;
        if let Some(replayed) = claim_mutation(&mut transaction, owner, key, id, &digest).await? {
            return Ok(InsertOutcome {
                entry: replayed,
                replayed: true,
            });
        }
    }
    let (latitude, longitude) = entry
        .location
        .map(|location| (location.latitude, location.longitude))
        .unzip();
    sqlx::query!(
        "INSERT INTO entries (id, owner_id, title, note, latitude, longitude, observed_at, tags)
         VALUES ($1, $2, $3, $4, $5, $6, coalesce($7, now()), $8)",
        id,
        owner,
        entry.title,
        entry.note,
        latitude,
        longitude,
        entry.observed_at.map(Timestamp::from) as Option<Timestamp>,
        &entry.tags,
    )
    .execute(&mut *transaction)
    .await
    .map_err(owner_write_error)?;
    insert_photos(&mut transaction, id, 0, &added.photos).await?;
    if let Some(audio) = &added.audio {
        insert_audio(&mut transaction, id, audio).await?;
    }
    let entry = read_entry(&mut transaction, owner, id).await?;
    check_quota(&mut transaction, owner).await?;
    transaction.commit().await?;
    Ok(InsertOutcome { entry, replayed: false })
}

/// Answer a retried create from its stored receipt, before the handler uploads any photo or clip.
///
/// Returns `None` when the request id has no live receipt.
/// The write then proceeds, and its transaction makes the authoritative receipt check.
///
/// # Errors
/// Returns [`ApiError::RequestIdConflict`] when the receipt belongs to a different create,
/// or a database error.
pub(crate) async fn find_replayed_create(
    pool: &PgPool,
    owner: Uuid,
    entry: &NewEntry,
    media: &MediaDigests,
) -> Result<Option<Entry>, ApiError> {
    let Some(key) = entry.request_id else {
        return Ok(None);
    };
    let digest = mutation_digest(&("create", entry), media)?;
    replayed_mutation(pool, owner, key, &digest).await
}

/// Answer a retried update from its stored receipt, before the handler uploads any photo or clip.
///
/// Returns `None` when the request id has no live receipt, as [`find_replayed_create`] does.
///
/// # Errors
/// Returns [`ApiError::RequestIdConflict`] when the receipt belongs to a different update,
/// or a database error.
pub(crate) async fn find_replayed_update(
    pool: &PgPool,
    owner: Uuid,
    id: Uuid,
    expected_revision: Option<u64>,
    entry: &UpdateEntry,
    media: &MediaDigests,
) -> Result<Option<Entry>, ApiError> {
    let Some(key) = entry.request_id else {
        return Ok(None);
    };
    let digest = mutation_digest(&("edit", id, expected_revision, entry), media)?;
    replayed_mutation(pool, owner, key, &digest).await
}

/// Remove expired, content-free receipts even when the owner stops using the service.
///
/// Every cleanup step runs even when an earlier one fails, so one broken table cannot hold back the others.
///
/// # Errors
/// Returns the first error after all steps have run.
pub(crate) async fn prune_receipts(pool: &PgPool) -> Result<(), sqlx::Error> {
    let steps = [
        CleanupStep {
            removes: "web login attempts",
            result: sqlx::query!("DELETE FROM web_login_attempts WHERE expires_at <= now()")
                .execute(pool)
                .await,
        },
        CleanupStep {
            removes: "web sessions",
            result: sqlx::query!(
                "DELETE FROM web_sessions WHERE last_seen <= now() - make_interval(secs => $1::int)
                 OR created_at <= now() - make_interval(secs => $2::int)",
                SESSION_IDLE_SECONDS,
                SESSION_LIFETIME_SECONDS,
            )
                .execute(pool)
                .await,
        },
        CleanupStep {
            removes: "web deletion receipts",
            result: sqlx::query!("DELETE FROM web_deletion_receipts WHERE expires_at <= now()")
                .execute(pool)
                .await,
        },
        CleanupStep {
            removes: "mutation receipts",
            result: sqlx::query!("DELETE FROM mutation_receipts WHERE uuid_extract_timestamp(request_id) <= statement_timestamp() - make_interval(secs => $1::int)", api_types::MUTATION_LIFETIME_SECONDS)
                .execute(pool)
                .await,
        },
        // Removing the row also removes its photo, which queues the stored object for deletion.
        CleanupStep {
            removes: "deleted entries",
            result: sqlx::query!(
                "DELETE FROM entries WHERE deleted_at <= now() - make_interval(secs => $1::int)",
                i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap_or(i32::MAX)
            )
            .execute(pool)
            .await,
        },
        CleanupStep {
            removes: "entry tombstones",
            result: sqlx::query!(
                "DELETE FROM entry_tombstones WHERE deleted_at <= now() - make_interval(days => $1::int)",
                i32::from(api_types::DELETION_RETENTION_DAYS)
            )
            .execute(pool)
            .await,
        },
    ];
    let mut first_error = None;
    for step in steps {
        if let Err(error) = step.result {
            let sqlstate = error.as_database_error().and_then(sqlx::error::DatabaseError::code);
            tracing::warn!(
                removes = step.removes,
                sqlstate = sqlstate.as_deref(),
                "cleanup step failed"
            );
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Replace an entry's draft without changing its ID or creation time, and increment its revision.
/// With an expected revision, only update if the entry still has that revision.
///
/// # Errors
/// Returns an error if a query fails.
pub(crate) async fn update_entry(
    pool: &PgPool,
    owner: Uuid,
    id: Uuid,
    expected_revision: Option<u64>,
    entry: &UpdateEntry,
    added: &AddedMedia<'_>,
) -> Result<UpdateOutcome, ApiError> {
    let (latitude, longitude) = entry
        .location
        .as_ref()
        .map(|location| (location.latitude, location.longitude))
        .unzip();
    let mut transaction = pool.begin().await?;
    lock_quota(&mut transaction, owner).await?;
    if let Some(key) = entry.request_id {
        let digest = mutation_digest(&("edit", id, expected_revision, entry), &added.digests())?;
        if let Some(current) = claim_mutation(&mut transaction, owner, key, id, &digest).await? {
            return Ok(UpdateOutcome::Updated {
                entry: Box::new(current),
                replayed: true,
            });
        }
    }
    // Revisions are positive, so an out-of-range expectation never matches.
    let expected_revision = expected_revision.map(|revision| i64::try_from(revision).unwrap_or(0));
    let updated = sqlx::query_scalar!(
        "UPDATE entries SET title = $3, note = $4, latitude = $5, longitude = $6, tags = $8,
                            observed_at = COALESCE($9, observed_at), revision = revision + 1, updated_at = now(), change_xid = pg_current_xact_id()
         WHERE id = $1 AND owner_id = $2 AND deleted_at IS NULL AND ($7::bigint IS NULL OR revision = $7)
         RETURNING id",
        id,
        owner,
        entry.title,
        entry.note,
        latitude,
        longitude,
        expected_revision,
        &entry.tags,
        entry.observed_at.map(Timestamp::from) as Option<Timestamp>,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if updated.is_none() {
        let current = sqlx::query_scalar!(
            "SELECT revision FROM entries WHERE id = $1 AND owner_id = $2 AND deleted_at IS NULL",
            id,
            owner
        )
        .fetch_optional(&mut *transaction)
        .await?;
        transaction.rollback().await?;
        return Ok(
            current.map_or(UpdateOutcome::NotFound, |revision| UpdateOutcome::Conflict {
                current: revision.unsigned_abs(),
            }),
        );
    }

    // Updating the parent first serializes photo edits with other PUTs and deletes.
    // These statements see the latest committed photos even if the parent update had to wait.
    let existing = sqlx::query_scalar!("SELECT id FROM entry_photos WHERE entry_id = $1 ORDER BY position", id)
        .fetch_all(&mut *transaction)
        .await?;
    let kept = entry.keep_photo_ids.clone().unwrap_or_else(|| existing.clone());
    if kept.iter().any(|photo| !existing.contains(photo)) {
        return Err(ApiError::InvalidPhoto(
            "keep_photo_ids names a photo the entry does not have",
        ));
    }
    if kept.len().saturating_add(added.photos.len()) > MAX_PHOTOS_PER_ENTRY {
        return Err(ApiError::Validation(ValidationError::InvalidPhotoList));
    }
    // Removed rows queue their objects for deletion through the entry_photos trigger.
    sqlx::query!(
        "DELETE FROM entry_photos WHERE entry_id = $1 AND NOT (id = ANY($2))",
        id,
        &kept
    )
    .execute(&mut *transaction)
    .await?;
    // The kept photos close ranks in the order the client listed them.
    sqlx::query!(
        "UPDATE entry_photos p SET position = (kept.ordinal - 1)::int2
         FROM unnest($2::uuid[]) WITH ORDINALITY AS kept(id, ordinal)
         WHERE p.entry_id = $1 AND p.id = kept.id",
        id,
        &kept,
    )
    .execute(&mut *transaction)
    .await?;
    insert_photos(&mut transaction, id, kept.len(), &added.photos).await?;
    // A new clip replaces the old one, and the entry_audio trigger queues the replaced object for deletion.
    if added.audio.is_some() || entry.keep_audio == Some(false) {
        sqlx::query!("DELETE FROM entry_audio WHERE entry_id = $1", id)
            .execute(&mut *transaction)
            .await?;
    }
    if let Some(audio) = &added.audio {
        insert_audio(&mut transaction, id, audio).await?;
    }
    let updated = read_entry(&mut transaction, owner, id).await?;
    check_quota(&mut transaction, owner).await?;
    transaction.commit().await?;
    Ok(UpdateOutcome::Updated {
        entry: Box::new(updated),
        replayed: false,
    })
}

/// Get the stored object reference of one of the account's entry photos or its audio clip.
///
/// Returns `None` if the entry, photo, or clip does not exist or belongs to another account.
///
/// # Errors
/// Returns an error if the query fails.
pub async fn get_entry_object_ref(
    pool: &PgPool,
    owner: Uuid,
    id: Uuid,
    media: MediaId,
) -> Result<Option<ObjectRef>, sqlx::Error> {
    match media {
        MediaId::Photo(photo) => {
            sqlx::query_as!(
                ObjectRef,
                "SELECT p.object_key, p.sha256 FROM entry_photos p JOIN entries e ON e.id = p.entry_id
                 WHERE p.id = $3 AND p.entry_id = $1 AND e.owner_id = $2 AND e.deleted_at IS NULL",
                id,
                owner,
                photo,
            )
            .fetch_optional(pool)
            .await
        }
        MediaId::Audio(audio) => {
            sqlx::query_as!(
                ObjectRef,
                "SELECT a.object_key, a.sha256 FROM entry_audio a JOIN entries e ON e.id = a.entry_id
                 WHERE a.id = $3 AND a.entry_id = $1 AND e.owner_id = $2 AND e.deleted_at IS NULL",
                id,
                owner,
                audio,
            )
            .fetch_optional(pool)
            .await
        }
    }
}

/// Lease one due queued photo object deletion by moving its next attempt `lease_seconds` ahead.
///
/// The lease commits immediately, so no transaction stays open during the object request,
/// and other workers skip the row until the lease runs out.
pub(crate) async fn lease_due_photo_deletion(pool: &PgPool, lease_seconds: i32) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "UPDATE photo_deletions SET next_attempt = now() + make_interval(secs => $1::int)
         WHERE object_key = (
             SELECT object_key FROM photo_deletions
             WHERE next_attempt <= now()
             ORDER BY next_attempt ASC, object_key ASC
             LIMIT 1
             FOR UPDATE SKIP LOCKED
         )
         RETURNING object_key",
        lease_seconds,
    )
    .fetch_optional(pool)
    .await
}

/// Retry a failed photo object deletion after `delay_seconds`.
pub(crate) async fn reschedule_photo_deletion(
    pool: &PgPool,
    object_key: &str,
    delay_seconds: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE photo_deletions SET next_attempt = now() + make_interval(secs => $2::int) WHERE object_key = $1",
        object_key,
        delay_seconds,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Reserve `object_key` before uploading a photo or audio object under it.
///
/// Storing the key in `entry_photos` or `entry_audio` releases the reservation in the same transaction.
pub(crate) async fn reserve_upload(pool: &PgPool, object_key: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("INSERT INTO pending_uploads (object_key) VALUES ($1)", object_key)
        .execute(pool)
        .await?;
    Ok(())
}

/// Move a still-reserved upload into the deletion queue.
///
/// Returns `false` when the reservation is gone because an entry stored the key or another cleanup took it.
/// If a write that stores the key is still in flight, this waits for it to finish.
pub(crate) async fn abandon_upload(pool: &PgPool, object_key: &str) -> Result<bool, sqlx::Error> {
    let queued = sqlx::query!(
        "WITH released AS (DELETE FROM pending_uploads WHERE object_key = $1 RETURNING object_key)
         INSERT INTO photo_deletions (object_key) SELECT object_key FROM released
         ON CONFLICT (object_key) DO NOTHING",
        object_key,
    )
    .execute(pool)
    .await?;
    Ok(queued.rows_affected() > 0)
}

/// Remove a completed photo object deletion from the durable queue.
pub(crate) async fn forget_photo_deletion(pool: &PgPool, object_key: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM photo_deletions WHERE object_key = $1", object_key)
        .execute(pool)
        .await?;
    Ok(())
}

/// Move expired upload reservations into the deletion queue and return how many moved.
///
/// A reservation outlives every request deadline, so an expired one belongs to a write that never committed.
pub(crate) async fn expire_upload_reservations(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let moved = sqlx::query!(
        "WITH expired AS (DELETE FROM pending_uploads WHERE expires_at <= now() RETURNING object_key)
         INSERT INTO photo_deletions (object_key) SELECT object_key FROM expired
         ON CONFLICT (object_key) DO NOTHING"
    )
    .execute(pool)
    .await?;
    Ok(moved.rows_affected())
}

/// Delete one of the account's entries and log the deletion for change listings.
///
/// With `expected_revision`, only that revision is deleted,
/// so a delete queued offline cannot remove a note someone changed since.
/// The entry stays restorable for [`api_types::DELETION_UNDO_SECONDS`] before maintenance removes it.
///
/// # Errors
/// Returns an error if the delete fails.
pub async fn delete_entry(
    pool: &PgPool,
    owner: Uuid,
    id: Uuid,
    expected_revision: Option<u64>,
) -> Result<DeleteOutcome, sqlx::Error> {
    let expected = expected_revision.map(|revision| i64::try_from(revision).unwrap_or(0));
    let result = sqlx::query!(
        "WITH deleted AS (
             UPDATE entries SET deleted_at = now(), change_xid = pg_current_xact_id()
             WHERE id = $1 AND owner_id = $2 AND deleted_at IS NULL AND ($3::bigint IS NULL OR revision = $3)
             RETURNING id, owner_id
         )
         INSERT INTO entry_tombstones (entry_id, owner_id) SELECT id, owner_id FROM deleted
         ON CONFLICT (entry_id) DO UPDATE SET deleted_at = now(), change_xid = pg_current_xact_id()",
        id,
        owner,
        expected,
    )
    .execute(pool)
    .await?;
    if result.rows_affected() > 0 {
        return Ok(DeleteOutcome::Deleted);
    }
    Ok(match get_entry(pool, owner, id).await? {
        Some(entry) => DeleteOutcome::Conflict {
            current: entry.revision,
        },
        None => DeleteOutcome::NotFound,
    })
}

/// The title of an entry the account deleted that it can still restore, or `None`.
///
/// # Errors
/// Returns an error if the query fails.
pub(crate) async fn restorable_title(pool: &PgPool, owner: Uuid, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT title FROM entries
         WHERE id = $1 AND owner_id = $2 AND deleted_at > now() - make_interval(secs => $3::int)",
        id,
        owner,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap_or(i32::MAX),
    )
    .fetch_optional(pool)
    .await
}

/// Bring back an entry the account deleted within the last [`api_types::DELETION_UNDO_SECONDS`].
///
/// The restored entry gets a new revision and leaves the deletion log,
/// so change listings report it as written again.
/// Returns `None` when the account has no such deleted entry or its undo window has passed.
///
/// # Errors
/// Returns [`ApiError::AccountQuota`] when the restored entry no longer fits the account, or a database error.
pub(crate) async fn restore_entry(pool: &PgPool, owner: Uuid, id: Uuid) -> Result<Option<Entry>, ApiError> {
    let mut transaction = pool.begin().await?;
    lock_quota(&mut transaction, owner).await?;
    let restored = sqlx::query_scalar!(
        "UPDATE entries SET deleted_at = NULL, revision = revision + 1, updated_at = now(), change_xid = pg_current_xact_id()
         WHERE id = $1 AND owner_id = $2 AND deleted_at > now() - make_interval(secs => $3::int)
         RETURNING id",
        id,
        owner,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap_or(i32::MAX),
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if restored.is_none() {
        transaction.rollback().await?;
        return Ok(None);
    }
    sqlx::query!("DELETE FROM entry_tombstones WHERE entry_id = $1", id)
        .execute(&mut *transaction)
        .await?;
    check_quota(&mut transaction, owner).await?;
    let entry = read_entry(&mut transaction, owner, id).await?;
    transaction.commit().await?;
    Ok(Some(entry))
}

/// List the account's entries written and deleted since a change token, or every entry without one.
///
/// The token holds the oldest transaction still running when the listing was read, and when it was issued.
/// Every write committed later has a transaction ID at least that old, so the next listing returns it.
/// The listing reads from one snapshot, so the entries, deletions, and the next token agree.
///
/// # Errors
/// Rejects a malformed token, refuses one older than the deletion retention, and returns database failures.
pub(crate) async fn entry_changes(pool: &PgPool, owner: Uuid, since: Option<&str>) -> Result<EntryChanges, ApiError> {
    let since = since.map(decode_change_token).transpose()?;
    let now = jiff::Timestamp::now();
    if let Some(token) = &since
        && outlived_retention(now.duration_since(token.issued))
    {
        return Err(ApiError::ChangesExpired);
    }
    let since_xid = since.map(|token| token.xid.to_string());
    let mut transaction = begin_snapshot(pool).await?;
    let next_since = snapshot_token(&mut transaction).await?;
    let filter = EntryFilter {
        changed_since: since_xid,
        ..EntryFilter::default()
    };
    let entries = select_entries(&mut *transaction, owner, &filter).await?;
    let deleted_ids = match &filter.changed_since {
        Some(xid) => {
            sqlx::query_scalar!(
                "SELECT entry_id FROM entry_tombstones WHERE owner_id = $1 AND change_xid >= $2::text::xid8 ORDER BY entry_id",
                owner,
                xid,
            )
            .fetch_all(&mut *transaction)
            .await?
        }
        None => Vec::new(),
    };
    transaction.commit().await?;
    Ok(EntryChanges {
        entries,
        deleted_ids,
        next_since,
    })
}

/// Read the account's live entries that pass `filter`, newest first.
async fn select_entries(
    executor: impl PgExecutor<'_>,
    owner: Uuid,
    filter: &EntryFilter<'_>,
) -> Result<Vec<Entry>, sqlx::Error> {
    let rows = sqlx::query_as!(
        EntryRow,
        r#"SELECT id AS "id!", revision AS "revision!", title AS "title!", note, created_at AS "created_at!: _", observed_at AS "observed_at!: _", latitude, longitude, photo_ids AS "photo_ids!", photo_sizes AS "photo_sizes!", audio_id, audio_size, audio_duration_ms, tags AS "tags!"
           FROM entry_rows WHERE owner_id = $1 AND (created_at, id) < (coalesce($2::timestamptz, 'infinity'), $3::uuid)
           AND ($4::text = '' OR strpos(lower(title), lower($4)) > 0 OR strpos(lower(coalesce(note, '')), lower($4)) > 0)
           AND ($5::timestamptz IS NULL OR observed_at >= $5) AND ($6::timestamptz IS NULL OR observed_at < $6)
           AND ($7::bool IS NULL OR has_photo = $7) AND ($8::bool IS NULL OR (latitude IS NOT NULL) = $8)
           AND ($9::text IS NULL OR tags @> ARRAY[$9])
           AND ($10::text IS NULL OR change_xid >= $10::text::xid8)
           ORDER BY created_at DESC, id DESC LIMIT $11"#,
        owner,
        filter.after_created_at as Option<Timestamp>,
        filter.after_id,
        filter.search,
        filter.observed_from as Option<Timestamp>,
        filter.observed_to as Option<Timestamp>,
        filter.has_photo,
        filter.has_location,
        filter.tag,
        filter.changed_since,
        filter.limit,
    )
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(Entry::from).collect())
}

/// Read one of the account's live entries, or `None` when the account has no such entry.
async fn find_entry(executor: impl PgExecutor<'_>, owner: Uuid, id: Uuid) -> Result<Option<Entry>, sqlx::Error> {
    let row = sqlx::query_as!(
        EntryRow,
        r#"SELECT id AS "id!", revision AS "revision!", title AS "title!", note, created_at AS "created_at!: _", observed_at AS "observed_at!: _", latitude, longitude, photo_ids AS "photo_ids!", photo_sizes AS "photo_sizes!", audio_id, audio_size, audio_duration_ms, tags AS "tags!"
           FROM entry_rows WHERE id = $1 AND owner_id = $2"#,
        id,
        owner,
    )
    .fetch_optional(executor)
    .await?;
    Ok(row.map(Entry::from))
}

/// Start a read-only transaction whose queries all see one snapshot.
async fn begin_snapshot(pool: &PgPool) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

/// The change token of the transaction's snapshot: every write it can't see has a later transaction ID.
async fn snapshot_token(transaction: &mut PgConnection) -> Result<String, sqlx::Error> {
    let xmin = sqlx::query_scalar!(r#"SELECT pg_snapshot_xmin(pg_current_snapshot())::text AS "xmin!""#)
        .fetch_one(transaction)
        .await?;
    Ok(format!("{xmin}:{}", jiff::Timestamp::now().as_second()))
}

/// A change token is a position, not a capability. The listing independently restricts every row to its owner.
pub(crate) fn decode_change_token(token: &str) -> Result<ChangeToken, ApiError> {
    let (xid, issued) = token.split_once(':').ok_or(ApiError::InvalidChangeToken)?;
    Ok(ChangeToken {
        xid: xid.parse().map_err(|_| ApiError::InvalidChangeToken)?,
        issued: issued
            .parse()
            .ok()
            .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
            .ok_or(ApiError::InvalidChangeToken)?,
    })
}

/// The continuation of a page that ends with the note `id`.
fn encode_cursor(owner: Uuid, created_at: jiff::Timestamp, id: Uuid) -> String {
    format!("{owner}:{}:{id}", created_at.as_microsecond())
}

/// The token is a position, not a capability. The page query independently restricts every row to its owner.
pub(crate) fn decode_cursor(cursor: &str, owner: Uuid) -> Option<(Timestamp, Uuid)> {
    let (account, rest) = cursor.split_once(':')?;
    let (micros, id) = rest.split_once(':')?;
    if Uuid::parse_str(account).ok()? != owner {
        return None;
    }
    Some((
        Timestamp::from(jiff::Timestamp::from_microsecond(micros.parse().ok()?).ok()?),
        Uuid::parse_str(id).ok()?,
    ))
}

/// Lock before taking any receipt or entry locks.
/// Readers of quota usage then see all prior commits at READ COMMITTED,
/// even when two writes target different entries for the same account.
async fn lock_quota(transaction: &mut PgConnection, owner: Uuid) -> Result<(), ApiError> {
    sqlx::query_scalar!("SELECT id FROM accounts WHERE id = $1 FOR NO KEY UPDATE", owner)
        .fetch_optional(transaction)
        .await?
        .ok_or(ApiError::Unauthorized { token_present: true })?;
    Ok(())
}

/// Check actual stored content in the write transaction.
/// Failed checks roll back the draft, photo and audio metadata, revision, and receipt together.
///
/// A deleted note counts towards the byte limit until maintenance removes it,
/// because it can be restored and its photos and clip are still stored.
/// It does not count towards the note limit.
async fn check_quota(transaction: &mut PgConnection, owner: Uuid) -> Result<(), ApiError> {
    let usage = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE e.deleted_at IS NULL) AS "entries!",
        (coalesce(sum(octet_length(e.title) + coalesce(octet_length(e.note), 0)
                      + coalesce(octet_length(array_to_string(e.tags, '')), 0)), 0)
         + coalesce((SELECT sum(p.byte_size) FROM entry_photos p JOIN entries pe ON pe.id = p.entry_id
                     WHERE pe.owner_id = $1), 0)
         + coalesce((SELECT sum(a.byte_size) FROM entry_audio a JOIN entries ae ON ae.id = a.entry_id
                     WHERE ae.owner_id = $1), 0))::bigint AS "bytes!",
        (SELECT count(*) FROM mutation_receipts WHERE owner_id = $1) AS "receipts!"
        FROM entries e WHERE e.owner_id = $1"#,
        owner
    )
    .fetch_one(transaction)
    .await?;
    if usage.entries > i64::from(api_types::ACCOUNT_ENTRY_LIMIT)
        || usage.bytes > api_types::ACCOUNT_CONTENT_BYTE_LIMIT
        || usage.receipts > api_types::ACCOUNT_RECEIPT_LIMIT
    {
        return Err(ApiError::AccountQuota);
    }
    Ok(())
}

/// Hash the operation, each photo, and the audio clip separately, in order,
/// so neither metadata nor photo boundaries can shift into each other.
/// A tag marks the clip's hash, so a clip never hashes like a photo in the same position.
fn mutation_digest(metadata: &impl serde::Serialize, media: &MediaDigests) -> Result<[u8; 32], ApiError> {
    let metadata = serde_json::to_vec(metadata).map_err(|_| ApiError::InvalidMetadata("invalid mutation metadata"))?;
    let mut digest = Sha256::new();
    digest.update(Sha256::digest(metadata));
    for jpeg in &media.photos {
        digest.update(jpeg);
    }
    if let Some(audio) = media.audio {
        digest.update(MUTATION_AUDIO_TAG);
        digest.update(audio);
    }
    Ok(digest.finalize().into())
}

/// A photo's position column value. Positions are below [`MAX_PHOTOS_PER_ENTRY`], which the column checks.
fn photo_position(index: usize) -> i16 {
    i16::try_from(index).unwrap_or(i16::MAX)
}

/// Store the entry's new audio clip. The entry holds no clip at this point.
async fn insert_audio(transaction: &mut PgConnection, entry: Uuid, audio: &AddedAudio<'_>) -> Result<(), ApiError> {
    sqlx::query!(
        "INSERT INTO entry_audio (entry_id, id, object_key, byte_size, duration_ms, sha256)
         VALUES ($1, $2, $3, $4, $5, $6)",
        entry,
        Uuid::now_v7(),
        audio.stored.object_key.as_str(),
        audio.stored.byte_size,
        i32::try_from(audio.duration_ms).map_err(|_| ApiError::InvalidAudio(AudioError::InvalidDuration))?,
        audio.stored.sha256.as_slice(),
    )
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

/// Store `photos` after the entry's first `first_position` photos.
async fn insert_photos(
    transaction: &mut PgConnection,
    entry: Uuid,
    first_position: usize,
    photos: &[AddedPhoto<'_>],
) -> Result<(), ApiError> {
    if photos.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = photos.iter().map(|_| Uuid::now_v7()).collect();
    let positions: Vec<i16> = (0..photos.len())
        .map(|offset| photo_position(first_position.saturating_add(offset)))
        .collect();
    let object_keys: Vec<String> = photos.iter().map(|photo| photo.stored.object_key.clone()).collect();
    let byte_sizes: Vec<i32> = photos.iter().map(|photo| photo.stored.byte_size).collect();
    let digests: Vec<Vec<u8>> = photos.iter().map(|photo| photo.stored.sha256.to_vec()).collect();
    sqlx::query!(
        "INSERT INTO entry_photos (id, entry_id, position, object_key, byte_size, sha256)
         SELECT photo.id, $1, photo.position, photo.object_key, photo.byte_size, photo.sha256
         FROM unnest($2::uuid[], $3::int2[], $4::text[], $5::int4[], $6::bytea[])
              AS photo(id, position, object_key, byte_size, sha256)",
        entry,
        &ids,
        &positions,
        &object_keys,
        &byte_sizes,
        &digests,
    )
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

/// Read one of the account's live entries inside a write transaction.
async fn read_entry(transaction: &mut PgConnection, owner: Uuid, id: Uuid) -> Result<Entry, ApiError> {
    Ok(find_entry(transaction, owner, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?)
}

/// Claim the key in the write transaction. A concurrent claimant waits for commit or rollback.
/// Checking age on the database clock before admitting a key prevents pruning from making it reusable.
async fn claim_mutation(
    transaction: &mut PgConnection,
    owner: Uuid,
    key: Uuid,
    target: Uuid,
    digest: &[u8],
) -> Result<Option<Entry>, ApiError> {
    if key.get_version_num() != 7 || key.get_variant() != uuid::Variant::RFC4122 {
        return Err(ApiError::InvalidMetadata("request_id must be a UUIDv7"));
    }
    let inserted = sqlx::query!(
        "INSERT INTO mutation_receipts (owner_id, request_id, entry_id, digest) VALUES ($1,$2,$3,$4)
         ON CONFLICT (owner_id, request_id) DO NOTHING",
        owner,
        key,
        target,
        digest,
    )
    .execute(&mut *transaction)
    .await
    .map_err(owner_write_error)?;
    // Check the database clock after any wait for a concurrent insertion or prune. On rejection,
    // rollback discards the tentative receipt without allowing an expired key to mutate content.
    let valid = sqlx::query!(
        r#"SELECT uuid_extract_timestamp($1) <= clock_timestamp() - make_interval(secs => $2::int) AS "expired!",
                  uuid_extract_timestamp($1) > clock_timestamp() + make_interval(secs => $3::int) AS "future!""#,
        key,
        api_types::MUTATION_LIFETIME_SECONDS,
        api_types::MUTATION_CLOCK_SKEW_SECONDS,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if valid.expired {
        return Err(ApiError::MutationGone);
    }
    if valid.future {
        return Err(ApiError::InvalidMetadata("request_id is too far in the future"));
    }
    if inserted.rows_affected() == 1 {
        return Ok(None);
    }
    let receipt = sqlx::query!(
        "SELECT entry_id, digest FROM mutation_receipts WHERE owner_id = $1 AND request_id = $2",
        owner,
        key
    )
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::MutationGone)?;
    if receipt.digest != digest {
        return Err(ApiError::RequestIdConflict);
    }
    let current = find_entry(transaction, owner, receipt.entry_id)
        .await?
        .ok_or(ApiError::MutationGone)?;
    Ok(Some(current))
}

/// The current entry of a live receipt with a matching digest, read outside any write transaction.
async fn replayed_mutation(pool: &PgPool, owner: Uuid, key: Uuid, digest: &[u8]) -> Result<Option<Entry>, ApiError> {
    let receipt = sqlx::query!(
        "SELECT entry_id, digest FROM mutation_receipts
         WHERE owner_id = $1 AND request_id = $2
           AND uuid_extract_timestamp(request_id) > clock_timestamp() - make_interval(secs => $3::int)",
        owner,
        key,
        api_types::MUTATION_LIFETIME_SECONDS,
    )
    .fetch_optional(pool)
    .await?;
    let Some(receipt) = receipt else {
        return Ok(None);
    };
    // A receipt whose entry was deleted answers nothing, and the write transaction then decides.
    let Some(entry) = find_entry(pool, owner, receipt.entry_id).await? else {
        return Ok(None);
    };
    if receipt.digest != digest {
        return Err(ApiError::RequestIdConflict);
    }
    Ok(Some(entry))
}

/// Whether a change token of this age is older than the deletion retention,
/// so tombstones it would need may already be purged.
fn outlived_retention(age: jiff::SignedDuration) -> bool {
    let retention = jiff::SignedDuration::from_hours(i64::from(api_types::DELETION_RETENTION_DAYS).saturating_mul(24));
    age > retention
}

fn owner_write_error(error: sqlx::Error) -> ApiError {
    match error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
    {
        Some("entries_owner_id_fkey" | "mutation_receipts_owner_id_fkey") => {
            ApiError::Unauthorized { token_present: true }
        }
        _ => error.into(),
    }
}

/// Serialize provisioning and deletion of one identity until the transaction ends.
async fn lock_identity(transaction: &mut PgConnection, issuer: &str, subject: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"SELECT 1 AS "locked!" FROM (SELECT pg_advisory_xact_lock(hashtextextended($1 || ' ' || $2, 0))) AS identity_lock"#,
        issuer,
        subject,
    )
    .fetch_one(transaction)
    .await?;
    Ok(())
}

async fn find_identity(pool: &PgPool, issuer: &str, subject: &str) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT account_id FROM account_identities WHERE issuer = $1 AND subject = $2
         AND NOT EXISTS (SELECT 1 FROM deleted_identities WHERE issuer = $1 AND subject = $2)",
        issuer,
        subject,
    )
    .fetch_optional(pool)
    .await
}
