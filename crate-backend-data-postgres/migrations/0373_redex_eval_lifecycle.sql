-- Replace stored redex_eval status/stopped_at with started_at, ended_at, and nullable outcome.
-- outcome encoding:
--   0 = Succeeded
--   1 = Crashed
--   2 = Killed
--   3 = Replaced
--   4 = Timeout

ALTER TABLE redex_eval RENAME COLUMN stopped_at TO ended_at;
ALTER TABLE redex_eval ADD COLUMN started_at timestamp;
ALTER TABLE redex_eval ADD COLUMN outcome smallint;

UPDATE redex_eval
SET
    started_at = CASE
        WHEN status IN (1, 2, 3, 4, 6, 7) THEN created_at
        ELSE NULL
    END,
    ended_at = CASE
        WHEN status IN (0, 1, 2, 3) THEN NULL
        ELSE COALESCE(ended_at, created_at)
    END,
    outcome = CASE status
        WHEN 0 THEN NULL
        WHEN 1 THEN NULL
        WHEN 2 THEN NULL
        WHEN 3 THEN NULL
        WHEN 4 THEN 0
        WHEN 5 THEN 1
        WHEN 6 THEN 1
        WHEN 7 THEN 2
        ELSE 1
    END;

ALTER TABLE redex_eval DROP COLUMN status;

ALTER TABLE redex_eval
    ADD CONSTRAINT redex_eval_result_pair_check
    CHECK ((ended_at IS NULL) = (outcome IS NULL));

ALTER TABLE redex_eval
    ADD CONSTRAINT redex_eval_outcome_range_check
    CHECK (outcome IS NULL OR outcome BETWEEN 0 AND 4);
