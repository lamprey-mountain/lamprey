-- Use the new value only after this migration has committed.
ALTER TYPE permission ADD VALUE IF NOT EXISTS 'RoomJoinPublic';
