-- Run in a single transaction so the emptiness check and insert cannot race another writer.
\if :seed_enabled
LOCK TABLE entries IN SHARE ROW EXCLUSIVE MODE;
SELECT NOT EXISTS (SELECT 1 FROM entries) AS entries_empty \gset
\if :entries_empty
\ir seed-db.sql
\endif
\endif
