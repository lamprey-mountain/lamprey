-- One pass over public posts for all requested threads. Aggregate before
-- joining members: posts by people who left still count, but they shouldn't
-- be shown as participants. UUIDv7 order matches message pagination. Postgres
-- doesn't have min/max(uuid); use bytewise order on canonical UUID strings.
WITH posts AS (
    SELECT m.channel_id, m.author_id, count(*) AS n,
           min(m.id::text COLLATE "C") AS first_id,
           max(m.id::text COLLATE "C") AS last_id
    FROM message m
    JOIN message_version mv ON mv.version_id = m.latest_version_id
    WHERE m.channel_id = ANY($1::uuid[])
      AND m.deleted_at IS NULL AND m.removed_at IS NULL AND NOT m.ephemeral
      AND mv.type IN ('DefaultMarkdown', 'ThreadInitial')
    GROUP BY m.channel_id, m.author_id
), totals AS (
    SELECT channel_id, sum(n)::bigint AS n,
           min(first_id)::uuid AS first_id, max(last_id)::uuid AS last_id
    FROM posts GROUP BY channel_id
), ranked AS (
    SELECT tm.channel_id, tm.user_id, tm.joined_at,
           row_number() OVER (PARTITION BY tm.channel_id ORDER BY
               p.n DESC NULLS LAST, p.last_id DESC NULLS LAST,
               tm.joined_at DESC, tm.user_id) AS rank
    FROM thread_member tm
    LEFT JOIN posts p ON p.channel_id = tm.channel_id AND p.author_id = tm.user_id
    WHERE tm.channel_id = ANY($1) AND tm.membership = 'Join'
)
SELECT c.id, coalesce(t.n, 0) AS "message_count!",
       CASE WHEN c.type = 'ThreadForum2' AND t.first_id <> c.id THEN NULL
            ELSE t.first_id END AS "first_id?",
       t.last_id AS "last_id?", r.user_id AS "user_id?", r.joined_at AS "joined_at?"
FROM channel c
LEFT JOIN totals t ON t.channel_id = c.id
LEFT JOIN ranked r ON r.channel_id = c.id AND r.rank <= 8
WHERE c.id = ANY($1)
ORDER BY c.id, r.rank
