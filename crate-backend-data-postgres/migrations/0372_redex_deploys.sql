-- Multi-file redex deploys: replace redex_version with redex_deploy pinned to repo_change,
-- backfill repo_id & format on redex, and update redex_eval to reference deploy_id.

CREATE OR REPLACE FUNCTION pg_temp.make_uuid_v7(ts timestamp, seed text)
RETURNS uuid
LANGUAGE plpgsql
AS $$
DECLARE
    unix_ms bigint;
    hex_ts text;
    hash_hex text;
    rand_a text;
    rand_b_hi int;
    rand_b_rest text;
BEGIN
    unix_ms := GREATEST(0, floor(extract(epoch FROM ts) * 1000)::bigint);
    hex_ts := lpad(to_hex(unix_ms), 12, '0');
    hash_hex := md5(seed);
    rand_a := substr(hash_hex, 1, 3);
    rand_b_hi := (get_byte(decode(substr(hash_hex, 4, 2), 'hex'), 0) & 63) | 128;
    rand_b_rest := substr(hash_hex, 6, 14);
    RETURN (
        substr(hex_ts, 1, 8) || '-' ||
        substr(hex_ts, 9, 4) || '-' ||
        '7' || rand_a || '-' ||
        lpad(to_hex(rand_b_hi), 2, '0') || substr(rand_b_rest, 1, 2) || '-' ||
        substr(rand_b_rest, 3, 12)
    )::uuid;
END;
$$;

-- 1. Add repo_id and format to redex
ALTER TABLE redex ADD COLUMN repo_id uuid;
ALTER TABLE redex ADD COLUMN format text;

UPDATE redex
SET format = COALESCE(data->>'format', 'Javascript');

-- 2. Backfill repos for any legacy non-Document redexes that were not bridged in 0369
CREATE TEMP TABLE _missing_redex_repo ON COMMIT DROP AS
SELECT
    rx.id,
    rx.channel_id,
    rx.creator_id,
    rx.created_at,
    rx.deleted_at,
    rx.format,
    rx.data,
    pg_temp.make_uuid_v7(rx.created_at - interval '1 millisecond', 'init-redex-62:' || rx.id::text) AS init_change_id,
    pg_temp.make_uuid_v7(rx.created_at, 'hosted-redex-62:' || rx.id::text) AS hosted_change_id
FROM redex rx
WHERE NOT EXISTS (
    SELECT 1 FROM repo r WHERE r.owner_redex_id = rx.id
);

INSERT INTO repo (id, kind, owner_kind, owner_channel_id, owner_redex_id, default_bookmark_id, created_at)
SELECT
    m.id,
    'Files'::repo_kind,
    'Redex'::repo_owner_kind,
    m.channel_id,
    m.id,
    m.id,
    m.created_at
FROM _missing_redex_repo m
ON CONFLICT (id) DO NOTHING;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, created_at)
SELECT
    m.init_change_id,
    m.id,
    'Initial'::change_source,
    '{}'::uuid[],
    m.creator_id,
    m.created_at
FROM _missing_redex_repo m;

INSERT INTO repo_bookmark (
    id, repo_id, creator_id, name, head_id, private, state, entrypoint_id, created_at, deleted_at
)
SELECT
    m.id,
    m.id,
    m.creator_id,
    'main',
    m.init_change_id,
    false,
    'Active'::bookmark_state,
    m.id,
    m.created_at,
    m.deleted_at
FROM _missing_redex_repo m;

-- 2a. Hosted redexes: attach hosted media as root Media file + initial Change
CREATE TEMP TABLE _hosted_redex_media ON COMMIT DROP AS
SELECT
    m.id,
    m.creator_id,
    m.created_at,
    m.format,
    m.init_change_id,
    m.hosted_change_id,
    (m.data->'location'->'media'->>'id')::uuid AS media_id,
    CASE WHEN m.format = 'Webassembly' THEN 'index.wasm' ELSE 'index.js' END AS file_name
FROM _missing_redex_repo m
WHERE m.data->'location'->>'type' = 'Hosted'
  AND (m.data->'location'->'media'->>'id') ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
  AND EXISTS (
      SELECT 1 FROM media md WHERE md.id = (m.data->'location'->'media'->>'id')::uuid
  );

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    h.id,
    h.id,
    NULL,
    h.file_name,
    'Media'::file_kind,
    NULL,
    h.media_id
FROM _hosted_redex_media h;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, entrypoint_id, created_at)
SELECT
    h.hosted_change_id,
    h.id,
    'Deploy'::change_source,
    ARRAY[h.creator_id],
    h.creator_id,
    h.id,
    h.created_at
FROM _hosted_redex_media h;

INSERT INTO repo_change_parent (change_id, parent_change_id, ord)
SELECT
    h.hosted_change_id,
    h.init_change_id,
    0::smallint
