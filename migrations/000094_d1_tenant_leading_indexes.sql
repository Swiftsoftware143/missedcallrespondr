-- 000094_d1_tenant_leading_indexes.sql — rule 5 (§5.1 debt, kanban t_637da2fe)
--
-- An index on a tenant table that does not lead with `tenant_id` cannot serve the query the app
-- actually runs: every read in this codebase carries `WHERE tenant_id = $1`, so the planner ends up
-- scanning the index for all tenants and filtering, or ignoring it and scanning the table. Each
-- index below is REBUILT with `tenant_id` as the leading column, keeping its predicate, its
-- uniqueness and its sort order.
--
-- Two indexes are dropped rather than rebuilt because they are pure duplicates:
--   idx_users_email                  — `users_email_key` already indexes (email) UNIQUE
--   idx_contact_field_values_contact — prefix of `contact_field_values_contact_id_field_id_key`
--
-- Indexes kept as they are (accepted, with the reason, in scripts/arch/audit-baseline.tsv):
-- global identity uniques (token / key hash / phone number / provider id / referral code),
-- pre-tenant resolution lookups (telephony callback by call_id, provider webhook by
-- session/control id, inbound caller by phone — the tenant is not known until the row is found),
-- and fleet-wide worker sweeps (delivery_job due, coreswift push queue due, erasure retention).
--
-- All tables involved are small (largest 688 kB). CREATE INDEX CONCURRENTLY cannot run inside the
-- migration transaction, so these are plain creates; the lock is a fraction of a second and no
-- table is rewritten.
--
-- CONCURRENT SESSIONS BEWARE: dropping and recreating an index leaves no window where the
-- constraint is absent, because the unique-key drops below are on non-unique duplicates only.

-- contacts.phone: every lookup is `WHERE tenant_id = $1 AND phone ...`
DROP INDEX IF EXISTS idx_contacts_phone;
CREATE INDEX IF NOT EXISTS idx_contacts_tenant_phone ON contacts (tenant_id, phone);

-- checkout_sessions.status: tenant-scoped session list
DROP INDEX IF EXISTS idx_checkout_sessions_status;
CREATE INDEX IF NOT EXISTS idx_checkout_sessions_tenant_status
  ON checkout_sessions (tenant_id, status);

-- follow_ups.status: dashboard counts pending follow-ups per tenant
DROP INDEX IF EXISTS idx_follow_ups_status;
CREATE INDEX IF NOT EXISTS idx_follow_ups_tenant_status ON follow_ups (tenant_id, status);

-- feedback.created_at: the console lists a tenant's reports newest-first
DROP INDEX IF EXISTS idx_feedback_created_at;
CREATE INDEX IF NOT EXISTS idx_feedback_tenant_created ON feedback (tenant_id, created_at DESC);

-- ticket_messages.ticket_id: a ticket thread is read inside one tenant
DROP INDEX IF EXISTS idx_ticket_msgs_ticket;
CREATE INDEX IF NOT EXISTS idx_ticket_msgs_tenant_ticket ON ticket_messages (tenant_id, ticket_id);

-- lists.campaign_id
DROP INDEX IF EXISTS idx_lists_campaign;
CREATE INDEX IF NOT EXISTS idx_lists_tenant_campaign ON lists (tenant_id, campaign_id);

-- list_leads.lead_id
DROP INDEX IF EXISTS idx_list_leads_lead;
CREATE INDEX IF NOT EXISTS idx_list_leads_tenant_lead ON list_leads (tenant_id, lead_id);

-- crm_push_events.campaign_id / state (partial predicate preserved)
DROP INDEX IF EXISTS crm_push_events_campaign_idx;
CREATE INDEX IF NOT EXISTS crm_push_events_tenant_campaign
  ON crm_push_events (tenant_id, campaign_id);
