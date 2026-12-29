-- 019 approvals: which tool a person was asked about, so a standing rule covers that tool only.
-- Empty for approvals made before this version, which can then only be given once.
ALTER TABLE approvals ADD COLUMN tool_name TEXT;

-- "Always approve" used to make a rule for every tool of the same risk. Nobody was told that, so
-- those rules go. The bot asks again, and a new rule covers the one tool asked about.
DELETE FROM policy_rules
 WHERE tool_glob = '*' AND effect = 'allow' AND scope = 'always' AND expires_at IS NOT NULL;
