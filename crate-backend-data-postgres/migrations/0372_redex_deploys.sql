-- Multi-file redex deploys: replace redex_version with redex_deploy pinned to repo_change,
-- backfill repo_id & format on redex, migrate all legacy redex versions (Document/Hosted/Remote/Local)
-- into the unified repo model without data loss, enforce 1:1 and cross-repo FK invariants,
-- normalize legacy script* indexes/constraints/columns to redex*, and update redex_eval.

CREATE OR REPLACE FUNCTION pg_temp.make_uuid_v7_0372(ts timestamp, seed text)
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

-- 1. Pre-flight uniqueness checks & repo/repo_change composite keys
DO $$
DECLARE
    dup_count bigint;
BEGIN
    SELECT count(*) INTO dup_count
    FROM (
        SELECT owner_redex_id
        FROM repo
        WHERE owner_redex_id IS NOT NULL
        GROUP BY owner_redex_id
        HAVING count(*) > 1
    ) dups;
    IF dup_count > 0 THEN
        RAISE EXCEPTION 'Migration 0372 abort: % redexes have multiple owning repo rows', dup_count;
    END IF;
END $$;

DROP INDEX IF EXISTS idx_repo_owner_redex;
CREATE UNIQUE INDEX uq_repo_owner_redex
    ON repo (owner_redex_id)
    WHERE owner_redex_id IS NOT NULL;
ALTER TABLE repo
    ADD CONSTRAINT repo_id_owner_redex_id_key UNIQUE (id, owner_redex_id);
ALTER TABLE repo_change
    ADD CONSTRAINT repo_change_repo_id_id_key UNIQUE (repo_id, id);

CREATE INDEX idx_repo_file_media_id
    ON repo_file (media_id)
    WHERE media_id IS NOT NULL;

CREATE INDEX idx_repo_change_file_media_id
    ON repo_change_file (media_id)
    WHERE media_id IS NOT NULL;

CREATE INDEX idx_repo_change_file_document_id
    ON repo_change_file (document_id)
    WHERE document_id IS NOT NULL;

-- 2. Add repo_id and format to redex (derived from latest non-deleted redex_version)
ALTER TABLE redex ADD COLUMN repo_id uuid;
ALTER TABLE redex ADD COLUMN format text;

UPDATE redex rx
SET format = COALESCE(
    (
        SELECT CASE
            WHEN rv.data->>'format' IN ('Javascript', 'Webassembly') THEN rv.data->>'format'
            ELSE NULL
        END
        FROM redex_version rv
        WHERE rv.script_id = rx.id
        ORDER BY (rv.deleted_at IS NULL) DESC, rv.created_at DESC, rv.version_id DESC
        LIMIT 1
    ),
    CASE
        WHEN rx.data->>'format' IN ('Javascript', 'Webassembly') THEN rx.data->>'format'
        ELSE 'Javascript'
    END
);

-- 3. Ensure every redex has an owning repo and normalized default bookmark name
UPDATE repo_bookmark rb
SET name = 'production'
FROM repo r
WHERE r.id = rb.repo_id
  AND r.owner_kind = 'Redex'::repo_owner_kind
  AND rb.id = r.default_bookmark_id
  AND rb.name IS NULL;

CREATE TEMP TABLE _missing_redex_repo ON COMMIT DROP AS
SELECT
    rx.id AS redex_id,
    rx.channel_id,
    rx.creator_id,
    rx.created_at,
    rx.deleted_at,
    rx.format,
    rx.data,
    pg_temp.make_uuid_v7_0372(rx.created_at, 'redex-repo-0372:' || rx.id::text) AS repo_id,
    pg_temp.make_uuid_v7_0372(rx.created_at, 'redex-bm-0372:' || rx.id::text) AS bookmark_id,
    pg_temp.make_uuid_v7_0372(rx.created_at - interval '1 millisecond', 'redex-init-0372:' || rx.id::text) AS init_change_id
FROM redex rx
WHERE NOT EXISTS (
    SELECT 1 FROM repo r WHERE r.owner_redex_id = rx.id
);

INSERT INTO repo (id, kind, owner_kind, owner_channel_id, owner_redex_id, default_bookmark_id, created_at)
SELECT
    m.repo_id,
    'Files'::repo_kind,
    'Redex'::repo_owner_kind,
    m.channel_id,
    m.redex_id,
    m.bookmark_id,
    m.created_at
