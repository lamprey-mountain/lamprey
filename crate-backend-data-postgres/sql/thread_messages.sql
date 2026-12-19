SELECT
    mv.type as "message_type: DbMessageType",
    m.id,
    m.channel_id,
    c.room_id,
    m.author_id,
    m.created_at,
    m.deleted_at,
    m.removed_at,
    m.pinned,
    m.created_seq,
    m.lifecycle_seq,
    m.flume,
    m.interaction,
    m.ephemeral,
    mv.version_id,
    mv.author_id as version_author_id,
    mv.content,
    mv.metadata,
    mv.reply_id,
    mv.override_name,
    mv.embeds as "embeds",
    mv.components as "components",
    mv.created_at as version_created_at,
    mv.deleted_at as version_deleted_at,
    mv.created_seq as version_created_seq,
    coalesce(att_json.attachments, '{}') as "attachments!",
    NULL::bigint as count_direct,
    NULL::bigint as count_recursive
FROM message AS m
JOIN message_version AS mv ON m.latest_version_id = mv.version_id
LEFT JOIN att_json ON att_json.version_id = mv.version_id
JOIN channel AS c ON m.channel_id = c.id
JOIN unnest($1::uuid[], $2::uuid[]) AS wanted(channel_id, message_id)
    ON m.channel_id = wanted.channel_id AND m.id = wanted.message_id
WHERE m.deleted_at IS NULL AND m.removed_at IS NULL AND NOT m.ephemeral
  AND mv.type IN ('DefaultMarkdown', 'ThreadInitial')
