-- Fleet-standard sign-in lockout (kanban t_11498084, parent t_3c249820).
--
-- THE COUNTER IS A TABLE, NOT A HASHMAP. An in-process counter forgets every failure on the
-- next deploy — which is exactly when a bot retries — and it cannot be shared by the two keys
-- the standard requires. A row survives a restart and is the only state that can answer
-- "was this ACCOUNT locked by an IP other than mine?".
--
-- One row per attempt, no UPDATE-in-place: the lock is DERIVED from the trailing window
-- (`count >= 5 in the last 15 minutes`), so "the window expired and the account is free again"
-- needs no sweeper and cannot drift. Rows older than 24 h are pruned opportunistically.
--
-- Idempotent by construction: `run_migrations` replays every file on every boot.
CREATE TABLE IF NOT EXISTS login_attempts (
    id           uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
    -- ACCOUNT key: trimmed + lower-cased exactly as `security::email_addr::lookup_key` produces,
    -- so casing can never split one account's failures across two buckets.
    email_lower  text        NOT NULL,
    -- ADDRESS key: `X-Real-IP` / `CF-Connecting-IP` as the fronting proxy reports it, else the
    -- literal 'unknown'. BOTH keys are required — per-IP alone lets one bot spray one password
    -- across 10 000 accounts, per-account alone lets one IP hammer many accounts.
    ip           text        NOT NULL,
    -- 'login' = a failed sign-in; 'reset' = a password-reset REQUEST. Deliberately separate
    -- counters: a customer who is locked out of signing in must still be able to reset.
    route        text        NOT NULL DEFAULT 'login',
    -- false = the attempt did not authenticate (wrong password, or a reset request).
    -- Only false rows count toward the lock; a success DELETEs the account's rows instead.
    success      boolean     NOT NULL DEFAULT false,
    attempted_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_login_attempts_email ON login_attempts (email_lower, attempted_at DESC);
CREATE INDEX IF NOT EXISTS idx_login_attempts_ip    ON login_attempts (ip, attempted_at DESC);
CREATE INDEX IF NOT EXISTS idx_login_attempts_age   ON login_attempts (attempted_at);
