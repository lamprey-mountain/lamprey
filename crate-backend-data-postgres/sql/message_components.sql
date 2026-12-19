SELECT mv.version_id, mv.components
FROM message_version mv
JOIN message m ON m.id = mv.message_id
WHERE mv.version_id = ANY($1::uuid[]) AND m.channel_id = ANY($2::uuid[])
  AND mv.components IS NOT NULL
