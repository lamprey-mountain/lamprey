SELECT
    t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
    (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
    (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
FROM tag t
JOIN channel ch ON ch.id = t.channel_id
WHERE ch.room_id = $1 AND t.id = ANY($2)