DROP INDEX IF EXISTS crm_push_events_state_idx;
CREATE INDEX IF NOT EXISTS crm_push_events_tenant_state
  ON crm_push_events (tenant_id, state) WHERE state <> 'sent';

-- delivery_job.target_id (created_at DESC kept for the per-target history read)
DROP INDEX IF EXISTS delivery_job_target_idx;
CREATE INDEX IF NOT EXISTS delivery_job_tenant_target
  ON delivery_job (tenant_id, target_id, created_at DESC);

-- integration_targets.portfolio_company_id
DROP INDEX IF EXISTS idx_it_company;
CREATE INDEX IF NOT EXISTS idx_it_tenant_company ON integration_targets (tenant_id, portfolio_company_id);

-- campaign trigger tables
DROP INDEX IF EXISTS idx_email_triggers_portfolio;
CREATE INDEX IF NOT EXISTS idx_email_triggers_tenant_portfolio
  ON campaign_email_triggers (tenant_id, portfolio_company_id);
DROP INDEX IF EXISTS idx_email_triggers_event;
CREATE INDEX IF NOT EXISTS idx_email_triggers_tenant_event
  ON campaign_email_triggers (tenant_id, trigger_event);
DROP INDEX IF EXISTS idx_redirect_triggers_portfolio;
CREATE INDEX IF NOT EXISTS idx_redirect_triggers_tenant_portfolio
  ON campaign_redirect_triggers (tenant_id, portfolio_company_id);
DROP INDEX IF EXISTS idx_redirect_triggers_event;
CREATE INDEX IF NOT EXISTS idx_redirect_triggers_tenant_event
  ON campaign_redirect_triggers (tenant_id, trigger_event);

-- campaign_tag_map.campaign_id
DROP INDEX IF EXISTS campaign_tag_map_campaign_idx;
CREATE INDEX IF NOT EXISTS campaign_tag_map_tenant_campaign
  ON campaign_tag_map (tenant_id, campaign_id);

-- tags.group_id
DROP INDEX IF EXISTS idx_tags_group;
CREATE INDEX IF NOT EXISTS idx_tags_tenant_group ON tags (tenant_id, group_id);

-- inbound_calls.disposition: the dashboard answers-count is tenant-scoped
DROP INDEX IF EXISTS idx_inbound_calls_disposition;
CREATE INDEX IF NOT EXISTS idx_inbound_calls_tenant_disposition
  ON inbound_calls (tenant_id, disposition);

-- onboarding_questions: the wizard reads one version's questions in position order
DROP INDEX IF EXISTS onboarding_questions_version_order;
CREATE INDEX IF NOT EXISTS onboarding_questions_tenant_order
  ON onboarding_questions (tenant_id, form_version_id, "position", created_at);

-- private mail: mailbox list, domain list, inline attachments
DROP INDEX IF EXISTS idx_private_email_messages_mailbox;
CREATE INDEX IF NOT EXISTS idx_private_email_messages_tenant_mailbox
  ON private_email_messages (tenant_id, mailbox_id, received_at DESC);
DROP INDEX IF EXISTS idx_private_email_boxes_domain;
CREATE INDEX IF NOT EXISTS idx_private_email_boxes_tenant_domain
  ON private_email_boxes (tenant_id, domain_id);
DROP INDEX IF EXISTS idx_private_email_attachments_inline;
CREATE INDEX IF NOT EXISTS idx_private_email_attachments_tenant_inline
  ON private_email_attachments (tenant_id, message_id) WHERE is_inline = true;

-- users.closed_at: the operator's closed-account view is per tenant
DROP INDEX IF EXISTS idx_users_closed_at;
CREATE INDEX IF NOT EXISTS idx_users_tenant_closed
  ON users (tenant_id, closed_at) WHERE closed_at IS NOT NULL;

-- Duplicates, dropped outright.
DROP INDEX IF EXISTS idx_users_email;
DROP INDEX IF EXISTS idx_contact_field_values_contact;
