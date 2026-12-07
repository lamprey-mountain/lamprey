-- Unified document & repo version-control schema
-- Preserves existing prose documents, branches, snapshots, trailing updates, tags,
-- and adds a temporary single-file repo bridge for existing Document-backed redexes.

CREATE TYPE document_kind AS ENUM ('Prose', 'Plain');
CREATE TYPE repo_kind AS ENUM ('Prose', 'Files');
CREATE TYPE repo_owner_kind AS ENUM ('Channel', 'Redex');
CREATE TYPE bookmark_state AS ENUM ('Active', 'Merged', 'Pinned');
CREATE TYPE file_kind AS ENUM ('Document', 'Media', 'Directory');
CREATE TYPE change_source AS ENUM ('Initial', 'Auto', 'Manual', 'Fork', 'Sync', 'Merge', 'Deploy');

ALTER TYPE media_link_type RENAME VALUE 'Document' TO 'Repo';

-- Rename legacy snapshot table so we can create the new `document_snapshot` table cleanly
ALTER TABLE document_snapshot RENAME TO legacy_document_snapshot;

-- ===== Core Tables =====

CREATE TABLE repo (
    id uuid PRIMARY KEY,
    kind repo_kind NOT NULL,
    owner_kind repo_owner_kind NOT NULL,
    owner_channel_id uuid NOT NULL REFERENCES channel(id) ON DELETE CASCADE,
    owner_redex_id uuid REFERENCES redex(id) ON DELETE CASCADE,
    default_bookmark_id uuid NOT NULL,
    created_at timestamp NOT NULL DEFAULT now(),
    CHECK (
        (owner_kind = 'Channel' AND owner_redex_id IS NULL) OR
        (owner_kind = 'Redex' AND owner_redex_id IS NOT NULL)
    )
);

CREATE INDEX idx_repo_owner_channel ON repo(owner_channel_id);
CREATE INDEX idx_repo_owner_redex ON repo(owner_redex_id) WHERE owner_redex_id IS NOT NULL;

CREATE TABLE repo_change (
    id uuid PRIMARY KEY,
    repo_id uuid NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
    source change_source NOT NULL,
    authors uuid[] NOT NULL DEFAULT '{}',
    creator_id uuid,
    summary text,
    auto_summary text,
    description text,
    auto_description text,
    stat_added bigint NOT NULL DEFAULT 0,
    stat_removed bigint NOT NULL DEFAULT 0,
    entrypoint_id uuid,
    created_at timestamp NOT NULL DEFAULT now()
);

CREATE INDEX idx_repo_change_repo_id ON repo_change(repo_id, id DESC);

CREATE TABLE repo_change_parent (
    change_id uuid NOT NULL REFERENCES repo_change(id) ON DELETE CASCADE,
    parent_change_id uuid NOT NULL REFERENCES repo_change(id) ON DELETE CASCADE,
    ord smallint NOT NULL,
    PRIMARY KEY (change_id, ord)
);

CREATE INDEX idx_repo_change_parent_parent ON repo_change_parent(parent_change_id);

CREATE TABLE repo_bookmark (
    id uuid PRIMARY KEY,
    repo_id uuid NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
    creator_id uuid NOT NULL,
    name text,
    auto_name text,
    description text,
    auto_description text,
    head_id uuid NOT NULL REFERENCES repo_change(id) DEFERRABLE INITIALLY DEFERRED,
    parent_id uuid REFERENCES repo_bookmark(id) ON DELETE SET NULL,
    private boolean NOT NULL DEFAULT false,
    state bookmark_state NOT NULL DEFAULT 'Active',
    entrypoint_id uuid,
    thread_id uuid REFERENCES channel(id) ON DELETE SET NULL,
    created_at timestamp NOT NULL DEFAULT now(),
    deleted_at timestamp
);

CREATE INDEX idx_repo_bookmark_repo_active ON repo_bookmark(repo_id, id) WHERE deleted_at IS NULL;
CREATE INDEX idx_repo_bookmark_head ON repo_bookmark(head_id) WHERE deleted_at IS NULL;

ALTER TABLE repo
    ADD CONSTRAINT repo_default_bookmark_id_fkey
    FOREIGN KEY (default_bookmark_id) REFERENCES repo_bookmark(id)
    DEFERRABLE INITIALLY DEFERRED;

