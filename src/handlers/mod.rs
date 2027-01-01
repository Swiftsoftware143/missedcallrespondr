pub mod account_export;
pub mod admin_handler;
// Super-admin (David only) override of a workspace's plan limits (kanban t_c311b10d).
pub mod agency_handler;
pub mod agency_override_handler;
pub mod api_key_handler;
pub mod billing_settings_handler;
pub mod booking_handler;
pub mod branding_handler;
pub mod business_domain_handler;
pub mod calendar_events_handler;
pub mod call_handler;
pub mod call_log_handler;
pub mod call_routing;
pub mod campaign_mapping;
pub mod campaigns_handler;
pub mod checkout_handler;
pub mod clients_handler;
pub mod contact_custom_field_handler;
pub mod contact_handler;
pub mod coreswift_external;
pub mod coreswift_integration_handler;
pub mod credit_pricing_handler;
pub mod dashboard_handler;
pub mod deals_handler;
pub mod demo_handler;
pub mod email_settings_handler;
pub mod email_templates_handler;
pub mod export_templates_handler;
pub mod follow_up_handler;
pub mod import_logs_handler;
pub mod integration_handler;
pub mod integration_target_handler;
pub mod internal_campaigns_handler;
pub mod leads_handler;
/// Per-account Legal Library (fleet standard 2026-12-15, kanban t_229ffb56): store the account's
/// legal text once, inherit it in every campaign, per-campaign override, shared page per doc kind.
pub mod legal_handler;
pub mod lists_handler;
pub mod media_handler;
pub mod message_handler;
pub mod message_render;
pub mod message_template_handler;
pub mod onboarding_handler;
pub mod plans_handler;
pub mod portfolio_handler;
pub mod portfolio_sync_handler;
pub mod provider_keys_handler;
/// The FunnelSwift tag → free-account receiver + its two console settings (kanban t_1d08bd9a).
pub mod provision_handler;
pub mod response_rule_eval;
pub mod response_rule_handler;
pub mod roi_handler;
/// The text-credit wallet API (migrations/000120, Muse bus 9484): nested under
/// `/api/v1/sms/credits` and `/api/v1/admin/sms/credits` in `src/routes.rs`.
pub mod sms_credits_handler;
/// The fleet's ONE SMS door (card t_6f1e1587) — 10DLC gate, consent record, STOP/HELP/START,
/// quiet hours, held queue. Its routes are declared in the module itself and nested under
/// `/api/v1/sms` in `src/routes.rs`.
pub mod sms_handler;
pub mod spam_shield_admin;
pub mod tag_groups_handler;
pub mod tags_handler;
pub mod team_handler;
pub mod telephony;
pub mod telnyx_handler;
pub mod tickets_handler;
pub mod triggers_handler;
pub mod twilio_handler;
pub mod voice_ai;
// `pub mod workflows_handler;` removed (kanban t_66cfccff) — the module, its routes and both tables
// are retired. `workflowswift_push` is a DIFFERENT thing and stays: it best-effort pushes a new
// CONTACT to WorkflowSwift; it never reads the `workflows` table.
pub mod workflowswift_push;

pub mod site_handler;

// Test-only: dead-pool + tracing-capture harness and the regression legs for the
// silent-swallow fixes (card t_08faed51). Excluded from release builds.
#[cfg(test)]
mod swallow_tests;

// Test-only: the empty-`x-internal-key` guard legs (card t_eb7736b8). Excluded from release builds.
#[cfg(test)]
mod internal_key_guard_tests;
