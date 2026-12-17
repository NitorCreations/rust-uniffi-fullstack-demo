CREATE TABLE accounts (
    id         UUID PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Links a verified OpenID Connect identity to an account. Accounts are never linked by email.
CREATE TABLE account_identities (
    issuer     TEXT        NOT NULL CHECK (char_length(issuer) BETWEEN 1 AND 2048),
    subject    TEXT        NOT NULL CHECK (char_length(subject) BETWEEN 1 AND 255),
    account_id UUID        NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (issuer, subject)
);

CREATE INDEX account_identities_account_id_idx ON account_identities (account_id);

CREATE TABLE web_login_attempts (
    state_hash   BYTEA PRIMARY KEY,
    browser_hash BYTEA NOT NULL,
    nonce        TEXT NOT NULL,
    verifier     TEXT NOT NULL,
    destination  TEXT NOT NULL,
    reauth_session BYTEA,
    expires_at   TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '10 minutes')
);

CREATE INDEX web_login_attempts_expiry_idx ON web_login_attempts (expires_at);

CREATE TABLE web_sessions (
    token_hash  BYTEA PRIMARY KEY,
    account_id  UUID NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    issuer      TEXT NOT NULL,
    subject     TEXT NOT NULL,
    provider_id TEXT,
    csrf        TEXT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen   TIMESTAMPTZ NOT NULL DEFAULT now(),
    reauth_at   TIMESTAMPTZ
);

CREATE INDEX web_sessions_account_idx ON web_sessions (account_id, created_at, token_hash);
CREATE INDEX web_sessions_created_at_idx ON web_sessions (created_at);
CREATE INDEX web_sessions_identity_idx ON web_sessions (issuer, subject);
CREATE INDEX web_sessions_last_seen_idx ON web_sessions (last_seen);
CREATE INDEX web_sessions_provider_idx ON web_sessions (issuer, provider_id);

-- Identities whose account was deleted. Only the issuer and subject are kept,
-- so a still-valid access token cannot create a new account for a deleted identity.
CREATE TABLE deleted_identities (
    issuer     TEXT        NOT NULL CHECK (char_length(issuer) BETWEEN 1 AND 2048),
    subject    TEXT        NOT NULL CHECK (char_length(subject) BETWEEN 1 AND 255),
    deleted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (issuer, subject)
);

CREATE TABLE web_deletion_receipts (
    token_hash BYTEA PRIMARY KEY,
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    -- A native device may be offline indefinitely. Its hashed receipt lasts as long as the tombstone.
    -- Browser receipts expire with their short-lived status cookie.
    expires_at TIMESTAMPTZ,
    FOREIGN KEY (issuer, subject) REFERENCES deleted_identities (issuer, subject) ON DELETE CASCADE
);

CREATE INDEX web_deletion_receipts_expires_at_idx
    ON web_deletion_receipts (expires_at)
    WHERE expires_at IS NOT NULL;

CREATE TABLE entries (
    id         UUID PRIMARY KEY,
    owner_id   UUID        NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    revision   BIGINT      NOT NULL DEFAULT 1 CHECK (revision > 0),
    title      TEXT        NOT NULL CHECK (char_length(title) BETWEEN 1 AND 120),
    note       TEXT CHECK (char_length(note) <= 2000),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The shared validation also rejects times more than the mutation clock skew ahead of the server clock.
    observed_at TIMESTAMPTZ NOT NULL DEFAULT now() CHECK (observed_at >= '1900-01-01T00:00:00Z'),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The writing transaction, so a change listing can tell which rows committed after a client's token.
    -- Every update sets it again.
    change_xid xid8        NOT NULL DEFAULT pg_current_xact_id(),
    latitude   DOUBLE PRECISION,
    longitude  DOUBLE PRECISION,
    -- Normalized, distinct tags in the author's order. The shared validation checks each tag's content.
    tags       TEXT[]      NOT NULL DEFAULT '{}' CHECK (cardinality(tags) <= 10 AND array_position(tags, NULL) IS NULL),
    -- When the owner deleted the entry. It can be restored for a short undo window,
    -- after which maintenance removes the row, its photos, and its audio clip.
    deleted_at TIMESTAMPTZ,
    CONSTRAINT entries_location_check CHECK (
        (latitude IS NULL AND longitude IS NULL)
        OR (latitude IS NOT NULL AND longitude IS NOT NULL
            AND latitude BETWEEN -90 AND 90
            AND longitude BETWEEN -180 AND 180)
    )
);

-- Entry deletion must not release a mutation key. Account deletion removes all its receipts.
-- The digest covers the normalized operation, not a snapshot of the resulting note.
CREATE TABLE mutation_receipts (
    owner_id UUID NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    request_id UUID NOT NULL CHECK (uuid_extract_version(request_id) IS NOT DISTINCT FROM 7),
    entry_id UUID NOT NULL,
    digest BYTEA NOT NULL CHECK (octet_length(digest) = 32),
    PRIMARY KEY (owner_id, request_id)
);

CREATE INDEX mutation_receipts_issued_idx ON mutation_receipts (uuid_extract_timestamp(request_id));

CREATE INDEX entries_owner_created_at_idx ON entries (owner_id, created_at DESC, id DESC);

CREATE INDEX entries_owner_change_idx ON entries (owner_id, change_xid);

CREATE INDEX entries_tags_idx ON entries USING GIN (tags);

CREATE INDEX entries_deleted_at_idx ON entries (deleted_at) WHERE deleted_at IS NOT NULL;

