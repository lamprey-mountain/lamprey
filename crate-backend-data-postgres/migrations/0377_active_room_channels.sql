-- count active channels and threads without scanning other rooms or old threads
-- while the create request holds the room lock
CREATE INDEX channel_active_room_idx ON channel (room_id)
    WHERE archived_at IS NULL AND deleted_at IS NULL;