FROM _missing_redex_repo m;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, created_at)
SELECT
    m.init_change_id,
    m.repo_id,
    'Initial'::change_source,
    '{}'::uuid[],
    m.creator_id,
    m.created_at
FROM _missing_redex_repo m;

INSERT INTO repo_bookmark (
    id, repo_id, creator_id, name, head_id, private, state, entrypoint_id, created_at, deleted_at
)
SELECT
    m.bookmark_id,
    m.repo_id,
    m.creator_id,
    'production',
    m.init_change_id,
    false,
    'Active'::bookmark_state,
    NULL,
    m.created_at,
    m.deleted_at
FROM _missing_redex_repo m;

-- Populate redex.repo_id and enforce 1:1 mutual ownership with repo
UPDATE redex rx
SET repo_id = r.id
FROM repo r
WHERE r.owner_redex_id = rx.id;

ALTER TABLE redex ALTER COLUMN repo_id SET NOT NULL;
ALTER TABLE redex ALTER COLUMN format SET NOT NULL;
ALTER TABLE redex
    ADD CONSTRAINT redex_format_check CHECK (format IN ('Javascript', 'Webassembly'));
ALTER TABLE redex
    ADD CONSTRAINT redex_repo_id_key UNIQUE (repo_id);
ALTER TABLE redex
    ADD CONSTRAINT redex_id_repo_id_key UNIQUE (id, repo_id);
ALTER TABLE redex
    ADD CONSTRAINT redex_repo_id_fkey
    FOREIGN KEY (repo_id, id) REFERENCES repo(id, owner_redex_id)
    DEFERRABLE INITIALLY DEFERRED;

-- 4. Migrate ALL Hosted and Remote redex_version rows chronologically across ALL redexes
CREATE TEMP TABLE _ver_parsed ON COMMIT DROP AS
WITH raw_ver AS (
    SELECT
        rv.version_id,
        rv.script_id AS redex_id,
        rx.repo_id,
        r.created_at AS repo_created_at,
        r.default_bookmark_id AS bookmark_id,
        rb.head_id AS initial_head_id,
        COALESCE(
            rb.entrypoint_id,
            (
                SELECT rf.id
                FROM repo_file rf
                WHERE rf.bookmark_id = rb.id
                  AND rf.parent_id IS NULL
                  AND rf.name IN ('index.js', 'index.wasm')
                ORDER BY rf.id ASC
                LIMIT 1
            ),
            pg_temp.make_uuid_v7_0372(r.created_at, 'redex-entry-file-0372:' || r.id::text)
        ) AS entry_file_id,
        rv.creator_id,
        rv.created_at,
        rv.deleted_at,
        rx.deleted_at AS redex_deleted_at,
        rv.status AS legacy_status,
        rv.data,
        rv.cached_inputs,
        rv.data->'location'->>'type' AS loc_type,
        CASE
            WHEN rv.data->>'format' IN ('Javascript', 'Webassembly') THEN rv.data->>'format'
            ELSE rx.format
        END AS fmt,
        CASE
            WHEN (rv.data->'location'->>'type') IN ('Hosted', 'Remote')
             AND (rv.data->'location'->'media'->>'id') ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
            THEN (rv.data->'location'->'media'->>'id')::uuid
            ELSE NULL
        END AS parsed_media_id
    FROM redex_version rv
    JOIN redex rx ON rx.id = rv.script_id
    JOIN repo r ON r.id = rx.repo_id
    JOIN repo_bookmark rb ON rb.id = r.default_bookmark_id
)
SELECT
    v.*,
    (md.id IS NOT NULL AND (md.deleted_at IS NULL OR (v.redex_deleted_at IS NULL AND v.deleted_at IS NULL))) AS has_valid_media,
    CASE WHEN v.fmt = 'Webassembly' THEN 'index.wasm' ELSE 'index.js' END AS file_name,
    CASE
        WHEN md.id IS NOT NULL AND (md.deleted_at IS NULL OR (v.redex_deleted_at IS NULL AND v.deleted_at IS NULL))
        THEN pg_temp.make_uuid_v7_0372(v.created_at, 'redex-ver-change-0372:' || v.version_id::text)
        ELSE NULL
    END AS media_change_id
