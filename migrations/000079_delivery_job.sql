-- 000079_delivery_job.sql — the outbound delivery queue (ARCHITECTURE.md §2(b) + §3.2,
-- docs/fleet-outbound-integration-contract-20261207.md §3-§5, card t_797826c8).
--
-- WHY THIS TABLE EXISTS
--   `integration_targets` shipped with full CRUD, a console screen, an SSRF-safe client — and ZERO
--   code that ever POSTed to it. A customer configured a Zapier/CRM webhook, the row was stored, and
--   every captured lead, call and contact silently went nowhere. Without a table to hold "we owe
--   this event to that URL", the only two designs available were a send inside the request path
--   (banned: a slow destination must never freeze a capture, contract §4) or no send at all — which
--   is exactly the defect. So: one row per (business event, integration target), written by the
--   capture door, drained by the background worker.
--
-- STATUS VOCABULARY (one shape across the fleet — the reference is IncentiveSwift's
-- `quiz_delivery_jobs`; card t_797826c8 calls the same states queued/sending/delivered/failed):
--   pending  queued and waiting for `next_attempt_at`   (queued)
--   sending  claimed by a worker for the attempt now    (sending)
--   sent     the destination answered 2xx               (delivered)
--   dead     five attempts spent — terminal, one audit line in `activity_log` (failed)
--   A row is never deleted by the app and never retried past `dead`; nothing is silently dropped.
--
-- IDEMPOTENCY (contract §2): `event_id` is the business event's own key, derived deterministically
-- from the row that produced it, and `(event_id, target_id)` is UNIQUE. Re-running a capture door —
-- a retried request, a replayed MCP call, a double-clicked button — therefore cannot deliver the
-- same event twice: the second INSERT is a no-op (`ON CONFLICT DO NOTHING` in
-- `src/delivery/queue.rs`).
--
-- RETRY LADDER (contract §5): 1 m / 5 m / 30 m / 2 h / 6 h, held in `src/delivery/worker.rs` and
-- NOT in this table, so shortening the delays for a test is a code/config change and never a data
-- migration.
--
-- EXPAND-ONLY and re-runnable: `IF NOT EXISTS` everywhere, no UPDATE, no DELETE, no DROP, no DML
-- against any existing row. `integration_targets` and `tenants` are only referenced as FK parents.

CREATE TABLE IF NOT EXISTS delivery_job (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id       uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- The target this event is owed to. Deleting the target in the console drops its undelivered
    -- rows with it (CASCADE): a webhook the customer removed must stop being retried.
    target_id       uuid NOT NULL REFERENCES integration_targets(id) ON DELETE CASCADE,
    -- 'webhook' is the raw-webhook destination (contract §6B). The column exists so the CoreSwift
    -- arm can be added to the same queue without a migration; it is not a second contact path.
    kind            text NOT NULL DEFAULT 'webhook' CHECK (kind IN ('webhook', 'core_crm')),
    -- The event name from the envelope ('lead.captured', 'call.missed', 'call.answered', …).
    event           text NOT NULL,
    -- The envelope's idempotency key (contract §2).
    event_id        uuid NOT NULL,
    -- The FROZEN envelope: what the receiver gets is what was captured, even if the source row
    -- changes later in the day.
    payload         jsonb NOT NULL,
    -- The URL as it was at capture time. The console's edit path therefore cannot re-point an
    -- already-owed event at a different host behind the operator's back.
    destination     text NOT NULL,
    status          text NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'sending', 'sent', 'dead')),
    attempts        integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_error      text,
    last_status_code integer,
    created_at      timestamptz NOT NULL DEFAULT now(),
    sent_at         timestamptz,
    -- The idempotency guarantee itself, in the catalogue rather than in a code comment.
    UNIQUE (event_id, target_id)
);

-- The worker's only query: due rows, oldest first.
CREATE INDEX IF NOT EXISTS delivery_job_due_idx
    ON delivery_job (next_attempt_at)
    WHERE status = 'pending';
-- The console's per-target delivery state (the §8 screen reads the newest rows for one target).
CREATE INDEX IF NOT EXISTS delivery_job_target_idx
    ON delivery_job (target_id, created_at DESC);
CREATE INDEX IF NOT EXISTS delivery_job_tenant_idx
    ON delivery_job (tenant_id, created_at DESC);

COMMENT ON TABLE delivery_job IS
  'Outbound event delivery state: queued -> sending -> sent, or dead after the 5-attempt ladder (ARCHITECTURE.md §2(b), card t_797826c8)';
COMMENT ON COLUMN delivery_job.event_id IS
  'Envelope idempotency key; UNIQUE with target_id so a re-sent event never double-delivers';
COMMENT ON COLUMN delivery_job.destination IS
  'webhook_url frozen at capture time — editing integration_targets never re-points an owed event';

-- ── The app role, when it exists (M6 / card t_36ddae49) ──────────────────────────────────────────
-- Migration 000042 sweeps the tables that already exist when it runs, so a table created LATER (this
-- one) is deliberately re-asserted here: same policy expression, same fail-closed shape, and the
-- four verbs the queue needs. Conditional on the role existing: on a database that still runs as the
-- owner role (today) this is a no-op, and it becomes correct by itself the moment the role ships —
-- no second migration, no forgotten GRANT when 000042's loop has already run.
DO $$
DECLARE
    r text;
BEGIN
    FOR r IN SELECT rolname FROM pg_roles WHERE rolname = 'app_mcr' LOOP
        EXECUTE 'GRANT SELECT, INSERT, UPDATE ON public.delivery_job TO app_mcr';
        EXECUTE 'ALTER TABLE public.delivery_job ENABLE ROW LEVEL SECURITY';
        EXECUTE 'ALTER TABLE public.delivery_job FORCE ROW LEVEL SECURITY';
        EXECUTE 'DROP POLICY IF EXISTS tenant_isolation ON public.delivery_job';
        EXECUTE $fmt$CREATE POLICY tenant_isolation ON public.delivery_job
                    FOR ALL
                    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')
                    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
                           OR current_setting('app.service', true) = 'on')$fmt$;
        RAISE NOTICE 'delivery_job: granted to app_mcr and covered by RLS';
    END LOOP;
END
$$;
