-- 000095_d2_fk_covering_indexes.sql — rule 6 (§5.1 debt, kanban t_637da2fe)
--
-- 28 foreign keys had no index whose leading column is the FK column. Without one, every parent
-- DELETE/UPDATE runs a sequential scan of the child table to check the constraint, and the app's
-- own child lookups (`WHERE ... x_id = $1`) do the same.
--
-- Rules 5 and 6 pull in opposite directions here: rule 5 forbids an index on a tenant table that
-- does not lead with `tenant_id`, and rule 6 asks for one leading with the FK column. The fleet
-- audit pack resolves it the way this app already queries — every FK lookup this codebase makes
-- carries the tenant predicate, so the covering index leads with `tenant_id` and puts the FK column
-- second. That serves the app's query AND bounds the parent-side RI check to one tenant. A child
-- table with no `tenant_id` would still need a plain index; all 28 here live on tenant tables.
--
-- Four of the 28 foreign keys ARE the tenant column (`tenant_id -> tenants(id)`), where a plain
-- (tenant_id) index is both the covering index and rule-5 compliant.
--
-- All 28 are created in one pass; the tables are small (largest 688 kB).

-- FKs whose column is tenant_id: a plain tenant_id index covers the constraint.
CREATE INDEX IF NOT EXISTS idx_feedback_tenant          ON feedback (tenant_id);
CREATE INDEX IF NOT EXISTS idx_onb_form_versions_tenant ON onboarding_form_versions (tenant_id);
CREATE INDEX IF NOT EXISTS idx_onb_questions_tenant     ON onboarding_questions (tenant_id);
CREATE INDEX IF NOT EXISTS idx_rls_probes_tenant        ON rls_probes (tenant_id);

-- FKs on a tenant table: (tenant_id, fk_col).
CREATE INDEX IF NOT EXISTS idx_activity_log_user_fk      ON activity_log (tenant_id, user_id);
CREATE INDEX IF NOT EXISTS idx_affiliates_user_fk        ON affiliates (tenant_id, user_id);
CREATE INDEX IF NOT EXISTS idx_booking_conv_lead_fk      ON booking_conversations (tenant_id, lead_id);
CREATE INDEX IF NOT EXISTS idx_booking_conv_campaign_fk  ON booking_conversations (tenant_id, campaign_id);
CREATE INDEX IF NOT EXISTS idx_calendar_events_contact_fk ON calendar_events (tenant_id, contact_id);
CREATE INDEX IF NOT EXISTS idx_cfv_field_fk              ON contact_field_values (tenant_id, field_id);
CREATE INDEX IF NOT EXISTS idx_deals_contact_fk          ON deals (tenant_id, contact_id);
CREATE INDEX IF NOT EXISTS idx_deals_lead_fk             ON deals (tenant_id, lead_id);
CREATE INDEX IF NOT EXISTS idx_follow_ups_assigned_fk    ON follow_ups (tenant_id, assigned_to);
CREATE INDEX IF NOT EXISTS idx_int_targets_user_fk       ON integration_targets (tenant_id, user_id);
CREATE INDEX IF NOT EXISTS idx_leads_call_fk             ON leads (tenant_id, call_id);
CREATE INDEX IF NOT EXISTS idx_messages_call_fk          ON messages (tenant_id, call_id);
CREATE INDEX IF NOT EXISTS idx_onb_answers_question_fk   ON onboarding_answers (tenant_id, question_id);
CREATE INDEX IF NOT EXISTS idx_onb_answers_version_fk    ON onboarding_answers (tenant_id, form_version_id);
CREATE INDEX IF NOT EXISTS idx_onb_submissions_version_fk ON onboarding_submissions (tenant_id, form_version_id);
CREATE INDEX IF NOT EXISTS idx_password_resets_user_fk   ON password_resets (tenant_id, user_id);
CREATE INDEX IF NOT EXISTS idx_prv_email_boxes_user_fk   ON private_email_boxes (tenant_id, user_id);
CREATE INDEX IF NOT EXISTS idx_prv_email_domains_key_fk  ON private_email_domains (tenant_id, api_key_id);
CREATE INDEX IF NOT EXISTS idx_prv_msg_labels_label_fk   ON private_email_message_labels (tenant_id, label_id);
CREATE INDEX IF NOT EXISTS idx_prv_messages_assigned_fk  ON private_email_messages (tenant_id, assigned_user_id);
CREATE INDEX IF NOT EXISTS idx_tenant_plans_plan_fk      ON tenant_plans (tenant_id, plan_id);
CREATE INDEX IF NOT EXISTS idx_tickets_assigned_fk       ON tickets (tenant_id, assigned_to);
CREATE INDEX IF NOT EXISTS idx_tickets_contact_fk        ON tickets (tenant_id, contact_id);
CREATE INDEX IF NOT EXISTS idx_voice_sessions_call_fk    ON voice_ai_sessions (tenant_id, call_id);