FROM raw_ver v
LEFT JOIN media md ON md.id = v.parsed_media_id;

-- Un-soft-delete any media row still needed by a live Hosted/Remote version
UPDATE media md
SET deleted_at = NULL
FROM _ver_parsed v
WHERE md.id = v.parsed_media_id
  AND v.has_valid_media
  AND v.redex_deleted_at IS NULL
  AND v.deleted_at IS NULL
  AND md.deleted_at IS NOT NULL;

CREATE TEMP TABLE _media_ver_chain ON COMMIT DROP AS
SELECT
    v.version_id,
    v.redex_id,
    v.repo_id,
    v.bookmark_id,
    v.entry_file_id,
    v.creator_id,
    v.created_at,
    v.deleted_at,
    v.parsed_media_id,
    v.file_name,
    v.media_change_id,
    COALESCE(
        LAG(v.media_change_id) OVER (
            PARTITION BY v.repo_id
            ORDER BY v.created_at ASC, v.version_id ASC
        ),
        v.initial_head_id
    ) AS parent_change_id
FROM _ver_parsed v
WHERE v.has_valid_media;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, entrypoint_id, created_at)
SELECT
    c.media_change_id,
    c.repo_id,
    'Deploy'::change_source,
    ARRAY[c.creator_id],
    c.creator_id,
    c.entry_file_id,
    c.created_at
FROM _media_ver_chain c;

INSERT INTO repo_change_parent (change_id, parent_change_id, ord)
SELECT
    c.media_change_id,
    c.parent_change_id,
    0::smallint
FROM _media_ver_chain c;

INSERT INTO repo_change_file (change_id, id, parent_id, name, kind, document_id, snapshot_id, media_id)
SELECT
    c.media_change_id,
    c.entry_file_id,
    NULL,
    c.file_name,
    'Media'::file_kind,
    NULL,
    NULL,
    c.parsed_media_id
FROM _media_ver_chain c;

-- Edge case: legacy redex rows that have zero redex_version rows but still reference Hosted/Remote media in redex.data
CREATE TEMP TABLE _versionless_media_redex ON COMMIT DROP AS
WITH raw_rx AS (
    SELECT
        rx.id AS redex_id,
        rx.repo_id,
        r.default_bookmark_id AS bookmark_id,
        rb.head_id AS initial_head_id,
        COALESCE(
            rb.entrypoint_id,
            (
                SELECT rf.id
                FROM repo_file rf
                WHERE rf.bookmark_id = rb.id
                  AND rf.parent_id IS NULL
                  AND rf.name IN ('index.js', 'index.wasm')
                ORDER BY rf.id ASC
                LIMIT 1
            ),
            pg_temp.make_uuid_v7_0372(r.created_at, 'redex-entry-file-0372:' || r.id::text)
        ) AS entry_file_id,
        rx.creator_id,
        rx.created_at,
        rx.deleted_at,
        rx.format,
        CASE
            WHEN (rx.data->'location'->>'type') IN ('Hosted', 'Remote')
             AND (rx.data->'location'->'media'->>'id') ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
            THEN (rx.data->'location'->'media'->>'id')::uuid
            ELSE NULL
        END AS parsed_media_id
    FROM redex rx
    JOIN repo r ON r.id = rx.repo_id
    JOIN repo_bookmark rb ON rb.id = r.default_bookmark_id
    WHERE NOT EXISTS (SELECT 1 FROM redex_version rv WHERE rv.script_id = rx.id)
)
SELECT
    v.*,
    CASE WHEN v.format = 'Webassembly' THEN 'index.wasm' ELSE 'index.js' END AS file_name,
    pg_temp.make_uuid_v7_0372(v.created_at, 'redex-rx-change-0372:' || v.redex_id::text) AS media_change_id
FROM raw_rx v
JOIN media md ON md.id = v.parsed_media_id
WHERE md.deleted_at IS NULL OR v.deleted_at IS NULL;

UPDATE media md
SET deleted_at = NULL
FROM _versionless_media_redex v
WHERE md.id = v.parsed_media_id
  AND v.deleted_at IS NULL
  AND md.deleted_at IS NOT NULL;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, entrypoint_id, created_at)