-- IDs of deleted entries, kept for change listings until maintenance purges them
-- after api_types::DELETION_RETENTION_DAYS. Clients with an older token list everything again.
CREATE TABLE entry_tombstones (
    entry_id   UUID PRIMARY KEY,
    owner_id   UUID        NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    deleted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    change_xid xid8        NOT NULL DEFAULT pg_current_xact_id()
);

CREATE INDEX entry_tombstones_owner_change_idx ON entry_tombstones (owner_id, change_xid);

CREATE INDEX entry_tombstones_deleted_at_idx ON entry_tombstones (deleted_at);

-- Up to api_types::MAX_PHOTOS_PER_ENTRY photos per entry, shown in position order.
-- The position constraint is checked at commit, so an edit can reorder photos one row at a time.
CREATE TABLE entry_photos (
    id         UUID     PRIMARY KEY,
    entry_id   UUID     NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    position   SMALLINT NOT NULL CHECK (position BETWEEN 0 AND 3),
    object_key TEXT     NOT NULL UNIQUE CHECK (char_length(object_key) BETWEEN 1 AND 255),
    byte_size  INT      NOT NULL CHECK (byte_size BETWEEN 1 AND 3000000),
    sha256     BYTEA    NOT NULL CHECK (octet_length(sha256) = 32),
    CONSTRAINT entry_photos_position_key UNIQUE (entry_id, position) DEFERRABLE INITIALLY DEFERRED
);

-- The one AAC audio clip an entry may hold, up to api_types::AUDIO_MAX_BYTES and AUDIO_MAX_DURATION_MS.
-- The clip ID changes whenever the clip is replaced, so clients can cache a clip by its ID.
CREATE TABLE entry_audio (
    entry_id    UUID    PRIMARY KEY REFERENCES entries (id) ON DELETE CASCADE,
    id          UUID    NOT NULL UNIQUE,
    object_key  TEXT    NOT NULL UNIQUE CHECK (char_length(object_key) BETWEEN 1 AND 255),
    byte_size   INT     NOT NULL CHECK (byte_size BETWEEN 1 AND 640000),
    duration_ms INT     NOT NULL CHECK (duration_ms BETWEEN 1 AND 30500),
    sha256      BYTEA   NOT NULL CHECK (octet_length(sha256) = 32)
);

-- The entry columns every read returns, with its photos in order and its audio clip,
-- so the reads share one definition.
CREATE VIEW entry_rows AS
SELECT e.id, e.owner_id, e.revision, e.title, e.note, e.created_at, e.observed_at, e.latitude, e.longitude, e.tags,
       e.change_xid,
       EXISTS (SELECT 1 FROM entry_photos p WHERE p.entry_id = e.id) AS has_photo,
       ARRAY(SELECT p.id FROM entry_photos p WHERE p.entry_id = e.id ORDER BY p.position) AS photo_ids,
       ARRAY(SELECT p.byte_size FROM entry_photos p WHERE p.entry_id = e.id ORDER BY p.position) AS photo_sizes,
       a.id AS audio_id, a.byte_size AS audio_size, a.duration_ms AS audio_duration_ms
FROM entries e
LEFT JOIN entry_audio a ON a.entry_id = e.id
WHERE e.deleted_at IS NULL;

-- Durable queue of object-storage keys to delete after entry deletion, photo or audio removal, or account erasure.
CREATE TABLE photo_deletions (
    object_key   TEXT        PRIMARY KEY CHECK (char_length(object_key) BETWEEN 1 AND 255),
    next_attempt TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX photo_deletions_next_attempt_idx ON photo_deletions (next_attempt);

-- Object keys reserved before a photo or audio upload, released when an entry stores the key.
-- A write that is cancelled or crashes between the upload and its commit leaves the reservation behind,
-- and maintenance moves expired reservations into photo_deletions, so no uploaded object is orphaned.
CREATE TABLE pending_uploads (
    object_key TEXT        PRIMARY KEY CHECK (char_length(object_key) BETWEEN 1 AND 255),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (now() + interval '1 hour')
);

CREATE INDEX pending_uploads_expires_at_idx ON pending_uploads (expires_at);

-- Storing a key releases its reservation in the same transaction.
-- The deleted reservation stays row-locked until that transaction ends,
-- so a concurrent cleanup of the same key waits and then finds nothing to clean up if the write committed.
CREATE FUNCTION release_upload_reservation() RETURNS TRIGGER AS $$
BEGIN
    DELETE FROM pending_uploads WHERE object_key = NEW.object_key;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION enqueue_photo_deletion() RETURNS TRIGGER AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO photo_deletions (object_key) VALUES (OLD.object_key)
        ON CONFLICT (object_key) DO NOTHING;
        RETURN OLD;
    ELSIF TG_OP = 'UPDATE' AND NEW.object_key IS DISTINCT FROM OLD.object_key THEN
        INSERT INTO photo_deletions (object_key) VALUES (OLD.object_key)
        ON CONFLICT (object_key) DO NOTHING;
        RETURN NEW;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER entry_photos_enqueue_deletion
    AFTER DELETE OR UPDATE OF object_key ON entry_photos
    FOR EACH ROW EXECUTE FUNCTION enqueue_photo_deletion();

CREATE TRIGGER entry_photos_release_upload_reservation
    AFTER INSERT OR UPDATE OF object_key ON entry_photos
    FOR EACH ROW EXECUTE FUNCTION release_upload_reservation();

CREATE TRIGGER entry_audio_enqueue_deletion
    AFTER DELETE OR UPDATE OF object_key ON entry_audio
    FOR EACH ROW EXECUTE FUNCTION enqueue_photo_deletion();

CREATE TRIGGER entry_audio_release_upload_reservation
    AFTER INSERT OR UPDATE OF object_key ON entry_audio
    FOR EACH ROW EXECUTE FUNCTION release_upload_reservation();
