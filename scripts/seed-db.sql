-- With no identity pair the six notes belong only to the anonymous development account.
-- In a private authenticated fixture, supply the issuer and actual provisioned subject before first login.
\if :{?seed_issuer}
\else
\set seed_issuer ''
\endif
\if :{?seed_subject}
\else
\set seed_subject ''
\endif
SELECT set_config('fieldlog.seed_issuer', :'seed_issuer', false) AS seed_issuer,
       set_config('fieldlog.seed_subject', :'seed_subject', false) AS seed_subject \gset
DO $seed$
DECLARE
    seed_iss text := current_setting('fieldlog.seed_issuer');
    seed_sub text := current_setting('fieldlog.seed_subject');
    owner constant uuid := 'f1e1d109-acc0-4000-8000-000000000001';
BEGIN
IF (seed_iss = '') <> (seed_sub = '') THEN
    RAISE EXCEPTION 'Provide both the fixture issuer and its provisioned subject';
END IF;
IF seed_iss <> '' THEN
    PERFORM pg_advisory_xact_lock(hashtextextended(seed_iss || ' ' || seed_sub, 0));
    IF EXISTS (SELECT FROM deleted_identities WHERE issuer = seed_iss AND subject = seed_sub) THEN
        RETURN;
    END IF;
    IF EXISTS (SELECT FROM account_identities WHERE account_id = owner AND (issuer, subject) <> (seed_iss, seed_sub))
       OR EXISTS (SELECT FROM account_identities WHERE (issuer, subject) = (seed_iss, seed_sub) AND account_id <> owner) THEN
        RAISE EXCEPTION 'Seed identity conflicts with an existing account';
    END IF;
END IF;
INSERT INTO accounts (id) VALUES (owner) ON CONFLICT (id) DO NOTHING;
IF seed_iss <> '' THEN
    INSERT INTO account_identities (issuer, subject, account_id) VALUES (seed_iss, seed_sub, owner)
        ON CONFLICT (issuer, subject) DO NOTHING;
END IF;

-- Fictional field notes with approximate coordinates for public places in Finland.
INSERT INTO entries (id, owner_id, title, note, created_at, observed_at, latitude, longitude)
SELECT id::uuid, 'f1e1d109-acc0-4000-8000-000000000001', title, note, created_at, created_at, latitude, longitude FROM (VALUES
    ('f1e1d109-0000-4000-8000-000000000001', 'Morning at Töölönlahti',
     'Helsinki: Two great crested grebes on the bay. Calm water before the rain.',
     now() - INTERVAL '2 hours', 60.1830, 24.9346),
    ('f1e1d109-0000-4000-8000-000000000002', 'Pyynikki ridge walk',
     'Tampere: Pine needles covered the path. Clear view across Pyhäjärvi from the ridge.',
     now() - INTERVAL '1 day', 61.4948, 23.7320),
    ('f1e1d109-0000-4000-8000-000000000003', 'Evening by the Aura River',
     'Turku: Watched gulls from the riverbank near the cathedral.',
     now() - INTERVAL '2 days', 60.4485, 22.2764),
    ('f1e1d109-0000-4000-8000-000000000004', 'First frost in Hupisaaret',
     'Oulu: Frost on the footbridges, with open water still flowing below.',
     now() - INTERVAL '4 days', 65.0195, 25.4827),
    ('f1e1d109-0000-4000-8000-000000000005', 'Clouds over Lake Pielinen',
     'Koli: The clouds lifted for a few minutes at the Ukko-Koli lookout.',
     now() - INTERVAL '6 days', 63.0966, 29.8070),
    ('f1e1d109-0000-4000-8000-000000000006', 'Packing list for the next walk',
     'Bring spare gloves, a thermos, and a dry bag for the notebook.',
     now() - INTERVAL '7 days', NULL::double precision, NULL::double precision)
) AS seed (id, title, note, created_at, latitude, longitude)
ON CONFLICT (id) DO NOTHING;
END
$seed$;