SELECT
    v.media_change_id,
    v.repo_id,
    'Deploy'::change_source,
    ARRAY[v.creator_id],
    v.creator_id,
    v.entry_file_id,
    v.created_at
FROM _versionless_media_redex v;

INSERT INTO repo_change_parent (change_id, parent_change_id, ord)
SELECT
    v.media_change_id,
    v.initial_head_id,
    0::smallint
FROM _versionless_media_redex v;

INSERT INTO repo_change_file (change_id, id, parent_id, name, kind, document_id, snapshot_id, media_id)
SELECT
    v.media_change_id,
    v.entry_file_id,
    NULL,
    v.file_name,
    'Media'::file_kind,
    NULL,
    NULL,
    v.parsed_media_id
FROM _versionless_media_redex v;

-- Update working tree (repo_file & repo_bookmark.head_id/entrypoint_id) from latest version
-- when the latest version (preferring non-deleted) is a Hosted/Remote version with valid media.
CREATE TEMP TABLE _latest_media_working_tree ON COMMIT DROP AS
WITH latest_ver AS (
    SELECT DISTINCT ON (v.redex_id)
        v.redex_id,
        v.repo_id,
        v.bookmark_id,
        v.entry_file_id,
        v.parsed_media_id,
        v.file_name,
        v.media_change_id,
        v.has_valid_media
    FROM _ver_parsed v
    ORDER BY v.redex_id, (v.deleted_at IS NULL) DESC, v.created_at DESC, v.version_id DESC
)
SELECT
    lv.redex_id,
    lv.repo_id,
    lv.bookmark_id,
    lv.entry_file_id,
    lv.parsed_media_id,
    lv.file_name,
    lv.media_change_id
FROM latest_ver lv
WHERE lv.has_valid_media
UNION ALL
SELECT
    v.redex_id,
    v.repo_id,
    v.bookmark_id,
    v.entry_file_id,
    v.parsed_media_id,
    v.file_name,
    v.media_change_id
FROM _versionless_media_redex v;

UPDATE repo_file rf
SET name = lw.file_name,
    kind = 'Media'::file_kind,
    document_id = NULL,
    media_id = lw.parsed_media_id
FROM _latest_media_working_tree lw
WHERE rf.bookmark_id = lw.bookmark_id
  AND rf.id = lw.entry_file_id;

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    lw.entry_file_id,
    lw.bookmark_id,
    NULL,
    lw.file_name,
    'Media'::file_kind,
    NULL,
    lw.parsed_media_id
FROM _latest_media_working_tree lw
WHERE NOT EXISTS (
    SELECT 1
    FROM repo_file rf
    WHERE rf.bookmark_id = lw.bookmark_id
      AND rf.id = lw.entry_file_id
);

UPDATE repo_bookmark rb
SET head_id = lw.media_change_id,
    entrypoint_id = lw.entry_file_id
FROM _latest_media_working_tree lw
WHERE rb.id = lw.bookmark_id;

-- Seed an empty Plain index.js document for any remaining Javascript redex with 0 repo_file rows
-- (e.g. Local or orphaned Hosted/Remote JS redexes). Webassembly redexes with no files stay empty.
CREATE TEMP TABLE _seed_empty_js_doc ON COMMIT DROP AS
SELECT
    rx.id AS redex_id,
    rx.repo_id,
    r.default_bookmark_id AS bookmark_id,
    rx.created_at,
    rx.deleted_at,
    pg_temp.make_uuid_v7_0372(r.created_at, 'redex-empty-doc-0372:' || r.id::text) AS doc_id,
    pg_temp.make_uuid_v7_0372(r.created_at, 'redex-entry-file-0372:' || r.id::text) AS file_id
FROM redex rx
JOIN repo r ON r.id = rx.repo_id
WHERE rx.format = 'Javascript'
  AND NOT EXISTS (
      SELECT 1 FROM repo_file rf WHERE rf.bookmark_id = r.default_bookmark_id
  );

INSERT INTO document (id, kind, repo_id, bookmark_id, read_only, created_at)
SELECT
    s.doc_id,
    'Plain'::document_kind,
    s.repo_id,
    s.bookmark_id,
    (s.deleted_at IS NOT NULL),
    s.created_at
