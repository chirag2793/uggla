-- 022 site rules: whether an allowed site limits the bot to its allowed sites. A site allowed on a
-- bot that may open every public site is listed, but closes no other. Every allow rule until now
-- limited its bot, so those stay as they are. It means nothing for a blocked site.
ALTER TABLE bot_egress_rules ADD COLUMN limits_bot BOOLEAN NOT NULL DEFAULT TRUE;