FROM _hosted_redex_media h;

INSERT INTO repo_change_file (change_id, id, parent_id, name, kind, document_id, snapshot_id, media_id)
SELECT
    h.hosted_change_id,
    h.id,
    NULL,
    h.file_name,
    'Media'::file_kind,
    NULL,
    NULL,
    h.media_id
FROM _hosted_redex_media h;

UPDATE repo_bookmark rb
SET head_id = h.hosted_change_id
FROM _hosted_redex_media h
WHERE rb.id = h.id;

-- 2b. Remaining legacy non-Hosted redexes: seed empty Plain index.js document
INSERT INTO document (id, kind, repo_id, bookmark_id, read_only, created_at)
SELECT
    m.id,
    'Plain'::document_kind,
    m.id,
    m.id,
    (m.deleted_at IS NOT NULL),
    m.created_at
FROM _missing_redex_repo m
WHERE NOT EXISTS (SELECT 1 FROM _hosted_redex_media h WHERE h.id = m.id);

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    m.id,
    m.id,
    NULL,
    'index.js',
    'Document'::file_kind,
    m.id,
    NULL
FROM _missing_redex_repo m
WHERE NOT EXISTS (SELECT 1 FROM _hosted_redex_media h WHERE h.id = m.id);

-- Populate redex.repo_id from owning repo
UPDATE redex rx
SET repo_id = r.id
FROM repo r
WHERE r.owner_redex_id = rx.id;

ALTER TABLE redex ALTER COLUMN repo_id SET NOT NULL;
ALTER TABLE redex ALTER COLUMN format SET NOT NULL;
ALTER TABLE redex
    ADD CONSTRAINT redex_repo_id_fkey
    FOREIGN KEY (repo_id) REFERENCES repo(id) DEFERRABLE INITIALLY DEFERRED;

-- 3. Create redex_deploy and backfill from redex_version
CREATE TABLE redex_deploy (
    id uuid PRIMARY KEY,
    redex_id uuid NOT NULL REFERENCES redex(id) ON DELETE CASCADE,
    change_id uuid NOT NULL REFERENCES repo_change(id),
    format text NOT NULL,
    metadata jsonb NOT NULL,
    status jsonb NOT NULL,
    handlers jsonb NOT NULL DEFAULT '[]'::jsonb,
    creator_id uuid NOT NULL,
    created_at timestamp NOT NULL DEFAULT now(),
    deleted_at timestamp
);

CREATE INDEX idx_redex_deploy_redex_latest
    ON redex_deploy (redex_id, created_at DESC, id DESC)
    WHERE deleted_at IS NULL;

INSERT INTO redex_deploy (
    id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
)
SELECT
    rv.version_id,
    rv.script_id,
    rb.head_id,
    COALESCE(rv.data->>'format', rx.format, 'Javascript'),
    COALESCE(rv.data->'metadata', jsonb_build_object('name', 'unnamed', 'authors', '[]'::jsonb)),
    CASE rv.status
        WHEN 'Valid' THEN '{"type":"Valid"}'::jsonb
        WHEN 'Invalid' THEN '{"type":"Invalid","code":"INVALID","message":"Migrated invalid version"}'::jsonb
        ELSE '{"type":"Processing"}'::jsonb
    END,
    COALESCE(rv.cached_inputs, '[]'::jsonb),
    rv.creator_id,
    rv.created_at,
    rv.deleted_at
FROM redex_version rv
JOIN redex rx ON rx.id = rv.script_id
JOIN repo r ON r.id = rx.repo_id
JOIN repo_bookmark rb ON rb.id = r.default_bookmark_id;

-- 4. Migrate legacy Script / ScriptVersion media_link rows to Repo links
INSERT INTO media_link (media_id, target_id, link_type)
SELECT DISTINCT ml.media_id, rx.repo_id, 'Repo'::media_link_type
FROM media_link ml
JOIN redex rx ON rx.id = ml.target_id
WHERE ml.link_type = 'Script'::media_link_type
ON CONFLICT DO NOTHING;

DELETE FROM media_link
WHERE link_type IN ('Script'::media_link_type, 'ScriptVersion'::media_link_type);

-- 5. Update redex_eval to reference redex_deploy(id)
ALTER TABLE redex_eval DROP CONSTRAINT IF EXISTS redex_eval_redex_version_id_fkey;
ALTER TABLE redex_eval RENAME COLUMN redex_version_id TO deploy_id;
ALTER TABLE redex_eval
    ADD CONSTRAINT redex_eval_deploy_id_fkey
    FOREIGN KEY (deploy_id) REFERENCES redex_deploy(id) ON DELETE CASCADE;

-- 6. Drop legacy redex_version table and redex.data column
DROP TABLE redex_version;
ALTER TABLE redex DROP COLUMN data;