CREATE TABLE document (
    id uuid PRIMARY KEY,
    kind document_kind NOT NULL,
    repo_id uuid NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
    bookmark_id uuid NOT NULL REFERENCES repo_bookmark(id) ON DELETE CASCADE,
    read_only boolean NOT NULL DEFAULT false,
    created_at timestamp NOT NULL DEFAULT now()
);

CREATE INDEX idx_document_repo ON document(repo_id);
CREATE INDEX idx_document_bookmark ON document(bookmark_id);

CREATE TABLE document_snapshot (
    id uuid PRIMARY KEY,
    document_id uuid NOT NULL REFERENCES document(id) ON DELETE CASCADE,
    snapshot bytea NOT NULL,
    created_at timestamp NOT NULL DEFAULT now()
);

CREATE INDEX idx_document_snapshot_doc_id ON document_snapshot(document_id, id DESC);

CREATE TABLE repo_file (
    id uuid NOT NULL,
    bookmark_id uuid NOT NULL REFERENCES repo_bookmark(id) ON DELETE CASCADE,
    parent_id uuid,
    name text NOT NULL,
    kind file_kind NOT NULL,
    document_id uuid UNIQUE REFERENCES document(id) DEFERRABLE INITIALLY DEFERRED,
    media_id uuid REFERENCES media(id),
    PRIMARY KEY (bookmark_id, id),
    FOREIGN KEY (bookmark_id, parent_id) REFERENCES repo_file(bookmark_id, id) ON DELETE CASCADE,
    UNIQUE NULLS NOT DISTINCT (bookmark_id, parent_id, name),
    CHECK (
        (kind = 'Document'  AND document_id IS NOT NULL AND media_id IS NULL) OR
        (kind = 'Media'     AND media_id IS NOT NULL    AND document_id IS NULL) OR
        (kind = 'Directory' AND document_id IS NULL     AND media_id IS NULL)
    )
);

CREATE INDEX idx_repo_file_bookmark_parent ON repo_file(bookmark_id, parent_id);

CREATE TABLE repo_change_file (
    change_id uuid NOT NULL REFERENCES repo_change(id) ON DELETE CASCADE,
    id uuid NOT NULL,
    parent_id uuid,
    name text NOT NULL,
    kind file_kind NOT NULL,
    document_id uuid REFERENCES document(id) DEFERRABLE INITIALLY DEFERRED,
    snapshot_id uuid REFERENCES document_snapshot(id) DEFERRABLE INITIALLY DEFERRED,
    media_id uuid REFERENCES media(id),
    PRIMARY KEY (change_id, id),
    CHECK (
        (kind = 'Document'  AND document_id IS NOT NULL AND snapshot_id IS NOT NULL AND media_id IS NULL) OR
        (kind = 'Media'     AND media_id IS NOT NULL    AND document_id IS NULL     AND snapshot_id IS NULL) OR
        (kind = 'Directory' AND document_id IS NULL     AND snapshot_id IS NULL     AND media_id IS NULL)
    )
);

CREATE INDEX idx_repo_change_file_file ON repo_change_file(id, change_id);
CREATE INDEX idx_repo_change_file_snapshot ON repo_change_file(snapshot_id) WHERE snapshot_id IS NOT NULL;

-- Temporary staging table for any uncompacted trailing updates from legacy `document_update`
-- where seq > latest migrated snapshot seq. Drained and deleted on first document load.
CREATE TABLE document_legacy_update (
    document_id uuid NOT NULL REFERENCES document(id) ON DELETE CASCADE,
    seq int NOT NULL,
    data bytea NOT NULL,
    PRIMARY KEY (document_id, seq)
);

-- ===== Backfill Existing Data =====

-- Session-local helper to synthesize valid time-ordered UUIDv7s during backfill
CREATE FUNCTION pg_temp.make_uuid_v7(ts timestamp, salt text) RETURNS uuid AS $$
DECLARE
    ms bigint;
    hex_ms text;
    h text;
BEGIN
    ms := GREATEST(0, floor(extract(epoch FROM ts) * 1000)::bigint);
    hex_ms := lpad(to_hex(ms), 12, '0');
    h := md5(salt || ':' || ms::text || ':' || random()::text);
    RETURN (
        substring(hex_ms, 1, 8) || '-' ||
        substring(hex_ms, 9, 4) || '-' ||
        '7' || substring(h, 1, 3) || '-' ||
        '8' || substring(h, 4, 3) || '-' ||
        substring(h, 7, 12)
    )::uuid;
