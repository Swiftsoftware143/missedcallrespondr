-- ONE SIGN-UP PATTERN (David, 2026-12-14; bus seq 5597): sign-up never sets a password on the
-- spot and never emails a password. The server creates the account with an unknowable placeholder
-- password and emails a SINGLE-USE "set your password" link (7 days, one use, spent by
-- POST /api/v1/auth/reset-password; the token lives in password_resets as a digest).
--
-- `users.email_verified_at` is the stamp that proves the address: it is NULL on every account a
-- signup / invite / admin / checkout / provisioned door creates, and it is set ONLY when a
-- single-use link is spent. `auth::handlers::login` refuses an account while it is NULL, so an
-- unverified address can never be a usable login.

ALTER TABLE users ADD COLUMN IF NOT EXISTS email_verified_at TIMESTAMPTZ;

COMMENT ON COLUMN users.email_verified_at IS
  'When the address was proven by spending a single-use set-password link (signup, invite, admin, checkout). NULL = sign-in refused.';

-- Accounts that existed before this migration already have a password their owner chose and have
-- been signing in with; grandfather them so nobody is locked out by the change.
UPDATE users SET email_verified_at = COALESCE(created_at, NOW()) WHERE email_verified_at IS NULL;

-- No mail of this app may carry a password any more. No sender uses `welcome_credentials`; the
-- default row is kept so an operator's copy is not deleted, but its credential line is stripped so
-- it can never render one.
UPDATE email_templates
   SET body = regexp_replace(body, '(?i)\n?password[^\n]*', '', 'g'),
       html_body = regexp_replace(COALESCE(html_body, ''), '(?i)password[^<]*', '', 'g'),
       updated_at = NOW()
 WHERE template_type = 'welcome_credentials';
