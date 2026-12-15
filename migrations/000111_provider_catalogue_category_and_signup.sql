-- Integration Center (David fleet rule 2026-12-15): the provider catalogue the console renders
-- carries a CATEGORY (for the category filter) and a SIGNUP link (where the provider publishes
-- one), both data-backed so a connector can be added later with a row, not a code change.
ALTER TABLE available_providers ADD COLUMN IF NOT EXISTS category text NOT NULL DEFAULT '';
ALTER TABLE available_providers ADD COLUMN IF NOT EXISTS signup_url text;
ALTER TABLE available_providers ADD COLUMN IF NOT EXISTS sort_order integer NOT NULL DEFAULT 100;

UPDATE available_providers SET category = 'CRM', signup_url = 'https://coreswiftcrm.com/', sort_order = 10 WHERE key = 'coreswift';
UPDATE available_providers SET category = 'Telephony', signup_url = 'https://telnyx.com/sign-up', sort_order = 20 WHERE key = 'telnyx';
UPDATE available_providers SET category = 'Telephony', signup_url = 'https://www.twilio.com/try-twilio', sort_order = 30 WHERE key = 'twilio';
UPDATE available_providers SET category = 'Email', signup_url = 'https://signup.mailgun.com/', sort_order = 40 WHERE key = 'mailgun';
UPDATE available_providers SET category = 'Email', signup_url = 'https://signup.sendgrid.com/', sort_order = 50 WHERE key = 'sendgrid';
UPDATE available_providers SET category = 'Email', signup_url = 'https://sendiio.com/', sort_order = 60 WHERE key = 'sendiio';
UPDATE available_providers SET category = 'AI', sort_order = 200 WHERE key IN ('openai', 'deepseek');
UPDATE available_providers SET category = 'Content', sort_order = 210 WHERE key IN ('nexweave', 'sam_gov');