END;
$$ LANGUAGE plpgsql VOLATILE;

CREATE TEMP TABLE _backfill_init_change (
    repo_id uuid PRIMARY KEY,
    change_id uuid NOT NULL
) ON COMMIT DROP;

-- 1. Ensure every Document channel has a channel_document row and add repo_id
INSERT INTO channel_document (channel_id)
SELECT id FROM channel WHERE type = 'Document'
ON CONFLICT (channel_id) DO NOTHING;

ALTER TABLE channel_document ADD COLUMN repo_id uuid REFERENCES repo(id) ON DELETE CASCADE;

-- 2. Backfill Prose repos for all channel_document rows
WITH doc_channels AS (
    SELECT
        cd.channel_id,
        c.creator_id,
        COALESCE(extract_timestamp_from_uuid_v7(c.id), now()::timestamp) AS created_at,
        COALESCE(
            (
                SELECT db.id
                FROM document_branch db
                WHERE db.document_id = cd.channel_id
                ORDER BY db.is_default DESC, (db.state = 'Active'::branch_state) DESC, db.created_at ASC
                LIMIT 1
            ),
            cd.channel_id
        ) AS default_bookmark_id
    FROM channel_document cd
    JOIN channel c ON c.id = cd.channel_id
)
INSERT INTO repo (id, kind, owner_kind, owner_channel_id, owner_redex_id, default_bookmark_id, created_at)
SELECT
    channel_id,
    'Prose'::repo_kind,
    'Channel'::repo_owner_kind,
    channel_id,
    NULL,
    default_bookmark_id,
    created_at
FROM doc_channels;

UPDATE channel_document SET repo_id = channel_id;
ALTER TABLE channel_document ALTER COLUMN repo_id SET NOT NULL;

-- Create one empty Initial change per prose repo
INSERT INTO _backfill_init_change (repo_id, change_id)
SELECT
    r.id,
    pg_temp.make_uuid_v7(r.created_at - interval '1 millisecond', 'init:' || r.id::text)
FROM repo r
WHERE r.kind = 'Prose';

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, created_at)
SELECT
    ic.change_id,
    r.id,
    'Initial'::change_source,
    '{}'::uuid[],
    c.creator_id,
    r.created_at
FROM _backfill_init_change ic
JOIN repo r ON r.id = ic.repo_id
JOIN channel c ON c.id = r.owner_channel_id;

-- Backfill existing prose document_branch rows into repo_bookmark, document, repo_file
INSERT INTO repo_bookmark (
    id, repo_id, creator_id, name, head_id, parent_id, private, state, created_at, deleted_at
)
SELECT
    db.id,
    r.id,
    db.creator_id,
    db.name,
    ic.change_id,
    NULL,
    db.private,
    CASE
        WHEN db.id = r.default_bookmark_id THEN 'Active'::bookmark_state
        WHEN db.state = 'Merged'::branch_state THEN 'Merged'::bookmark_state
        ELSE 'Active'::bookmark_state
    END,
    db.created_at,
    CASE
        WHEN db.id <> r.default_bookmark_id AND db.state = 'Closed'::branch_state THEN now()::timestamp
        ELSE NULL
    END
FROM document_branch db
JOIN repo r ON r.id = db.document_id AND r.kind = 'Prose'
JOIN _backfill_init_change ic ON ic.repo_id = r.id;

-- Ensure prose channels with no legacy document_branch row still get their default bookmark
INSERT INTO repo_bookmark (
    id, repo_id, creator_id, head_id, private, state, created_at
)
SELECT
    r.default_bookmark_id,
    r.id,
    c.creator_id,
    ic.change_id,
    false,
    'Active'::bookmark_state,
    r.created_at
FROM repo r
JOIN channel c ON c.id = r.owner_channel_id
JOIN _backfill_init_change ic ON ic.repo_id = r.id
WHERE r.kind = 'Prose'
  AND NOT EXISTS (SELECT 1 FROM repo_bookmark rb WHERE rb.id = r.default_bookmark_id);

