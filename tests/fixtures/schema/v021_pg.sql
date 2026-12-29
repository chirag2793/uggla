-- 021 secret grants: whether a bot may type this secret into a field that shows what is typed.
-- Without it a secret only goes into password fields, where a screenshot cannot show it.
ALTER TABLE secret_grants ADD COLUMN any_field BOOLEAN NOT NULL DEFAULT FALSE;