FROM _seed_empty_js_doc s;

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    s.file_id,
    s.bookmark_id,
    NULL,
    'index.js',
    'Document'::file_kind,
    s.doc_id,
    NULL
FROM _seed_empty_js_doc s;

UPDATE repo_bookmark rb
SET entrypoint_id = s.file_id
FROM _seed_empty_js_doc s
WHERE rb.id = s.bookmark_id
  AND rb.entrypoint_id IS NULL;

-- 5. Create redex_deploy and backfill every redex_version with exact per-version change_id
CREATE TABLE redex_deploy (
    id uuid PRIMARY KEY,
    redex_id uuid NOT NULL,
    repo_id uuid NOT NULL,
    change_id uuid NOT NULL,
    format text NOT NULL CHECK (format IN ('Javascript', 'Webassembly')),
    metadata jsonb NOT NULL CHECK (jsonb_typeof(metadata) = 'object'),
    status jsonb NOT NULL CHECK (jsonb_typeof(status) = 'object'),
    handlers jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(handlers) = 'array'),
    creator_id uuid NOT NULL REFERENCES usr(id),
    created_at timestamp NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'),
    deleted_at timestamp,
    UNIQUE (redex_id, id),
    FOREIGN KEY (redex_id, repo_id) REFERENCES redex(id, repo_id) ON DELETE CASCADE,
    FOREIGN KEY (repo_id, change_id) REFERENCES repo_change(repo_id, id) ON DELETE CASCADE
);

WITH resolved_deploys AS (
    SELECT
        v.version_id,
        v.redex_id,
        v.repo_id,
        v.fmt,
        v.data,
        v.legacy_status,
        v.cached_inputs,
        v.creator_id,
        v.created_at,
        v.deleted_at,
        v.has_valid_media AS has_proven_snapshot,
        CASE
            WHEN v.has_valid_media THEN v.media_change_id
            ELSE COALESCE(
                (
                    SELECT rc.id
                    FROM repo_change rc
                    WHERE rc.repo_id = v.repo_id
                      AND rc.source = 'Initial'::change_source
                    ORDER BY rc.created_at ASC, rc.id ASC
                    LIMIT 1
                ),
                rb.head_id
            )
        END AS resolved_change_id
    FROM _ver_parsed v
    JOIN repo_bookmark rb ON rb.id = v.bookmark_id
),
checked_deploys AS (
    SELECT
        rd.*,
        EXISTS (
            SELECT 1
            FROM repo_change_file rcf
            WHERE rcf.change_id = rd.resolved_change_id
              AND rcf.kind <> 'Directory'::file_kind
        ) AS has_non_empty_files
    FROM resolved_deploys rd
)
INSERT INTO redex_deploy (
    id, redex_id, repo_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
)
SELECT
    cd.version_id,
    cd.redex_id,
    cd.repo_id,
    cd.resolved_change_id,
    cd.fmt,
    CASE
        WHEN jsonb_typeof(cd.data->'metadata') = 'object' THEN cd.data->'metadata'
        ELSE jsonb_build_object('name', 'unnamed', 'authors', '[]'::jsonb)
    END,
    CASE
        WHEN cd.legacy_status = 'Valid' AND cd.has_proven_snapshot AND cd.has_non_empty_files THEN '{"type":"Valid"}'::jsonb
        WHEN cd.legacy_status = 'Invalid' THEN
            '{"type":"Invalid","code":"INVALID","message":"Migrated invalid version"}'::jsonb
        WHEN NOT cd.has_proven_snapshot OR NOT cd.has_non_empty_files THEN
            '{"type":"Invalid","code":"NEEDS_REDEPLOY","message":"Legacy version has no proven frozen snapshot; redeploy from editor"}'::jsonb
        ELSE '{"type":"Processing"}'::jsonb
    END,
    CASE
        WHEN jsonb_typeof(cd.cached_inputs) = 'array' THEN cd.cached_inputs
        ELSE '[]'::jsonb
    END,
    cd.creator_id,
    cd.created_at,
    cd.deleted_at
FROM checked_deploys cd;