-- Wire parent_id between migrated prose bookmarks
UPDATE repo_bookmark rb
SET parent_id = db.parent_branch_id
FROM document_branch db
WHERE rb.id = db.id
  AND db.parent_branch_id IS NOT NULL
  AND db.parent_branch_id <> rb.id
  AND EXISTS (
      SELECT 1 FROM repo_bookmark p
      WHERE p.id = db.parent_branch_id AND p.repo_id = rb.repo_id
  );

-- Create one Prose document + root repo_file per migrated prose bookmark
INSERT INTO document (id, kind, repo_id, bookmark_id, read_only, created_at)
SELECT
    rb.id,
    'Prose'::document_kind,
    rb.repo_id,
    rb.id,
    (rb.state <> 'Active'::bookmark_state OR rb.deleted_at IS NOT NULL),
    rb.created_at
FROM repo_bookmark rb
JOIN repo r ON r.id = rb.repo_id
WHERE r.kind = 'Prose';

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    rb.repo_id,
    rb.id,
    NULL,
    '',
    'Document'::file_kind,
    rb.id,
    NULL
FROM repo_bookmark rb
JOIN repo r ON r.id = rb.repo_id
WHERE r.kind = 'Prose'
  AND rb.deleted_at IS NULL;

-- 3. Temporary single-file repo bridge for existing Document-backed redexes
WITH doc_redexes AS (
    SELECT id, channel_id, creator_id, created_at, deleted_at
    FROM redex
    WHERE data->'location'->>'type' = 'Document'
)
INSERT INTO repo (id, kind, owner_kind, owner_channel_id, owner_redex_id, default_bookmark_id, created_at)
SELECT
    id,
    'Files'::repo_kind,
    'Redex'::repo_owner_kind,
    channel_id,
    id,
    id,
    created_at
FROM doc_redexes
ON CONFLICT (id) DO NOTHING;

INSERT INTO _backfill_init_change (repo_id, change_id)
SELECT
    r.id,
    pg_temp.make_uuid_v7(r.created_at - interval '1 millisecond', 'init-redex:' || r.id::text)
FROM repo r
WHERE r.owner_kind = 'Redex'
ON CONFLICT (repo_id) DO NOTHING;

INSERT INTO repo_change (id, repo_id, source, authors, creator_id, created_at)
SELECT
    ic.change_id,
    r.id,
    'Initial'::change_source,
    '{}'::uuid[],
    rx.creator_id,
    r.created_at
FROM _backfill_init_change ic
JOIN repo r ON r.id = ic.repo_id AND r.owner_kind = 'Redex'
JOIN redex rx ON rx.id = r.owner_redex_id;

INSERT INTO repo_bookmark (
    id, repo_id, creator_id, head_id, private, state, entrypoint_id, created_at, deleted_at
)
SELECT
    rx.id,
    r.id,
    rx.creator_id,
    ic.change_id,
    false,
    'Active'::bookmark_state,
    rx.id,
    rx.created_at,
    rx.deleted_at
FROM redex rx
JOIN repo r ON r.owner_redex_id = rx.id
JOIN _backfill_init_change ic ON ic.repo_id = r.id;

INSERT INTO document (id, kind, repo_id, bookmark_id, read_only, created_at)
SELECT
    rb.id,
    'Plain'::document_kind,
    rb.repo_id,
    rb.id,
    (rb.deleted_at IS NOT NULL),
    rb.created_at
FROM repo_bookmark rb
JOIN repo r ON r.id = rb.repo_id
WHERE r.owner_kind = 'Redex';

INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
SELECT
    rb.repo_id,
    rb.id,
    NULL,
    'index.js',
    'Document'::file_kind,
    rb.id,
    NULL
FROM repo_bookmark rb
JOIN repo r ON r.id = rb.repo_id
WHERE r.owner_kind = 'Redex';

-- 4. Migrate legacy_document_snapshot -> document_snapshot + repo_change + repo_change_parent + repo_change_file
INSERT INTO document_snapshot (id, document_id, snapshot, created_at)
SELECT
    s.id,
    s.branch_id,
    s.snapshot,
    s.created_at
FROM legacy_document_snapshot s
JOIN document d ON d.id = s.branch_id;

