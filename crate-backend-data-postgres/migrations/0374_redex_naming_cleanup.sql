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

ALTER TABLE redex_log RENAME COLUMN run_id TO eval_id;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'redex_log_run_id_fkey'
          AND conrelid = 'redex_log'::regclass
    ) THEN
        ALTER TABLE redex_log RENAME CONSTRAINT redex_log_run_id_fkey TO redex_log_eval_id_fkey;
    END IF;
END $$;
