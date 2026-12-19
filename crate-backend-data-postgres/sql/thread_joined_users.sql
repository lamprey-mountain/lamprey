SELECT channel_id, user_id FROM thread_member
WHERE channel_id = ANY($1::uuid[]) AND membership = 'Join'