CREATE TEMP TABLE _backfill_snap_change ON COMMIT DROP AS
WITH ordered_snaps AS (
    SELECT
        s.id AS snapshot_id,
        s.branch_id,
        d.repo_id,
        r.kind AS repo_kind,
        s.seq,
        s.created_at,
        LAG(s.seq, 1, -1) OVER (PARTITION BY s.branch_id ORDER BY s.seq ASC, s.id ASC) AS prev_seq,
        ROW_NUMBER() OVER (PARTITION BY s.branch_id ORDER BY s.seq ASC, s.id ASC) AS rn,
        pg_temp.make_uuid_v7(s.created_at, 'snap:' || s.id::text) AS change_id
    FROM legacy_document_snapshot s
    JOIN document d ON d.id = s.branch_id
    JOIN repo r ON r.id = d.repo_id
)
SELECT
    os.snapshot_id,
    os.branch_id,
    os.repo_id,
    os.repo_kind,
    os.seq,
    os.prev_seq,
    os.rn,
    os.created_at,
    os.change_id,
    LAG(os.change_id) OVER (PARTITION BY os.branch_id ORDER BY os.rn ASC) AS prev_change_id,
    COALESCE(
        (
            SELECT array_agg(DISTINCT u.author_id)
            FROM document_update u
            WHERE u.branch_id = os.branch_id
              AND u.seq > os.prev_seq
              AND u.seq <= os.seq
        ),
        '{}'::uuid[]
    ) AS authors,
    COALESCE(
        (
            SELECT SUM(COALESCE(u.stat_added, 0))::bigint
            FROM document_update u
            WHERE u.branch_id = os.branch_id
              AND u.seq > os.prev_seq
              AND u.seq <= os.seq
        ),
        0::bigint
    ) AS stat_added,
    COALESCE(
        (
            SELECT SUM(COALESCE(u.stat_removed, 0))::bigint
            FROM document_update u
            WHERE u.branch_id = os.branch_id
              AND u.seq > os.prev_seq
              AND u.seq <= os.seq
        ),
        0::bigint
    ) AS stat_removed
FROM ordered_snaps os;

INSERT INTO repo_change (
    id, repo_id, source, authors, creator_id, stat_added, stat_removed, entrypoint_id, created_at
)
SELECT
    sc.change_id,
    sc.repo_id,
    'Auto'::change_source,
    sc.authors,
    NULL,
    sc.stat_added,
    sc.stat_removed,
    CASE WHEN sc.repo_kind = 'Files' THEN sc.repo_id ELSE NULL END,
    sc.created_at
FROM _backfill_snap_change sc;

-- Link parent changes (previous snapshot on same branch, or parent branch snapshot at parent_seq, or repo Initial change)
INSERT INTO repo_change_parent (change_id, parent_change_id, ord)
SELECT
    sc.change_id,
    COALESCE(
        sc.prev_change_id,
        (
            SELECT psc.change_id
            FROM document_branch db
            JOIN _backfill_snap_change psc ON psc.branch_id = db.parent_branch_id
            WHERE db.id = sc.branch_id
              AND db.parent_branch_id IS NOT NULL
              AND (db.parent_seq IS NULL OR psc.seq <= db.parent_seq)
            ORDER BY psc.seq DESC, psc.rn DESC
            LIMIT 1
        ),
        ic.change_id
    ),
    0::smallint
FROM _backfill_snap_change sc
JOIN _backfill_init_change ic ON ic.repo_id = sc.repo_id;

INSERT INTO repo_change_file (
    change_id, id, parent_id, name, kind, document_id, snapshot_id, media_id
)
SELECT
    sc.change_id,
    sc.repo_id,
    NULL,
    CASE WHEN sc.repo_kind = 'Files' THEN 'index.js' ELSE '' END,
    'Document'::file_kind,
    sc.branch_id,
    sc.snapshot_id,
    NULL
FROM _backfill_snap_change sc;

-- Advance each migrated bookmark's head_id to its latest snapshot change
UPDATE repo_bookmark rb
SET head_id = latest.change_id
FROM (
    SELECT DISTINCT ON (branch_id) branch_id, change_id
    FROM _backfill_snap_change
    ORDER BY branch_id, seq DESC, rn DESC
) latest
WHERE rb.id = latest.branch_id;

-- 5. Preserve any trailing uncompacted document_update rows (seq > latest migrated snapshot seq)
INSERT INTO document_legacy_update (document_id, seq, data)
SELECT
    u.branch_id,
    u.seq,
    u.data