-- 6. Migrate media_link rows so gc_media.sql never deletes migrated redex media blobs
INSERT INTO media_link (media_id, target_id, link_type)
SELECT DISTINCT rcf.media_id, rc.repo_id, 'Repo'::media_link_type
FROM repo_change_file rcf
JOIN repo_change rc ON rc.id = rcf.change_id
JOIN repo r ON r.id = rc.repo_id
WHERE r.owner_kind = 'Redex'::repo_owner_kind
  AND rcf.media_id IS NOT NULL
UNION
SELECT DISTINCT rf.media_id, rb.repo_id, 'Repo'::media_link_type
FROM repo_file rf
JOIN repo_bookmark rb ON rb.id = rf.bookmark_id
JOIN repo r ON r.id = rb.repo_id
WHERE r.owner_kind = 'Redex'::repo_owner_kind
  AND rf.media_id IS NOT NULL
ON CONFLICT (media_id, target_id, link_type) DO UPDATE SET deleted_at = NULL;

INSERT INTO media_link (media_id, target_id, link_type)
SELECT DISTINCT ml.media_id, rx.repo_id, 'Repo'::media_link_type
FROM media_link ml
JOIN redex rx ON rx.id = ml.target_id
WHERE ml.link_type = 'Script'::media_link_type
  AND ml.deleted_at IS NULL
UNION
SELECT DISTINCT ml.media_id, rx.repo_id, 'Repo'::media_link_type
FROM media_link ml
JOIN redex_version rv ON rv.version_id = ml.target_id
JOIN redex rx ON rx.id = rv.script_id
WHERE ml.link_type = 'ScriptVersion'::media_link_type
  AND ml.deleted_at IS NULL
ON CONFLICT (media_id, target_id, link_type) DO UPDATE SET deleted_at = NULL;

DELETE FROM media_link
WHERE link_type IN ('Script'::media_link_type, 'ScriptVersion'::media_link_type);

-- Flush deferred FK trigger events before DDL / index creation
SET CONSTRAINTS ALL IMMEDIATE;

-- 7. Update redex_eval, normalize legacy script* column/index/constraint names to redex*,
--    and add missing FK/pagination/media-GC indexes.
ALTER TABLE redex_eval DROP CONSTRAINT IF EXISTS redex_eval_redex_version_id_fkey;
ALTER TABLE redex_eval RENAME COLUMN script_id TO redex_id;
ALTER TABLE redex_eval RENAME COLUMN redex_version_id TO deploy_id;

ALTER TABLE redex_eval
    ADD CONSTRAINT redex_eval_deploy_id_fkey
    FOREIGN KEY (redex_id, deploy_id) REFERENCES redex_deploy(redex_id, id) ON DELETE CASCADE;

-- Drop inverted legacy partial index (0317 indexed deleted_at IS NOT NULL)
DROP INDEX IF EXISTS idx_script_not_deleted;
ALTER INDEX IF EXISTS idx_script_channel RENAME TO idx_redex_channel;
ALTER INDEX IF EXISTS idx_script_run_script_id RENAME TO idx_redex_eval_redex_id;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_pkey' AND conrelid = 'redex'::regclass) THEN
        ALTER TABLE redex RENAME CONSTRAINT script_pkey TO redex_pkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_channel_id_fkey' AND conrelid = 'redex'::regclass) THEN
        ALTER TABLE redex RENAME CONSTRAINT script_channel_id_fkey TO redex_channel_id_fkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_creator_id_fkey' AND conrelid = 'redex'::regclass) THEN
        ALTER TABLE redex RENAME CONSTRAINT script_creator_id_fkey TO redex_creator_id_fkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_run_pkey' AND conrelid = 'redex_eval'::regclass) THEN
        ALTER TABLE redex_eval RENAME CONSTRAINT script_run_pkey TO redex_eval_pkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_run_script_id_fkey' AND conrelid = 'redex_eval'::regclass) THEN
        ALTER TABLE redex_eval RENAME CONSTRAINT script_run_script_id_fkey TO redex_eval_redex_id_fkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_log_pkey' AND conrelid = 'redex_log'::regclass) THEN
        ALTER TABLE redex_log RENAME CONSTRAINT script_log_pkey TO redex_log_pkey;
    END IF;
    IF EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'script_log_run_id_fkey' AND conrelid = 'redex_log'::regclass) THEN
        ALTER TABLE redex_log RENAME CONSTRAINT script_log_run_id_fkey TO redex_log_run_id_fkey;
    END IF;
