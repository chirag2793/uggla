-- 023 what a coding agent used: it reports its own cost, in its own currency, so that is kept as
-- reported and never added to the figures in euros. Cached tokens are part of the input tokens.
ALTER TABLE usage_records ADD COLUMN cached_tokens INTEGER;
ALTER TABLE usage_records ADD COLUMN reported_cost_micro INTEGER;
ALTER TABLE usage_records ADD COLUMN reported_currency TEXT;
