-- Fresh installs create these roles later, in the builtin server template.
-- On upgrade, keep custom grants: they now apply to ALL registered accounts.
DO $$
DECLARE
    server_id CONSTANT uuid := '00000000-0000-7000-0000-736572766572';
    registered_id CONSTANT uuid := '00000000-0000-7265-6769-737465726564';
    prev_everyone CONSTANT permission[] := ARRAY[
        'DmCreate', 'FriendCreate', 'RoomCreate', 'RoomJoin', 'UserManageSelf', 'UserProfileSelf'
    ]::permission[];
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
                'Automatically granted to registered users', registered_defaults,
                '{}'::permission[], false, false, 1, false, false);
    ELSE
        -- Public joins previously checked the account's registration date.
        -- Carry this ability forward even if the other grants were customized.
        UPDATE role SET is_self_applicable = false,
            allow = CASE
                WHEN allow = ARRAY['ApplicationCreate']::permission[] AND cardinality(deny) = 0
                    THEN registered_defaults
                WHEN NOT ('RoomJoinPublic'::permission = ANY(deny))
                 AND NOT ('RoomJoinPublic'::permission = ANY(allow))
                    THEN array_append(allow, 'RoomJoinPublic'::permission)
                ELSE allow END
        WHERE room_id = server_id AND id = registered_id;
    END IF;

    -- Only move RoomCreate off a stock everyone role if registered grants it.
    UPDATE role SET allow = array_remove(allow, 'RoomCreate'::permission)
    WHERE room_id = server_id AND id = server_id AND cardinality(deny) = 0
      AND allow @> prev_everyone AND allow <@ prev_everyone
      AND EXISTS (SELECT FROM role WHERE room_id = server_id AND id = registered_id
                  AND 'RoomCreate'::permission = ANY(allow));
END $$;

-- Keep explicit grants separate from effective membership. Ignore old manual
-- assignments, including any made to guests; never infer registration from them.
CREATE VIEW effective_role_member AS
    SELECT user_id, role_id, room_id FROM role_member
    WHERE role_id <> '00000000-0000-7265-6769-737465726564'
    UNION ALL
    SELECT m.user_id, '00000000-0000-7265-6769-737465726564'::uuid, m.room_id
    FROM room_member m JOIN usr u ON u.id = m.user_id
    WHERE m.room_id = '00000000-0000-7000-0000-736572766572'
      AND m.membership = 'Join' AND u.registered_at IS NOT NULL;

ALTER TABLE role_member ADD CONSTRAINT registered_role_is_automatic
    CHECK (role_id <> '00000000-0000-7265-6769-737465726564') NOT VALID;
