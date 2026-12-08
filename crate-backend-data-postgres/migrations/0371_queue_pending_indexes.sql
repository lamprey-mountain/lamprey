-- Partial indexes for pending queue rows to avoid table scans under polling

CREATE INDEX email_queue_pending_idx
    ON email_queue (created_at)
    WHERE status = 'pending' OR (status = 'failed' AND retries < 5);

CREATE INDEX harvest_pending_idx
    ON harvest (queued_at)
    WHERE claimed_at IS NULL AND finished_at IS NULL;

DROP INDEX IF EXISTS url_embed_queue_pending_idx;
CREATE INDEX url_embed_queue_pending_idx
    ON url_embed_queue (created_at)
    WHERE claimed_at IS NULL AND finished_at IS NULL;

CREATE INDEX inbox_unpushed_idx
    ON inbox (added_at)
    WHERE pushed_at IS NULL AND read_at IS NULL;
