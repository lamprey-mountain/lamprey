-- Fresh installs create these roles later, in the builtin server template.
-- Keep existing permissions. They now apply to all registered server members.
DO $$
DECLARE
    server_id CONSTANT uuid := '00000000-0000-7000-0000-736572766572';
    registered_id CONSTANT uuid := '00000000-0000-7265-6769-737465726564';
    registered_time CONSTANT timestamp := now() AT TIME ZONE 'UTC';
    -- PostgreSQL < 18 has no uuidv7(). Use the registration time in milliseconds.
    unix_ms CONSTANT bigint := floor(extract(epoch FROM registered_time) * 1000)::bigint;
    v7_prefix CONSTANT text := lpad(to_hex(unix_ms), 12, '0') || '7';
    registered_defaults CONSTANT permission[] := ARRAY[
        'ApplicationCreate', 'RoomCreate', 'RoomJoinPublic', 'InviteCreate'
    ]::permission[];
BEGIN
    IF NOT EXISTS (SELECT FROM room WHERE id = server_id) THEN
        RETURN;
    END IF;
    IF NOT EXISTS (SELECT FROM role WHERE id = registered_id) THEN
        UPDATE role SET position = position + 1 WHERE room_id = server_id AND position > 0;
        INSERT INTO role (id, version_id, room_id, name, description, allow, deny,
                          is_mentionable, is_self_applicable, position, hoist, sticky)
        VALUES (registered_id, registered_id, server_id, 'registered',
                'A role for people who can log back in and are trusted by other members.',
                registered_defaults,
                '{}'::permission[], false, false, 1, false, false);
    ELSE
        -- Self-assignment would let guests register themselves.
        UPDATE role SET is_self_applicable = false
        WHERE room_id = server_id AND id = registered_id AND is_self_applicable;
    END IF;

    -- An old manual grant counts as registration. Keep existing dates and invites.
    UPDATE usr u SET registered_at = registered_time,
        -- Keep the random suffix and UUID variant, replacing the timestamp and version.
        version_id = (v7_prefix || right(replace(gen_random_uuid()::text, '-', ''), 19))::uuid
    FROM role_member rm
    WHERE rm.room_id = server_id AND rm.role_id = registered_id
      AND rm.user_id = u.id AND u.registered_at IS NULL;

    INSERT INTO role_member (user_id, role_id, room_id)
    SELECT m.user_id, registered_id, server_id
    FROM room_member m JOIN usr u ON u.id = m.user_id
    WHERE m.room_id = server_id AND m.membership = 'Join' AND u.registered_at IS NOT NULL
    ON CONFLICT DO NOTHING;
END $$;
