-- Add RedexEdit and RedexDeploy variants to the permission enum.

ALTER TYPE permission ADD VALUE IF NOT EXISTS 'RedexEdit';
ALTER TYPE permission ADD VALUE IF NOT EXISTS 'RedexDeploy';
