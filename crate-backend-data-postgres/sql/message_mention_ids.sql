SELECT version_id, mentions FROM message_version WHERE version_id = ANY($1::uuid[])