FROM document_update u
JOIN document d ON d.id = u.branch_id
WHERE u.seq > COALESCE(
    (SELECT MAX(s.seq) FROM legacy_document_snapshot s WHERE s.branch_id = u.branch_id),
    -1
);

-- 6. Migrate document_tag -> Pinned repo_bookmark rows
INSERT INTO repo_bookmark (
    id, repo_id, creator_id, name, description, head_id, parent_id, private, state, created_at
)
SELECT
    t.id,
    rb.repo_id,
    COALESCE(t.creator_id, rb.creator_id),
    t.summary,
    t.description,
    COALESCE(
        (
            SELECT sc.change_id
            FROM _backfill_snap_change sc
            WHERE sc.branch_id = t.branch_id
              AND sc.seq <= t.revision_seq
            ORDER BY sc.seq DESC, sc.rn DESC
            LIMIT 1
        ),
        rb.head_id
    ),
    rb.id,
    rb.private,
    'Pinned'::bookmark_state,
    t.created_at
FROM document_tag t
JOIN repo_bookmark rb ON rb.id = t.branch_id
ON CONFLICT (id) DO NOTHING;

-- 7. Convert channel_document.published_revision from text to jsonb BookmarkSource
ALTER TABLE channel_document ADD COLUMN published_revision_json jsonb;

UPDATE channel_document cd
SET published_revision_json = CASE
    WHEN cd.published_revision IS NULL THEN NULL
    WHEN split_part(cd.published_revision, '@', 1) ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' THEN
        CASE
            WHEN position('@' in cd.published_revision) > 0
                 AND split_part(cd.published_revision, '@', 2) ~ '^[0-9]+$'
                 AND EXISTS (
                     SELECT 1
                     FROM _backfill_snap_change sc
                     WHERE sc.branch_id = split_part(cd.published_revision, '@', 1)::uuid
                       AND sc.seq <= split_part(cd.published_revision, '@', 2)::bigint
                 )
            THEN jsonb_build_object(
                'type', 'Change',
                'change_id', (
                    SELECT sc.change_id
                    FROM _backfill_snap_change sc
                    WHERE sc.branch_id = split_part(cd.published_revision, '@', 1)::uuid
                      AND sc.seq <= split_part(cd.published_revision, '@', 2)::bigint
                    ORDER BY sc.seq DESC, sc.rn DESC
                    LIMIT 1
                )
            )
            WHEN EXISTS (
                SELECT 1
                FROM repo_bookmark rb
                WHERE rb.id = split_part(cd.published_revision, '@', 1)::uuid
            )
            THEN jsonb_build_object(
                'type', 'Bookmark',
                'bookmark_id', split_part(cd.published_revision, '@', 1)::uuid
            )
            ELSE NULL
        END
    ELSE NULL
END;

ALTER TABLE channel_document DROP COLUMN published_revision;
ALTER TABLE channel_document RENAME COLUMN published_revision_json TO published_revision;

-- ===== Drop Legacy Tables & Types =====

DROP TABLE document_tag;
DROP TABLE document_update;
DROP TABLE legacy_document_snapshot;
DROP TABLE document_branch;
DROP TYPE branch_state;

-- ===== Channel Document JSON View =====

CREATE VIEW channel_document_data AS
SELECT
    cd.channel_id,
    jsonb_build_object(
        'repo_id', cd.repo_id,
        'default_bookmark_id', r.default_bookmark_id,
        'default_document_id', rf.document_id,
        'draft', cd.draft,
        'archived', CASE WHEN cd.archived_at IS NOT NULL THEN jsonb_build_object(
            'archived_at', to_char(cd.archived_at, 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'reason', cd.archived_reason
        ) ELSE NULL END,
        'template', cd.template,
        'slug', cd.slug,
        'published', CASE WHEN cd.published_at IS NOT NULL AND cd.published_revision IS NOT NULL THEN jsonb_build_object(
            'time', to_char(cd.published_at, 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'revision', cd.published_revision,
            'unlisted', coalesce(cd.published_unlisted, false)
        ) ELSE NULL END
    ) AS data
FROM channel_document cd
JOIN repo r ON r.id = cd.repo_id
JOIN repo_file rf ON rf.bookmark_id = r.default_bookmark_id AND rf.parent_id IS NULL;
