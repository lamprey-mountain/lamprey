-- Backfill RedexEdit from DocumentEdit and RedexDeploy from RedexManage on roles and channel overwrites.

UPDATE role
SET
    allow = CASE
        WHEN 'DocumentEdit'::permission = ANY(allow)
            AND NOT ('RedexEdit'::permission = ANY(allow))
        THEN array_append(allow, 'RedexEdit'::permission)
        ELSE allow
    END,
    deny = CASE
        WHEN 'DocumentEdit'::permission = ANY(deny)
            AND NOT ('RedexEdit'::permission = ANY(deny))
        THEN array_append(deny, 'RedexEdit'::permission)
        ELSE deny
    END
WHERE 'DocumentEdit'::permission = ANY(allow)
   OR 'DocumentEdit'::permission = ANY(deny);

UPDATE role
SET
    allow = CASE
        WHEN 'RedexManage'::permission = ANY(allow)
            AND NOT ('RedexDeploy'::permission = ANY(allow))
        THEN array_append(allow, 'RedexDeploy'::permission)
        ELSE allow
    END,
    deny = CASE
        WHEN 'RedexManage'::permission = ANY(deny)
            AND NOT ('RedexDeploy'::permission = ANY(deny))
        THEN array_append(deny, 'RedexDeploy'::permission)
        ELSE deny
    END
WHERE 'RedexManage'::permission = ANY(allow)
   OR 'RedexManage'::permission = ANY(deny);

UPDATE permission_overwrite
SET
    allow = CASE
        WHEN allow ? 'DocumentEdit' AND NOT (allow ? 'RedexEdit')
        THEN allow || '["RedexEdit"]'::jsonb
        ELSE allow
    END,
    deny = CASE
        WHEN deny ? 'DocumentEdit' AND NOT (deny ? 'RedexEdit')
        THEN deny || '["RedexEdit"]'::jsonb
        ELSE deny
    END
WHERE allow ? 'DocumentEdit'
   OR deny ? 'DocumentEdit';

UPDATE permission_overwrite
SET
    allow = CASE
        WHEN allow ? 'RedexManage' AND NOT (allow ? 'RedexDeploy')
        THEN allow || '["RedexDeploy"]'::jsonb
        ELSE allow
    END,
    deny = CASE
        WHEN deny ? 'RedexManage' AND NOT (deny ? 'RedexDeploy')
        THEN deny || '["RedexDeploy"]'::jsonb
        ELSE deny
    END
WHERE allow ? 'RedexManage'
   OR deny ? 'RedexManage';