END $$;

CREATE INDEX idx_redex_channel_active
    ON redex (channel_id, id DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_redex_deploy_redex_latest
    ON redex_deploy (redex_id, created_at DESC, id DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_redex_deploy_redex_latest_valid
    ON redex_deploy (redex_id, created_at DESC, id DESC)
    WHERE deleted_at IS NULL AND status->>'type' = 'Valid';

CREATE INDEX idx_redex_deploy_redex_id_active
    ON redex_deploy (redex_id, id DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_redex_deploy_change_id
    ON redex_deploy (change_id);

CREATE INDEX idx_redex_eval_deploy_id
    ON redex_eval (deploy_id);

-- 8. Mandatory pre-drop invariant checks before removing legacy redex_version and redex.data
DO $$
DECLARE
    missing_deploys bigint;
    unlinked_media bigint;
    broken_valid_deploys bigint;
    unproven_valid_deploys bigint;
BEGIN
    SELECT count(*) INTO missing_deploys
    FROM redex_version rv
    WHERE NOT EXISTS (SELECT 1 FROM redex_deploy d WHERE d.id = rv.version_id);
    IF missing_deploys > 0 THEN
        RAISE EXCEPTION 'Migration 0372 abort: % redex_version rows were not migrated to redex_deploy', missing_deploys;
    END IF;

    SELECT count(*) INTO unlinked_media
    FROM (
        SELECT rcf.media_id, rc.repo_id
        FROM repo_change_file rcf
        JOIN repo_change rc ON rc.id = rcf.change_id
        JOIN repo r ON r.id = rc.repo_id
        WHERE r.owner_kind = 'Redex'::repo_owner_kind
          AND rcf.media_id IS NOT NULL
        UNION
        SELECT rf.media_id, rb.repo_id
        FROM repo_file rf
        JOIN repo_bookmark rb ON rb.id = rf.bookmark_id
        JOIN repo r ON r.id = rb.repo_id
        WHERE r.owner_kind = 'Redex'::repo_owner_kind
          AND rf.media_id IS NOT NULL
    ) m
    WHERE NOT EXISTS (
        SELECT 1 FROM media_link ml
        WHERE ml.media_id = m.media_id
          AND ml.target_id = m.repo_id
          AND ml.link_type = 'Repo'::media_link_type
          AND ml.deleted_at IS NULL
    );
    IF unlinked_media > 0 THEN
        RAISE EXCEPTION 'Migration 0372 abort: % migrated redex media files lack active Repo media_link', unlinked_media;
    END IF;

    SELECT count(*) INTO broken_valid_deploys
    FROM redex_deploy d
    WHERE d.deleted_at IS NULL
      AND d.status->>'type' = 'Valid'
      AND NOT EXISTS (
          SELECT 1 FROM repo_change_file rcf
          WHERE rcf.change_id = d.change_id AND rcf.kind <> 'Directory'::file_kind
      );
    IF broken_valid_deploys > 0 THEN
        RAISE EXCEPTION 'Migration 0372 abort: % Valid deploys point to empty repo_change_file sets', broken_valid_deploys;
    END IF;

    SELECT count(*) INTO unproven_valid_deploys
    FROM redex_deploy d
    JOIN redex_version rv ON rv.version_id = d.id
    WHERE d.deleted_at IS NULL
      AND d.status->>'type' = 'Valid'
      AND NOT (
          (rv.data->'location'->>'type') IN ('Hosted', 'Remote')
          AND EXISTS (
              SELECT 1 FROM repo_change_file rcf
              WHERE rcf.change_id = d.change_id
                AND rcf.kind = 'Media'::file_kind
                AND rcf.media_id::text = lower(rv.data->'location'->'media'->>'id')
          )
      );
    IF unproven_valid_deploys > 0 THEN
        RAISE EXCEPTION 'Migration 0372 abort: % Valid deploys lack a proven frozen source matching redex_version', unproven_valid_deploys;
    END IF;
END $$;

DROP TABLE redex_version;
ALTER TABLE redex DROP COLUMN data;
DROP FUNCTION pg_temp.make_uuid_v7_0372(timestamp, text);
