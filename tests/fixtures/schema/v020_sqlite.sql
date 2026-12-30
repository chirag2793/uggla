-- 020 run recoveries: how often a run was taken over after its executor died, without finishing
-- another step in between. A run that kills every executor stops instead of starting for ever.
ALTER TABLE runs ADD COLUMN recoveries INTEGER NOT NULL DEFAULT 0;
-- Finished steps when it was last taken over.
ALTER TABLE runs ADD COLUMN recovered_steps INTEGER;
