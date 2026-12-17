-- Rename legacy script permissions and redex_log.run_id column/constraint to redex/eval naming.

ALTER TYPE permission RENAME VALUE 'ScriptManage' TO 'RedexManage';
ALTER TYPE permission RENAME VALUE 'ScriptInspect' TO 'RedexInspect';

UPDATE permission_overwrite
SET
    allow = (
        SELECT COALESCE(jsonb_agg(
            CASE elem::text
                WHEN '"ScriptManage"' THEN '"RedexManage"'::jsonb
                WHEN '"ScriptInspect"' THEN '"RedexInspect"'::jsonb
                ELSE elem
            END
        ), '[]'::jsonb)
        FROM jsonb_array_elements(allow) AS elem
    ),
    deny = (
        SELECT COALESCE(jsonb_agg(
            CASE elem::text
                WHEN '"ScriptManage"' THEN '"RedexManage"'::jsonb
                WHEN '"ScriptInspect"' THEN '"RedexInspect"'::jsonb
                ELSE elem
            END
        ), '[]'::jsonb)
        FROM jsonb_array_elements(deny) AS elem
    )
WHERE allow ?| ARRAY['ScriptManage', 'ScriptInspect']
   OR deny ?| ARRAY['ScriptManage', 'ScriptInspect'];

