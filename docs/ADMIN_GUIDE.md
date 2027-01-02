# MissedCall Respondr — Admin Guide

## System Overview

MissedCall Respondr (MCR) handles call tracking, SMS messaging, the response rules that answer a
missed call, and the call-back follow-ups those rules queue. All transactional emails use the
database-backed template system.

Voicemail drops and call recording exist as capabilities of the voice+texting crate (see
[Voice + texting drop-in modules](#voice--texting-drop-in-modules-the-15-parked-capabilities)):
`voicemail_drop` leaves a pre-recorded voicemail after the beep and `call_recording` records and
transcribes a call after an announcement is spoken. Both are ON by default for every workspace, and
every capability a new build adds ships switched on with no env edit (David's standing rule, Duet
01MAY9P0W58AXFS99VSQD0MX43). An owner switches one off with the Switch off button on its screen (a
`respondr_tenant_features` row with `enabled = 0`). Do not claim the product has no voicemail in a
guide or on a console screen. (The app's old per-call `voicemail_handler` / `voicemails` table really
is retired — see the Voicemail row of [Module Handlers](#module-handlers).)

## Quick Reference

- **Backend:** Rust (Axum) @ port 8088, systemd unit `missedcallrespondr`
- **Database:** PostgreSQL — `missedcallrespondr`
- **Admin Web App:** Served via app backend on port 8088
- **Repo:** the MissedCall Respondr source tree

## Console Navigation — Workspace | Admin (fleet rule 2026-12-15)

The console sidebar is a **mode switcher**, not a stacked list.

- **Segmented toggle at the top of the sidebar:** `[ My Workspace ] | [ Admin ]`. My Workspace opens
  the customer console (`app.missedcallrespondr.com`); Admin is the operator console
  (`admin.missedcallrespondr.com`). Each mode shows only its own menu. Platform administrators see
  both modes; a regular account never sees the toggle, and every operator-only API route still
  answers `403 Platform admin role required` to a non-admin.
- **User menu:** a flat list in four labelled sections — *Overview (daily)* (Overview, Calls,
  Messages, Inbox, Follow-ups, Calendar, Tickets), *Library* (tabs: **Legal**, **Message Templates**,
  **Export Templates**, **Media**),
  *Workspace & Brand* (Phone Numbers, Response Rules, Business setup, Contacts, Lists, Voice AI,
  Email Branding, Do Not Mail, Your team, Workspaces, Integration Center), *Developer & Account*
  (API Keys, MCP, ROI, Plan & Billing). No accordion. LIBRARY's tabs are per-app and only for stores
  the account owns: Legal (`legal_documents`), Message Templates (the existing Templates screen,
  `message_templates`), Export Templates (`export_templates`, the console half of
  `/api/v1/export-templates`) and Media (`media_assets` rows, bytes in Cloudflare R2). No rewards
  module and no workbook/skill vault, so no such tab exists;
  Email Templates is NOT a Library tab (`email_templates` has no `tenant_id` — platform-wide mail
  wording, admin-only in the operator console).
- **Admin menu:** an accordion of six groups — Overview & Ops; Campaigns & Engagement;
  Audience & Comms; Tenants & Billing; System & Support; **Library** (Legal, Message Templates, Export Templates, Media). Each screen appears exactly once.
  Groups are collapsed by default and the group holding the current screen opens itself.
  There is NO *Loyalty & Rewards* pillar: MissedCall Respondr has no loyalty/rewards module, and a
  pillar an app has no modules for must not appear at all (no empty accordion, no note).
- **Profile** lives in the **avatar menu** (click the operator's name under the sidebar → My
  Account), never in the nav.
- Clicking any menu entry **scrolls the page to the top**.
- Deep link: `?view=<id>` on the admin console opens that screen and opens its pillar.

## Integration Center (fleet rule 2026-12-15)

The customer-facing Integration Center is a catalogue grid: header + subtitle, a live
*N connected* count, a category filter (All / CRM / Telephony / Email) and one card per connector
that MissedCall Respondr actually uses — CoreSwift (CRM), Telnyx and Twilio (Telephony), Mailgun,
SendGrid and Sendiio (Email). Each card shows name, category, one-line description, status and a
*Sign up at …* link where the provider publishes one. **Connect** opens the provider's configuration
form **in place** (provider name, category, description, labelled fields, Save / Cancel, Test where
supported — CoreSwift and Twilio).

The catalogue is data-backed: `available_providers` (served by `GET /api/v1/available-providers`)
carries `category`, `signup_url` and `sort_order` since migration
`000111_provider_catalogue_category_and_signup.sql`. Rows with `coming_soon = true` are not shown,
and there are no dead Connect buttons. To add a connector: insert the row (key, name, description,
category, signup_url) — the grid picks it up on the next load with no frontend change.

## Legal Library — store once, inherit, override per item (fleet standard 2026-12-15)

Each account stores its legal text **once** in the customer console under the top-level
**Library → Legal** tab (**Library**'s tabs are per-app: *Legal*, *Message Templates* and *Export
Templates* here — no rewards module, no workbook/skill vault): **campaign rules**, **privacy policy**
(the SMS privacy notice, carrying the 10DLC verbatim sentence), **SMS & voice terms**
(`sms_voice_terms`), the **affiliate disclosure** (this app has an affiliate attribution system),
the **GDPR notice** (`gdpr`) and the **cookie-consent settings** (`cookie_settings` — banner text,
consent categories, retention/erasure wording and the DPO/privacy contact as structured fields in
the row's `meta` jsonb), each with the **acknowledgement line** shown beside an opt-in consent.
`doc_key` is free text, so a new document kind is a row, never an enum migration. Every account
starts with editable sample legal text — never a blank page.
Table `legal_documents` (migrations `000112_legal_library.sql` + `000113_legal_library_gdpr_cookie_settings.sql`:
`meta` jsonb and the seeded `sms_terms` → `sms_voice_terms` rename; the per-campaign override COLUMN
keeps its name `legal_override_sms_terms`), one row per
`(tenant_id, doc_key)`. Missing shipped kinds are seeded into the account's own rows
(`ON CONFLICT DO NOTHING`) on first read, so an account's own edits are never overwritten.

- **Plumbing — one resolver, every consumer, no redeploy.** Editing the account default changes
  every surface that reads it live: the campaign editor (`resolved`), the SMS first-message footer
  (`sms::prepare_body_with_ack` reads `legal_handler::sms_ack_line`; a STOP footer is still appended
  when the ack line lacks STOP), the SMS Compliance screen (`GET /api/v1/sms/status` →
  `stop_footer` + `stop_footer_source`), the legal footer on every outgoing email and the email
  preview (`legal_handler::email_legal_footer`: Privacy Policy title + `/legal/privacy_policy` link),
  plus the shared legal page and public API.

- **Inheritance.** A campaign never carries a copy of the account default. Resolution order is
  `campaign override → account default → unset` (`source` in the API says which answered). Editing the
  account default is ONE update on one row: every campaign still inheriting it shows the new text
  immediately. New campaigns inherit automatically — no copy-paste step.
- **Per-campaign override.** `campaigns.legal_override_campaign_rules` /
  `legal_override_privacy_policy` / `legal_override_sms_terms` / `legal_override_ack_line` are
  NULLABLE; NULL = inherit. They hold a value only after the user explicitly overrides that ONE
  campaign (Campaigns → Edit → *Legal text for this campaign* → *Override for this item*; the box
  starts empty). *Remove override* sets the column back to NULL.
- **Presentation.** Admin and portfolio accounts (`workspaces::handlers::protected_marker` + a
  platform-admin session) receive `presentation: "link"` and a plain link to the ONE shared legal
  page per document kind: `/legal/<doc_key>?account=<slug>` (nginx proxies `/legal/` to the app).
  Every other account gets `presentation: "popup"` and reads the resolved text in a pop-up at the
  point of use. There is no served page per campaign or per reward — one page per doc kind.
- **Routes.** `GET /api/v1/legal-library`, `GET /api/v1/legal-library/resolved[?campaign_id=]`,
  `PUT /api/v1/legal-library/:doc_key`,
  `PUT|DELETE /api/v1/campaigns/:id/legal-override/:doc_key` (all session- or API-key-gated;
  owner/admin roles only for writes), `GET /api/v1/public/legal/:doc_key?account=<slug>` (anonymous,
  named in `PUBLIC_ROUTES`), `GET /legal/:doc_key` (the shared HTML page, outside `/api/v1`).
- **MCP.** `missedcall_list_legal_library`, `missedcall_get_legal_document`,
  `missedcall_set_legal_document`, `missedcall_set_campaign_legal_override`.
- **Guides.** Customer: `www-app/guide.html` → *Legal Library*; admin: `www-admin/admin-guide.html`.
- **Export Templates Library tab.** `Library → Export Templates` is the console half of this
  account's `export_templates` store (`name`, `entity`, `format`, `columns` jsonb array):
  `GET|POST /api/v1/export-templates`, `GET|PUT|DELETE /api/v1/export-templates/:id`. Export
  Templates and Message Templates are per-account; Email Templates is platform-wide and stays in
  the operator console.
- **Media Library tab (kanban t_b143bd0c, David 2026-12-16).** `Library → Media` is the
  per-account image store: table `media_assets` (migration 000117), one row per image, the bytes in
  **Cloudflare R2** — never in Postgres and never on local disk. The row carries `r2_key`
  (`missedcallrespondr/<tenant_id>/<asset_id>.<ext>`), the magic-byte sniffed `content_type` and
  `byte_size`. Routes (all protected): `GET /api/v1/media` (list, each asset with a fresh signed
  `url`), `POST /api/v1/media` (multipart `file`, optional `name`/`purpose`; PNG/JPEG/GIF/WebP up
  to 2 MB), `GET /api/v1/media/:id/url` (fresh 300 s signed link) and `DELETE /api/v1/media/:id`
  (deletes the R2 object, then the row). Credentials come from the environment (`R2_ENDPOINT` or
  `R2_ACCOUNT_ID`, `R2_BUCKET`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, optional
  `R2_PUBLIC_BASE`); with none wired the upload answers 503 "Cloud media storage is not configured
  on this deployment". `GET /api/v1/health` reports `media_storage` (`r2:<bucket>` or
  `unconfigured`).

## Email Templates

All transactional emails use the `email_templates` table with `{{variable}}` placeholder support.

### Template Types

| Type | When Sent | Merge Fields |
|---|---|---|
| `welcome` | New account created | `{{name}}`, `{{email}}`, `{{password}}`, `{{app_url}}` |
| `purchase_confirmed` | Successful payment | `{{name}}`, `{{plan_name}}`, `{{app_url}}` |
| `password_reset` | Password reset request | `{{name}}`, `{{token}}`, `{{app_url}}` |

### API Endpoints

| Method | Path | Description |
|---|---|---|
| GET | `/api/email-templates` | List all templates |
| POST | `/api/email-templates` | Create a template |
| GET | `/api/email-templates/:id` | Get a template |
| PUT | `/api/email-templates/:id` | Update a template |
| DELETE | `/api/email-templates/:id` | Delete a template |

### Template Fields

- **name** — display label
- **template_type** — `welcome` / `welcome_credentials` / `account_claim` / `purchase_confirmed` / `password_reset`
  - `welcome` is the self-serve signup mail: the account owner just chose the password, so this
    template gets no `password` value and its default row carries no `{password}` placeholder.
  - `welcome_credentials` and `welcome` carry NO password value (David, 2026-12-14): a sign-up,
    invitation or admin-added login never has a password set for it and no password is ever emailed.
  - `account_claim` is the ONE way-in mail for a newly created account: it carries `{name}`,
    `{email}`, `{token}` and `{app_url}` — the single-use set-password link (`/reset-password.html?token=…`,
    7 days, one use). Sign-in is refused until the link is spent and a password chosen.
- **subject** — email subject (placeholders are written `{variable}`, e.g. `{app_name}`)
- **body** — plain text body
- **html_body** — HTML body
- **is_html** — HTML or plain text delivery
- **is_default** — fallback for this template type

### Delivery Flow

1. Triggering event (account created, payment received, reset requested)
2. `send_template_email()` called with template type + variable map
3. DB lookup by type (tenant-scoped → default)
4. `{variable}` placeholders rendered from map
5. Fallback to hardcoded inline if no DB template exists
6. Delivery through the configured provider (see **Email Provider**), which returns the provider's
   own receipt; a failure is logged at ERROR and recorded on the admin surface

### Default Seeds

Three templates seeded: Welcome Email, Purchase Confirmation, Password Reset.

## Email Provider (system mail)

Every transactional email leaves the box through ONE provider config, editable in the admin panel
(**Operator Console → 13. Email Provider (system mail)**, `admin.missedcallrespondr.com`) so it is
manageable from a phone.

**Resolution order:** `admin_settings.email` (the panel row, key `email`) **first**, then the
`EMAIL_API_URL` / `EMAIL_API_KEY` / `EMAIL_FROM` environment variables (a stopgap; the panel row is
the standard). The row's `api_key` is sealed at rest (`enc:v1:`), and a masked key returned by GET can
be saved back without clobbering the stored credential.

**Body shape is per provider** — this is not cosmetic: Mailgun takes
`application/x-www-form-urlencoded` (with `Authorization: Basic api:<key>`), while SendGrid takes JSON
`{"from":{"email":…}}` with a Bearer token. Sending JSON to Mailgun authenticates fine and then
answers `400 {"message":"from parameter is missing"}`; that defect (kanban t_6d575da6) is why the
welcome/credentials mail could never be sent. Values are parameter-encoded, so a From or Subject
carrying `&` or `=` arrives intact.

| Method | Path | Description |
|---|---|---|
| GET | `/api/v1/admin/email-config` | current config (secrets masked), live `source`, supported providers, last send |
| PUT | `/api/v1/admin/email-config` | save — **merges** into the stored row, so a blank field is left alone (`""` clears it) |
| POST | `/api/v1/admin/email-config/test` | send a real message to the calling admin's address; returns the provider's true answer |

Providers offered: `mailgun`, `sendgrid`, `sendiio` — exactly the arms the app can deliver through; a
save of any other value is rejected rather than stored as a dead setting.

`admin_settings.email_last_send` records the outcome of the last **system-mail** send (kind, recipient,
provider, receipt) and is shown by the GET above, so "the customer never got the mail" is answerable
without reading container logs. A deliberate *test* send reports its result inline and does not
overwrite that row. A failed credential mail is never fatal to account creation — the loud
`account created but the WELCOME/CREDENTIALS EMAIL FAILED` line plus `email_last_send` are the signal.

## Provisioning: a FunnelSwift tag can create a free account here

A lead captured in FunnelSwift can be tagged with **MissedCall Respondr — Free**. When this app's
provisioning switch is ON, that tag creates a real, log-in-able free account for the business here:
its own workspace, an owner login whose single-use set-password link is emailed to the contact
address (never a password), and a plan row they can upgrade from inside the app.

**Where:** the admin panel (`admin.missedcallrespondr.com`) → **Provisioning** in the left navigation.
Two controls:

| Control | What it does |
|---|---|
| **Create free accounts from tags** (Turn on / Turn off) | The master switch. Stored as `admin_settings.provision_from_tags_enabled`. **Ships ON** (code default — a fresh install has the door open), so a tagged lead gets an account immediately; turn it off here and every request is refused with `403 refused / provisioning_disabled` and nothing is created for anyone. |
| **Plan for new accounts** (dropdown + Save plan) | The plan a tagged account starts on, stored as `admin_settings.provision_entry_plan_slug` (default `free`). Only this app's own free plans — active, `price_monthly = 0` AND legacy `price = 0` — are offered, so a tag can never seat a paying plan. |

**The receiver FunnelSwift calls** (it is a machine door, not a page):

```
POST /api/v1/internal/provision-free-account
Header: x-internal-key: <the shared INTERNAL_SYNC_KEY>
{ "source":"funnelswift", "source_tenant_id":"…",
  "tag":{"name":"MissedCall Respondr — Free","plan_slug":"free"},
  "contact":{"email":"…","first_name":"…","last_name":"…","company":"…","phone":"…"},
  "idempotency_key":"<lead uuid>:missedcallrespondr",
  "domain":"acme.com" }

201 { "status":"provisioned",    "account_id":"…", "plan_slug":"free", "login_email":"…", "business_domain":"acme.com" }
200 { "status":"already_exists", "account_id":"…", "business_domain_filled":true|false }
403 { "status":"refused",        "reason":"provisioning_disabled" }
422 { "status":"invalid",        "reason":"placeholder_email" | "no_free_plan" | "invalid_domain" }
409 { "status":"in_progress",    "reason":"idempotency_key_in_use" }
```

Rules that matter operationally:

* **The account is the same shape the public signup mints** — one `tenants` row, one `account_owner`
  `users` row, one `tenant_plans` row on the entry plan with the free tier's 50 starter credits.
  Both doors call the one shared writer (`src/auth/signup.rs`), so they cannot drift, and the
  tagged business can upgrade in place like any self-serve customer.
* **Idempotent on the email address** (case-insensitive): a second delivery answers `200
  already_exists` and mints nothing, so a retried or duplicated FunnelSwift delivery cannot create a
  second workspace.
* **One email = one account, enforced by the database** (kanban t_e739b596): `users` carries a
  UNIQUE index on `lower(email)` (`users_email_lower_key`), so no door — public signup, API, team
  invite, admin "create user", portfolio sync — can mint a second account for an address that
  already has one, even under a race. Every door answers the same sentence:
  *"You already have an account with this email. Sign in, or reset your password."* When a customer
  reports a duplicate, do **not** delete or merge anything: the index means the duplicates predate
  it or live in another app. List them and get David's decision first.
* **No workspace is created for an address that cannot be a mailbox**, and the workspace is named
  after the contact's company (or a neutral "<name>'s Workspace") — never after the tag or the
  sending app.
* **The account is created with NO usable password and a single-use set-password link is emailed**
  through the app's `account_claim` template (7 days, one use; sign-in is refused until the link is
  spent and the customer chooses a password). No password is ever generated for or emailed to a new
  login. A send failure does not fail the request: it is logged loudly as
  `account_claim_failed` / `account created but the WELCOME/CREDENTIALS EMAIL FAILED …` and recorded
  in `admin_settings.email_last_send`.
* **Nothing is deleted when a tag is removed** on the FunnelSwift side. Removing a tag never
  cancels an account.
* **Business domain (optional, `domain` or `contact.domain`)**: the lead's website address,
  normalised by one normaliser (`src/business_domain.rs`) to a canonical hostname — `acme.com` and
  `https://www.acme.com/x` both store `acme.com` — and kept on `tenants.business_domain`. A value
  that is present but not a hostname is refused `422 invalid_domain` BEFORE anything is minted. A
  second call carrying a domain FILLS it when the account has none (`200 already_exists`,
  `business_domain_filled: true`); a stored domain is never overwritten by a later tag. When the tag
  sends no domain the account still works: the onboarding wizard asks for the **business domain**
  (default question, optional, admin-editable under Onboarding), the account settings screen has a
  **Business domain** field (`PUT /api/v1/settings/business-domain`), and the claim mail plus the
  first-sign-in banner say where to add it.
* **Idempotency key**: when FunnelSwift sends `idempotency_key`, it is claimed in
  `processed_provisioning_events` (`event_id = 'tag-provision-free:<key>'`) before the mint and
  marked `provisioned` with the account id after; a repeated delivery answers `200 already_exists`
  and mints nothing, and an in-flight one answers `409 in_progress`. The `lower(email)` check stays
  as the backstop for calls that send no key.

## Plans, tiers and the plan feature registry

Four live tiers: **Enterprise** (the TOP tier), Pro, Pro Monthly and Free. "Top" is established from
LIVE data, not from the name — the most expensive ACTIVE plan (`price_monthly`, then `price_yearly`,
then slug), read by one shared rule so the panel and the *Grant top tier every feature* button can
never name different plans. The registry catalogue reports the winner as `top_plan`. The plan columns
in that catalogue are a **price ladder, cheapest-first** (Free, Pro, Pro Monthly, Enterprise), and so
is the plan list on the Operator Console — `sort_order` no longer decides what the operator reads.

**The standing rule (David, 2026-09-23): the top tier gets everything.** Every key the app's feature
registry defines must be granted on the top tier. Two keys were granted by no plan at all before
this was applied, which meant the gate REFUSED the top tier: `has_calendar` (the Calendar flag) and
`bring_your_own_key` (Bring Your Own Telnyx Key).

### Where the plan × feature controls are

Operator console → **"3b. Plan Feature Registry (every gated feature × every plan)"**. It lists every
registry key with its current value for EVERY plan in one table, plus the columns `what`, `kind`,
`if_unset` (what a missing value means) and `enforced_by` (the route that enforces it).

Three controls:

| Control | What it does |
|---|---|
| **Set plan feature** | Writes one registry key on one plan. Fields: `plan` (slug, e.g. `enterprise`), `feature` (a key from the `feature` column), `value`. The response echoes the value the gate now resolves. |
| **Grant the TOP tier every missing registry key** | Re-applies the standing rule, gap-filling only: a key the top tier already grants is left untouched (a cap you set is never raised to unlimited by pressing it). Safe to press again — a second press grants nothing. |
| **Show the raw catalogue (JSON)** | The same data as JSON: `registry` (the keys), `plans` (values + `sources`), `grant_matrix`, `superset_ok`/`superset_violations`. |

### The value vocabulary (identical in the panel, the API and the gate)

* **`-1`** = unlimited / granted
* **`0`** = NOT available on this plan — the gate refuses the action (402)
* **`N` > 0** = a cap of N (the gate refuses once usage reaches N)
* On/off features (`has_calendar`, `bring_your_own_key`): non-zero = on, `0` = off

**`if_unset` matters.** A key with no value at all is NOT a denial: a *limit* with no row is allowed
(the gate is inert), while an *on/off* feature with no row is REFUSED. That asymmetry is why
`has_calendar` refused every tier: nobody had granted it anywhere.

Plan keys are stored in two places and the panel writes the right one for you: `feature_limits`
(one row per plan × key — the panel-managed grant) for most keys, and the plan's own column
(`max_leads`) where the plan model has one. An explicit `features."<key>"` override written with
"Set plan features (JSON)" resolves BEFORE a column, so if one exists the Set-plan-feature response
returns a `warning` telling you so.

### "Set plan features (JSON)" — object-shaped plans only

That action merges raw JSON into `plans.features`. Enterprise and Pro carry `features` as a JSON
**ARRAY** of marketing tags, and merging an object into an array appends an element no gate can read
— so the action now answers **400** instead of pretending to save. Grant registry keys with
**Set plan feature** in section 3b.

### What the registry does NOT cover

Nothing advertised, as of t_b578b169 + t_ab963d11 + t_66cfccff. Every plan limit that no gate read is
resolved:

| key | where its value lives | state |
|---|---|---|
| `max_tags` | `plans.max_tags` column (Free 10 / Pro 50 / Pro Monthly 50 / Enterprise -1) | **enforced** on `POST /api/v1/tags` — the 11th tag on Free is refused with 402 `Tags limit reached (10/10)…`. Releasing a tag (DELETE is a hard delete) frees the slot. Set it with **Set plan feature** (storage `plans.max_tags`). |
| `max_phone_numbers` | `plans.features` (Free 1 / Pro Monthly 5; Pro and Enterprise declare nothing, so unset ⇒ allowed) | **enforced** on `POST /api/v1/telnyx/numbers`, before the provider is called. Counts ACTIVE numbers only, so a released number frees the slot. Set it with **Set plan feature** (storage `feature_limits`). |
| `max_users` | `plans.features->>'max_users'` (Free 1 / Pro Monthly 5) | **retired** — the value was removed from the plan data (migration `000022`). This app has no surface that adds a user to an existing tenant (every signup/provisioning path creates a tenant's FIRST user, before a plan is attached), so a seat cap could never be reached. `GET /api/v1/me/usage` still reports the live user count; no plan pretends to cap it. If seat-selling is wanted later it needs a team-invite surface first, then a registry key. |
| `max_api_keys` | `feature_limits` row `Enterprise = -1` (and the `api_keys` table the key counted) | **retired** — migration `000027` deletes the row and drops the table. The API-key ROUTES were deleted in t_f06b1710 (no auth path in this crate ever read `api_keys`, so a minted key authenticated nothing); this closed the DATA and the store behind them. Measured before the change: `api_keys` held **0 rows**, its only reader was `count_usage` (removed in the same pass) and it had no inbound FK; `plans.features` mentioned no api key on any plan. Panel-side, the key had already left `src/feature_registry.rs`, so the matrix never rendered it and **Set plan feature** answers 400 `Unknown feature key 'max_api_keys'` — and the **Grant the TOP tier every missing registry key** button cannot re-seed it (it fills REGISTRY keys only). The row was a limit for a capability with no route: plan DATA, not a control. |
| `max_workflows` | `feature_limits` row `Enterprise = -1` (and the `workflows` / `workflow_steps` tables the key counted) | **retired** — migration `000028` deletes the row and drops both tables. The `workflows` module was an **operator-console control over an inert store**: `POST|GET /api/v1/workflows` + `GET|PUT|DELETE /api/v1/workflows/:id` + the activate/deactivate arms were plain CRUD and NOTHING in the crate ever evaluated a workflow (no engine, no cron, no webhook arm, no `response_rule_eval` arm), so the modal's three triggers — `missed_call`, `voicemail`, `sms` — all named events nothing dispatched; `voicemail` had already been retired by `000026` and is not a surface this app has. The store held **0 rows** (`workflow_steps` too), `plans.features` mentioned it on no plan, and the modal itself could not define a step (`{name, trigger_event}` only). The app's real automation is **Response Rules**, which IS evaluated on every inbound call (see the Response Rules row). Measured after: the registry lists 17 keys (was 18), the panel's Workflows screen is gone, and **Set plan feature** answers 400 `Unknown feature key 'max_workflows'`. |

A plan value no gate reads is a setting, not a control — if you add a limit to the plan model, add it
to `src/feature_registry.rs` and call the gate on the route that ADDS the counted row, or the two
anti-drift tests in that file will fail the build (that is deliberate). The registry is also the only
thing the console can render or grant: a `feature_limits` row whose key is not in the registry is
invisible in the plan matrix and refused by every write path, i.e. dead data — which is exactly how
the `max_api_keys` row survived one card longer than the route it described.

## Module Handlers

| Module | Handler | Description |
|---|---|---|
| API Keys | **DELETED (kanban t_f06b1710), retired to the data (kanban t_ab963d11)** | The handler, its module, `models/api_key.rs` and `POST|GET /api/v1/api-keys` + `PUT|DELETE /api/v1/api-keys/:id` are GONE. Measurement: NO auth path in this crate read `api_keys` (no `x-api-key` anywhere, no key-checking middleware; the only reader was `features::count_usage` for the plan quota), so a key minted by that route authenticated nothing anywhere — a credential no endpoint would accept. The residue t_f06b1710 carded is CLOSED: migration `000027_retire_api_keys.sql` deletes the last `feature_limits` row that sold `max_api_keys` (Enterprise -1) and DROPs the `api_keys` table (it held 0 rows, so "keep it for history" preserved nothing); `migrations/000002_api_keys.sql`, its only creator, is deleted and unregistered from the boot runner, so a fresh install never builds it either. `count_usage`'s api arm went with it. |
| Call Logs | `call_log_handler` | `GET /api/v1/call-logs` still reads `call_logs` (the billing log with cost — its `recorded` column was dropped with the voicemail surface, kanban t_1d4fc956). `GET /api/v1/call-logs/export` now reads **`inbound_calls`** — the table the console's Calls screen lists — and emits that screen's own columns, so the CSV cannot disagree with the rows on screen (kanban t_f06b1710: it used to serve `call_logs` while the screen rendered `inbound_calls`; the webhook writes the two 1:1, but `POST /api/v1/calls` can add rows only the screen's table has) |
| Contacts | `contact_handler` | Contact management. The console's Contacts screen now creates (`POST /api/v1/contacts` — the only caller of the `max_contacts` gate), edits (`PUT /api/v1/contacts/:id`) and deletes (`DELETE /api/v1/contacts/:id`) rows (kanban t_f06b1710) |
| Custom Fields | `contact_custom_field_handler` | Custom contact fields |
| Dashboard | `dashboard_handler` | Stats and overview |
| Follow-ups | `follow_up_handler` | The call-back queue (`follow_ups`). Rows are written by `POST /api/v1/calls/:id/respond` and by a `callback` response rule, and the console's Follow-ups screen now also creates (`POST /api/v1/follow-ups` — the only caller of the `max_follow_ups` gate), closes (`PUT /api/v1/follow-ups/:id`, status `completed` + `completed_at`) and deletes (`DELETE /api/v1/follow-ups/:id`) rows. Its first column resolves `f.call_id` against `GET /api/v1/calls`; it used to read `f.contact_name || f.contact_id`, NEITHER of which exists on `FollowUp`, so every row painted `-` (kanban t_f06b1710) |
| Integrations | `integration_handler` | Third-party integrations |
| Messages | `message_handler` | SMS sending (Telnyx transport) + the message log |
| Message Templates | `message_template_handler` | Saved message texts (a library — nothing sends one; no `type` column exists) |
| Plans | `plans_handler` | Plan tier management |
| Portfolio | `portfolio_handler` | Multi-account management |
| Provider Keys | `provider_keys_handler` | Telnyx/etc provider keys |
| Response Rules | `response_rule_handler` (store) + `response_rule_eval` (the evaluator) | What the service does automatically on an inbound call |
| Settings | **DELETED (kanban t_f06b1710)** | The handler, its module, `models/setting.rs` and the routes `GET`/`PUT /api/v1/settings` are GONE. Measurement: `tenant_settings` had exactly one reader (the handler's own GET) and no writer outside the handler, so a Settings panel could only have saved keys nothing reads — a decorative control. The console's Profile screen is unchanged and writes `/api/v1/auth/profile` + `/api/v1/auth/password` |
| Telnyx | `telnyx_handler` | Telnyx API bridge + the number inventory: `GET /api/v1/telnyx/numbers` (ACTIVE rows only), `POST /api/v1/telnyx/numbers` (the `max_phone_numbers` gate; buys on the platform credential, or registers a number the tenant already owns when BYOK is on) and `DELETE /api/v1/telnyx/numbers/:id` (soft delete = release, frees the plan slot). The console's Phone Numbers screen now adds and releases (kanban t_f06b1710); BYOK itself is Pro/Enterprise-only, so on Free every add goes through the platform credential — with none saved the route answers 500 `Telnyx not configured by admin` and adds nothing |
| Triggers | `triggers_handler` | Trigger automation rules |
| Voicemail | **REMOVED (kanban t_1d4fc956 — the dead surface t_b4cbe8bc measured)** | The `voicemail_handler`, `models/voicemail.rs`, the `voicemails` table and all three routes (`GET /api/v1/voicemails`, `GET|PUT /api/v1/voicemails/:id`, `GET /api/v1/calls/:id/voicemail`) are GONE; migration `000026_retire_voicemails.sql` drops the table and its orphan columns on live. Why retire rather than wire: `INSERT INTO voicemails` = 0 hits anywhere, `SELECT count(*) FROM voicemails` = 0, the webhook handled ONLY `call_received`/`call_initiated` (so the Telnyx `record_start` on the handled arm was never captured — that command is retired too), there is NO speech-to-text integration in this crate, and no served screen ever read the table. Wiring would mean inventing an STT provider, a transcription-status vocabulary and a console screen for a surface no tenant can currently reach. The orphan writers went with it: `inbound_calls.recording_url`, `inbound_calls.voicemail_url` and `call_logs.recorded` (whose only writer hardcoded `false`). `POST|PUT /api/v1/calls` no longer accepts those body fields (unknown fields are ignored) |
| Workflows | **RETIRED (kanban t_66cfccff)** | The `workflows_handler`, `models/workflow.rs`, the `workflows` / `workflow_steps` tables and every route (`GET|POST /api/v1/workflows`, `GET|PUT|DELETE /api/v1/workflows/:id`, `POST /api/v1/workflows/:id/activate`, `POST /api/v1/workflows/:id/deactivate`) are GONE, and the operator console's **Workflows** screen went with them. Migration `000028_retire_workflows.sql` drops both tables and deletes the `max_workflows` plan row; `migrations/000011_schema_fix.sql` no longer creates them, so a fresh install never builds them either. Why retire rather than wire: the store was plain CRUD with **no evaluator anywhere in the crate** (no engine, no cron, no webhook action, no `response_rule_eval` arm), so all three trigger options the modal offered (`missed_call`, `voicemail`, `sms`) named events nothing dispatched; `SELECT count(*)` = 0 for both tables; and the modal could not define a step at all (it posted `{name, trigger_event}` only, so every creatable workflow had zero steps). The product's real automation is **Response Rules** — `handlers/response_rule_eval.rs` walks a tenant's active rules in priority order on every inbound call and fires the first match (`sms` / `callback`) — and it is untouched by this retirement. `GET /api/v1/me/usage` no longer reports a `workflows` count, and `features::count_usage`'s `workflows` arm is gone with the tables |

**Affiliates are not a module of this app (kanban t_5deebeb1).** The affiliate system lives in
FunnelSwift; this app only *connects* to it, over two outbound `x-internal-key` wires, with no local
affiliate store involved: `plans_handler::notify_funnelswift_upgrade` POSTs
`{FUNNELSWIFT_URL}/api/v1/internal/affiliate/upgrade-event` when a tenant moves to a PAID plan, and
`checkout_handler` POSTs `{FUNNELSWIFT_URL}/api/v1/webhooks/conversion` when a checkout completes
with referral metadata. The former in-app `affiliates_handler` CRUD (and its `/api/v1/affiliates`
routes and admin-console panel actions) is retired.

## The served user guide (and the console it must match)

`www/guide.html` is a SERVED artifact, not just documentation: the frontend publish script
installs the repo copy byte-for-byte into the served roots, and the app's own marketing footer links it:

| repo source | served destination(s) |
|---|---|
| `www/guide.html` | the marketing root's `guide.html` (missedcallrespondr.com/guide) **and** the app root's `guide.html` (app.missedcallrespondr.com/guide) |

**The console is the spec.** Every screen claim in the guide must be checkable against the served
tenant shell `www-app/dashboard/index.html`, whose nav carries the base screens
(`Overview / Calls / Phone Numbers / Response Rules / Templates / Messages / Follow-ups / Contacts /
Tickets / Integrations / Profile`) plus the 15 capability screens (each only when its switch is on for
the workspace), the campaign screens, **Campaign Analytics** (no switch, always on, landing view) and
the agency screens. The inline guide map `window.appGuidePages` in that shell must carry one entry per
view id (the `vt*` views included, 20 of them: 15 capabilities + Campaign Analytics + Campaigns +
Campaign Builder + Number Schedule + Split Tests) — a view id with no entry makes the widget's "?"
silently disappear on that screen. A guide step that names a control that shell does not render is a
defect in the guide (kanban t_b4cbe8bc: the whole Call Log filter/detail section and the whole
Voicemails section did exactly that, and were retired).

Screens with write controls, so the guide may promise them (kanban t_f06b1710): **Calls** (table +
Refresh + **Export CSV** + per-row Respond), **Phone Numbers** (+ Add Number, per-row Release),
**Response Rules** (add/edit/delete), **Templates** (add/edit/delete), **Messages** (Send),
**Follow-ups** (+ New Follow-up, Mark done, Delete), **Contacts** (+ New Contact, per-row Fields /
Edit / Delete, custom-field definitions), **Tickets** (+ New Ticket, Edit), **Integrations**
(connect/disconnect/test), **Profile** (Save profile, Update password).

Still read-only by design: **Overview** (counters + credits) and the **Calls** row detail — there is
no search box, no status filter, no date range and no call detail panel on Calls.

## The marketing homepage (`www/index.html`) — half a generated file

`www/index.html` (served at missedcallrespondr.com) is the one served page on this app with TWO
owners, and they do not overlap:

| part | owner | how to change it |
|---|---|---|
| `<head>` — title, description, keywords, OG, canonical, favicon, schema, GA/GTM, head/body scripts | the `admin_settings.missedcallrespondr_site` row | `UPDATE` the row, then run the site-applier script (cron `4-59/5`). An edit to the head **in the file** is reverted within one tick. |
| the authored `<body>` — hero, feature cards, "How It Works", pricing | the file itself | edit the SERVED file and the repo mirror identically, then commit both and `--record` the frontends copy. The applier preserves the body and re-injects only the head, so `the site-applier script --check` stays `unchanged`. |

**The selling copy is a claim surface and is censused exactly like the guide is** (kanban
t_a31e61d8). Every feature card, "How It Works" step and pricing tier must be checkable against the
console nav above, a mounted route, or a live catalogue row:

* pricing tiers are asserted **bidirectionally against `plans` + `feature_limits` + the plan's own
  `features` JSON**, read over the app's `DATABASE_URL`. The live catalogue is `Free` (50 included
  credits, `max_phone_numbers` 1), `Pro Monthly` ($49.00/mo, 5,000 included credits,
  `max_phone_numbers` 5) and `Enterprise` (unlimited, `priority_support`). There is
  no `Starter` plan and no $29 tier: a tier name or a number that is not in those rows is a defect.
* a claim about the integration catalogue must exist in `available_providers` (10 rows: coreswift,
  deepseek, mailgun, nexweave, openai, sam_gov, sendgrid, sendiio, telnyx, twilio). There is no
  Webhook, Zapier or Slack entry, and there is no public API-key surface (`x-api-key` auth was
  retired in t_f06b1710).
* there is no scheduler and no drip: response rules act **once**, on the inbound call, so no page may
  promise a follow-up "in 24 hours".

Retired from the body in t_a31e61d8, each replaced by the real screen it was standing in front of:
"Smart Lead Routing" (business hours / area-code / keyword routing) → **Call-Back Queue**; "Call
Analytics Dashboard" (charts, conversion rate) → **Call Log & CSV Export**; "Auto-Replies &
Follow-Ups" (reply sequences) → **Phone Numbers on Telnyx**; "Integrates With Your Tools"
(Webhooks/Zapier/Slack) → **Connect Your Own Providers**. `www/index.html.marketing`, an
unreferenced served duplicate of the same page, was deleted from both repos with a
`location = /index.html.marketing { return 404; }` rule.

## Outbound SMS (the send path)

`POST /api/v1/messages` (kanban t_2ed95642) is the tenant console's Send Message form and the only
writer of `messages` rows. It now transmits: an `outbound` message calls
`POST https://api.telnyx.com/v2/messages` with the stored `telnyx_config.api_key` +
`messaging_profile_id` and the caller's own ACTIVE `phone_numbers` number as `from`.

- **Configuration.** Admin console -> *Telnyx Config & Numbers* -> *Save Telnyx config*
  (`PUT /api/v1/admin/telnyx-config`, fields `api_key`, `profile_id`, `messaging_profile_id`). With
  no `api_key` or no `messaging_profile_id` the route answers `503`
  (`Text delivery is not configured: …`) and writes **no** row — nothing was attempted, so there is
  nothing to record.
- **The stored status is the provider's answer, never the request.** `queued` on an accepted send;
  `sent` / `delivered` only when Telnyx's own `to[].status` says so; `failed` on a refusal.
  `sent_at` is NULL until the provider reports a hand-off and `delivered_at` stays NULL until a
  delivery event says otherwise. A word this app has not seen is stored as `queued` (accepted,
  nothing claimed).
- **A refusal is stored before the caller is told.** A non-2xx answer (or a failure status inside a
  2xx) becomes a `failed` row carrying Telnyx's own words, and the caller gets **424** with that
  reason; the console shows it and reloads the log. `provider_message_id` holds Telnyx's message id.
  (424 Failed Dependency, not 502: Cloudflare replaces an origin **502/504** with its own error page
  — measured on this host 2026-10-02 — so a 502 would hand the operator a JavaScript parse error
  instead of Telnyx's sentence. 4xx bodies pass through the edge verbatim.)
- **Delivery events.** `POST /api/v1/telnyx/webhook` (public) applies the MESSAGE events —
  `message.sent` moves a row to `sent`, `message.finalized` to `delivered` (setting `delivered_at`)
  or `failed` — matched by `provider_message_id`. A `delivered` row is terminal; an event whose id
  matches no row changes nothing (including every `message.received`, which this app does not store).
- **Every delivery is verified before a byte of it is read** (kanban t_0e4ae7b7). The receiver is
  anonymous because Telnyx cannot present a session — its credential is the delivery's own Ed25519
  signature: base64 `telnyx-signature-ed25519` over the raw bytes `<telnyx-timestamp>|<body>`,
  against the account public key from Telnyx Mission Control, with a 5-minute freshness window and a
  replay guard. A delivery that fails any arm is answered **401** (missing / mismatched signature,
  tampered body, stale or unreadable stamp, replay) and **nothing is applied**. There is no
  universal Telnyx key, so the receiver is configured per deployment: set **`TELNYX_PUBLIC_KEY`**
  (base64, 32 bytes) in the deploy env. **It fails CLOSED** — while that key is unset every
  delivery, correctly signed or not, is refused `503 telnyx_verification_not_configured` and logged
  at ERROR; `TELNYX_SIGNATURE_TOLERANCE_SECS` (clamped 30..86400, default 300) widens the freshness
  window without a rebuild. The boot log names the posture.
- **`TELNYX_API_BASE`** overrides the API host (default `https://api.telnyx.com`), exactly as
  `PAYPAL_API_BASE` does for the PayPal verify call. It exists for acceptance runs against a stub
  server; unset behaviour is byte-identical to the production host.
- **Inbound** is a recording arm, not a transport: a hand-recorded `direction=inbound` row is stored
  `logged` with `sent_at` NULL and nothing is transmitted.

### Twilio (platform provider)

The operator panel at Admin -> Ops -> Twilio calls `GET /api/v1/admin/twilio-config` and
`PUT /api/v1/admin/twilio-config` with body `{account_sid, auth_token, default_from_number}`. The
Auth Token is shown masked, and re-posting the masked value keeps the stored one. Saving validates
the credential against Twilio's Account API and reports `validated` / `validation_error`. Configure
each Twilio number's Voice webhook AND Status callback to
`https://app.missedcallrespondr.com/api/v1/twilio/webhook` (numbers bought through the app are
configured automatically). Inbound calls and texts are verified against the Twilio
`X-Twilio-Signature` header, so the Auth Token must be the account's real token.

## ConsentLayer sender-side opt-out push (kanban t_962987)

`src/consent_push.rs` reports this app's OWN opt-outs to ConsentLayer as suppression events, after
the local row is committed and off the request path (spawned task, 3 s timeout, at most 2 retries on
5xx / `retryable: true`, 4xx logged and never retried). Env only, never code:
`CONSENT_LAYER_URL` + `CONSENT_LAYER_PUSH_TOKEN` (the `system_integration` credential whose
`source_system` is `missedcall_respondr`, pilot tenant `01a2d2a4-34dc-7684-9d6d-76635726d0b9` until
the product tenant lands) — both live in `/opt/swift/secure/consent-push-missedcall.env`, added to
the compose `env_file` list; either unset turns the push off with one log line.

- **SMS unsubscribe list** — `sms_suppression` written with `reason = 'manual'` at
  `POST /api/v1/sms/opt-in` (`opt_in: false`, `src/handlers/sms_handler.rs`). Body: phone in E.164
  (`sms::normalize_phone` gives the last 10 digits, so a 10-digit value is pushed as `+1<10>` — a
  ConsentLayer `+5555550101` would be a different identity from `+15555550101`), `channel: sms`,
  `purpose: null` (every purpose), `action: suppressed`, `reason: opt_out`, actor
  `respondr_unsubscribe_list`, idempotency key
  `missedcall_respondr:sms-suppression:<tenant_id>:<phone_normalized>:<first_opt_out_at>`. The row's
  `first_opt_out_at` is the anchor and a fresh opt-out after a lift gets a new one (the ON CONFLICT
  updates it when `opted_out` was false).
- **NEVER a Telnyx STOP/START keyword.** A verified inbound text is already relayed to ConsentLayer
  `/webhooks/texts/missedcall` (`consent_relay.rs`); a START is a lift and only a ConsentLayer admin
  may record one. The push is gated on `reason = 'manual'`.
- **Email do-not-mail list** — `email_suppressions` written by `compliance::suppress` (unsubscribe
  link, one-click POST, operator screen) and by the MCP `create_suppression` door. Body: `channel:
  email`, purpose from the class (`notification` → `service`, `bulk` → `marketing`, `transactional`
  → `transactional`, `all` → null), `action: revoked`, `reason: opt_out` (bounce / complaint only
  for those reasons, and those block every class), idempotency key
  `missedcall_respondr:email-suppression:<tenant_id>:<address>:<mail_class>:<row_id>` (the row id is
  the anchor — a re-added suppression after a DELETE is a new row, hence a new event).
- **Skipped on purpose:** `compliance_events.rs` (the Mailgun webhook) writes its rows with
  `source = 'provider_event'` and is never pushed — the provider feed already records it.

## Response Rules (the call-path evaluator)

`response_rules` (kanban t_31f9cf38) is **evaluated**, not just stored. Before this change it was
CRUD-only: the consoles offered the screen and both guides promised "the rule is evaluated on every
inbound call", while no inbound-call path read the table — no rule had ever fired.

- **Where it runs.** `POST /api/v1/telnyx/webhook` (`telnyx_handler::webhook`), on
  `call_received`/`call_initiated`, after the tenant is resolved by the CALLED number, the credit is
  taken and `inbound_calls` / `call_logs` are written. The evaluation is SPAWNED (like the CoreSwift
  lead push), so a slow provider call can never delay the call-control answer Telnyx is waiting for.
  The Ed25519 check above runs BEFORE any of that: an unverified delivery never reaches this arm.
- **The call-control reply is `{"commands":[{"type":"answer"}]}`** (kanban t_6e679d39). The handled
  arm answers the call and asks Telnyx for nothing else; the `gather_using_audio` command it used to
  carry is retired, judged by measurement: (a) nothing consumed the digits — the receiver matches
  only `call_received`/`call_initiated`, so the `call.gather.ended` event Telnyx sends when a key is
  pressed (the Telnyx OpenAPI spec: its payload carries `digits` and a `status` of
  valid|invalid|call_hangup|cancelled|cancelled_amd|timeout) was acked with `{"commands":[]}` and the
  digit reached no route, task or row; (b) there was nothing to press it for — a gather with neither
  `audio_url` nor `media_name` plays no prompt, so the caller hears silence and is never told to
  press anything, and a census of every served root plus the `www*` assets for
  gather/DTMF/IVR/keypad/press-a-digit found no promise anywhere; (c) the command was not the
  provider's shape — the spec defines no `options` key (0 occurrences in the OpenAPI document) and
  the option names sent (`max_digits`, `inter_digit_timeout_ms`) do not exist in it (the documented
  keys are `maximum_digits` / `inter_digit_timeout_millis`), while `invalid_audio_url` held the
  literal `"default"`, not a URL of a WAV/MP3 file; (d) this app has never taken a call
  (`phone_numbers` = 0, `telnyx_config` = 0, `inbound_calls` = 0). Answering is unchanged, so the
  credit, the `inbound_calls`/`call_logs` rows and the spawned CoreSwift push / rule evaluation are
  exactly as before, and every other event — `call.gather.ended` included — is still acked with
  empty commands.
- **Order.** `SELECT … WHERE tenant_id = $1 AND is_active = true ORDER BY priority ASC, created_at
  ASC`. The FIRST rule whose trigger matches fires and the rest are skipped for that call; no match
  means no action. `priority` was added by migration 000025 (`INTEGER NOT NULL DEFAULT 100`); the
  console's list is ordered the same way, so the screen shows the evaluation order.
- **Triggers** (`trigger_condition`): `all_missed_calls` (every inbound call — this service records
  every ring as missed, then answers the call and asks nothing more of it; see the call-control reply
  above and the Voicemail row of Module Handlers, kanban t_1d4fc956),
  `specific_numbers`
  (`schedule.numbers`, matched on digits with a >= 7-digit floor so a 10-digit local form matches the
  E.164 caller), `time_of_day` (`schedule.window.start/end`, "HH:MM", a window may cross midnight),
  `day_of_week` (`schedule.days`, `mon`…`sun`, UTC — the clock the store uses).
- **Actions** (`response_type`): `sms` texts the caller from the number they dialed, through the SAME
  transport as the manual send (`message_handler::send_rule_sms` → `deliver_outbound`), so the row in
  `messages` carries the provider's own status/timestamps. `callback` inserts a `follow_ups` row
  (`follow_type='call_back'`, due in an hour, `pending`) — the same record `POST /api/v1/calls/:id/respond`
  writes, listed on the console's Follow-ups screen. Nothing dials by itself.
- **`email` and `voice` are refused** (`400`, naming the field): an inbound call carries no email
  address to reply to, and this service has no outbound-call transport. The consoles no longer offer
  them; `CREATE`/`UPDATE` validate the whole stored shape (`response_rule_eval::validate_rule`), so a
  rule that could never fire cannot be stored (an empty SMS body included).
- **What a text needs.** The same `telnyx_config` credential as the manual send. With it missing the
  rule still fires and is logged, but no row is written — nothing was attempted. The console's
  Response Rules screen and the user guide both say so.
- **Plan limit.** `max_rules` is counted from this table and enforced on `POST /api/v1/response-rules`.
  The automatic reply itself is NOT run through `max_messages`: dropping a missed-call reply mid-ring
  would break the product's one promise with nothing to show for it, and the row still counts towards
  the tenant's total.
- **Templates are not involved.** `message_templates` is a library of saved text; a rule holds its own
  `response_content.text` and no placeholder is substituted anywhere in the sent message.

## Voice + texting drop-in modules (the 15 parked capabilities)

David 2026-12-27 (kanban t_79a51143). Sixteen self-contained capabilities live in the path crate
`crates/respondr-voice-text` and store in the `respondr_*` tables created by
`migrations/000124_respondr_voice_text.sql`. Every one is ON by default twice over — a capability a
new build adds ships switched on for every workspace with no env edit (David's standing rule, Duet
01MAY9P0W58AXFS99VSQD0MX43): the app-wide switch (crate `Switches::from_env`) is on unless the
feature is named off (`-slug` in `RESPONDR_FEATURES` or `RESPONDR_FEATURE_<NAME>=0`), and an account
with no `respondr_tenant_features` row is on; only a row with `enabled = 0` turns it off for that
client.

| Capability | Switch key | What it does |
|---|---|---|
| Voice Receptionist | `voice_receptionist` | Answers an inbound call, takes a message, texts the caller the booking link |
| Outbound Caller | `outbound_caller` | Places an outbound call through the gate (quiet hours, consent, frequency) |
| Call Recording | `call_recording` | Records + transcribes a call, scores urgency, alerts the owner on a hot lead |
| Voicemail Drops | `voicemail_drop` | Leaves a pre-recorded voicemail at a scheduled time |
| Thread Booking | `thread_booking` | Books a CoreSwift calendar slot from an SMS thread |
| Two-Minute Alarm | `two_minute_alarm` | Alerts the owner two minutes after an unanswered call |
| Lead Finder | `lead_finder` | Asks the caller two questions by SMS, scores the answers, saves the lead |
| Agent Hub Link | `hub_link` | Hands a missed call to an Agent Hub deployment (`/hooks/missedcall/<key>`) |
| 10DLC Intake | `tendlc_intake` | Collects the business registration details for a messaging campaign |
| 10DLC Gate | `tendlc_gate` | Blocks SMS sends until the registration is approved |
| Quiet Hours | `quiet_hours` | Holds non-staff sends/calls outside the configured local window |
| Consent Records | `consent_records` | Append-only granted/revoked consent per phone + channel |
| Kill Switch | `kill_switch` | One per-account emergency stop for every non-staff send and call |
| Pause by Text | `pause_by_text` | STOP / START / PAUSE keywords pause or resume the caller's own texts |
| Leak Check | `leak_check` | Chases an incomplete capture flow that never finished |

### Availability vs use — the use gate (`RESPONDR_USE_ENABLED`)

David 2026-12-28 (Duet 01MAY9WHXG, correcting 01MAY9P0W58AXFS99VSQD0MX43): "the features need to be
turned on but the use of them don't have to be turned on until I'm ready." Two switches, not one:

- **Available** — every capability is ON for every account (the section above), so the screens,
  menus, settings, builders and templates show and can be set up.
- **Used** — `RESPONDR_USE_ENABLED` in `/etc/swift/env/missedcall.env`. **Unset, `0`, `false` or
  `off` = use is off, and that is the default.** While it is off NOTHING runs or sends: no campaign
  starts or runs, no outbound text or call is dispatched (the console's Send Message form, response
  rules, the held-text queue, carrier keyword / booking replies, the crate's send + dial gate and
  its 15-second worker), no inbound call or text is auto-answered by the receptionist or a campaign
  flow, no Agent Hub hand-off leaves, and `RESPONDR_VOICE_TEXT_EVENTS` is not fed to the crate —
  the app's own receiver records the delivery exactly as before. A capability switched on, and an
  `enabled = 1` row in `respondr_tenant_features`, are **not** permission to use it.
- What stays the same behind the gate: consent, 10DLC and connected-number checks still run on
  every send and dial once `RESPONDR_USE_ENABLED=1`.
- What is NOT paused by it (it is the base product's telephone line, not one of the twenty
  capabilities): the inbound-call path itself — a ringing call on a connected number is still
  recorded, and answered / forwarded to the account's own forward number as it was before.
- Where it shows up: `GET /api/v1/voice-text/features` carries `use_enabled` beside `wiring`; the
  MCP tool `missedcall_vt_features` answers the same field; a refused send or dial answers **409**
  with the sentence `Sending and campaigns are switched off until the owner turns them on
  (RESPONDR_USE_ENABLED). Everything can still be set up.`
- To switch use on: set `RESPONDR_USE_ENABLED=1` in `/etc/swift/env/missedcall.env`, recreate the
  container (`deploy-missedcallrespondr.sh` or a compose recreate), then confirm
  `use_enabled: true` in that endpoint. The crate reads the same variable
  (`Config::use_enabled`); the host reads it in `src/use_gate.rs`.

### How the wiring is switched on

- `RESPONDR_VOICE_TEXT=1` mounts the crate router and spawns its 15-second worker. Unset, the app
  behaves exactly as before: no router, no worker, no background query.
- The crate router is merged in `src/main.rs` (`crate::voice_text::mount`) and is NOT inside the
  `/api/v1` auth boundary: `POST /respondr/telnyx/webhook` checks the Telnyx signature, and
  `/respondr/admin/*` requires `Authorization: Bearer $RESPONDR_ADMIN_KEY` (24+ characters; unset
  means every admin call is refused). Keep it behind the app's own admin access in production.
- `voice_text::build` refuses to mount when the fleet Telnyx key cannot be read from `telnyx_config`
  and logs the reason once at boot.
- `RESPONDR_VOICE_TEXT_EVENTS=1` (second switch, separate from the mount) feeds verified Telnyx
  deliveries from the app's own receiver `POST /api/v1/telnyx/webhook` into the crate's event entry
  points (`events::on_call_event` / `events::on_inbound_sms`). Set in `/etc/swift/env/missedcall.env`
  since 2026-12-28 so the receptionist, consent-keyword, lead-finder and recording entry points act
  on real deliveries. Unset, the app's own telephony handling is the ONLY handler of a delivery,
  exactly as before. The crate's per-app + per-workspace switches are still checked before anything
  acts on an event; the app's own receivers are never short-circuited.
- The crate's store (`PgStore`, `crates/respondr-voice-text/src/store/postgres.rs`) runs on the
  SERVICE pool (`app.service = on`). The 13 `respondr_*` tables that carry `tenant_id` are under
  the standard `tenant_isolation` policy with a TEXT tenant id; `respondr_tenants` is the one table
  in `tenant_isolation_exempt`, with its reason.
- `respondr_hub_links.shared_secret` is sealed at rest: the app's own doors (console
  `PUT /api/v1/voice-text/hub-link` and the MCP tool `missedcall_vt_set_hub_link`) write the
  `enc:v1:` ciphertext of the app's provider-key crypto (`PROVIDER_KEY_ENC_SECRET`), and
  `voice_text::SealingHub` opens it just before the Agent Hub hand-off. A link saved through the
  crate's own operator admin route (`PUT /respondr/admin/clients/:id/hub-link`, `RESPONDR_ADMIN_KEY`)
  is still stored as given — re-save it through the console to seal it.
- MCP door (`POST /mcp`): 104 tools — the 79 existing ones plus the voice/texting set: the gate
  answer `missedcall_vt_features`, one read tool per capability
  (`missedcall_vt_voice_receptionist` … `missedcall_vt_leak_check`) and nine writes
  (`missedcall_vt_set_feature`, `_queue_callback`, `_queue_voicemail_drop`, `_set_hub_link`,
  `_unlink_hub`, `_save_tendlc_intake`, `_set_tendlc_status`, `_record_consent`,
  `_set_kill_switch`). They answer the same payloads as the console panels and never return the
  hub secret or the 10DLC tax id.

### ONE Lead Bank provenance

`leads` carries the provenance pair stamped at creation (migration 000124):

| column | meaning |
|---|---|
| `campaign_id` | `campaigns.id` the lead came from; NULL = no campaign attached |
| `campaign_name` | snapshot of the campaign name at capture time |
| `arrival_channel` | `voice_receptionist` / `missed_call_textback` / `outbound_caller` / `voicemail_drop` / `sms_reply` / ... ; NULL = unknown |
| `arrival_detail` | free-form detail (the module that captured the lead) |

`GET /api/v1/leads` accepts `campaign_id`, `arrival_channel` and `tags` (comma-separated; every
tag must be on the lead) in addition to `status` and `search`; the filters combine. The console
Leads screen renders them above the table and shows **Came from** / **Arrived via** columns.
Every module that captures a lead stamps these columns at capture (the crate's
`PgStore::save_lead` writes the `respondr_leads` record and the `leads` row together); nothing is
re-derived later and an unknown value stays NULL.

## Campaigns and campaign analytics

The campaign screens are the crate's own campaign app (`crates/respondr-voice-text/ui`, copied to
`www-app/dashboard/modules/campaigns/` and `www-admin/modules/campaigns/`), mounted by
`www-app/dashboard/modules/voice-text-campaigns.js` (tenant) and `www-admin/modules/voice-text-campaigns.js`
(operator).

- **Tenant tabs:** `Analytics | Template library | Campaign builder | Number schedule and split tests`
  (`mountCampaigns` in `campaigns-app.js`). Four switches gate the last three —
  `campaign_templates`, `campaign_flows`, `campaign_switching`, `split_testing` — and each nav entry
  (`vtCampaigns`, `vtCampaignFlows`, `vtCampaignSwitching`, `vtSplitTesting`) appears only when
  `GET /api/v1/voice-text/features` says it is on. **Analytics has NO switch** (Duet 01MAX68W1V):
  view id `vtCampaignAnalytics`, a permanent nav item in `sec-overview`, the first screen after
  sign-in, never gated on `/features`.
- **Template library** groups cards Core / Voice receptionist / Smart texting, filters by search,
  strategy, temperature and good-for; `Use this template` creates a campaign in the builder;
  `docx` / `txt` / `json` download links.
- **Vertical text-back templates:** the Smart texting group also carries ready-made missed-call
  text-back templates for 44 business niches (HVAC, plumbing, dental, legal, auto, coaching and
  more), three per niche — Apologize, With another client, Discount. Each is one short SMS (under
  160 characters); the `{business}`, `{caller_first_name}`, `{booking_link}`, `{next_open_date}`
  and `{next_open_time}` placeholders are filled in when the text goes out.
- **Emoji picker + SMS counter (front-end, both consoles):** a small 😊 button beside every message field (Send Message composer, Message Templates, Response Rules, Campaign builder text steps) opens a searchable emoji picker (by name/keyword, categories, recents kept on the device, optional skin tone); inserting happens at the cursor. Under an SMS field a live counter shows GSM-7 (160/153) vs UCS-2 (70/67) — an emoji moves the text to UCS-2 and the segment count changes at once; Send warns before sending if that makes it 2+ segments. No route, no DB change; emoji are plain UTF-8 in the body.
- **Campaign builder** (visual builder, flow canvas): drag steps from the palette, drag between output chips, edit the
  selected step on the right, `Fit to screen`, `Check` (validate), `Save`, `Go live` / `Pause`; the
  `Checks` card lists problems. Step types include `play_recording`, `menu`, `capture_voicemail`,
  `send_sms`, `wait_for_reply`, `offer_times`, `send_booking_link`, `offer_callback`, `notify_owner`,
  `owner_summary`, `close_lead`, `transfer`, `wait`, `split_test`, `schedule`.
  The canvas itself is the fleet-shared block-map component (`www-app/dashboard/modules/campaigns/shared/flow-canvas.js`
  + `.css`, a byte-identical copy of `/opt/swift/shared/js/`, the same one Agent Hub's Flows tab uses;
  `scripts/flow-canvas-parity.sh` fails on drift). `flow-canvas.js` beside it keeps Respondr's own
  `NODE_TYPES` / `ports(node)` / `quickCheck(flow)` and maps a campaign flow onto that canvas: one box
  per step (name on the canvas as the title, icon + step type + id as the subtitle, its words and
  numbers as preview lines, Respondr's group as a badge), a chip per output, one line per edge, and
  `quickCheck` problems draw the box red with a `!` badge. Click a box to edit it in the inspector,
  drag it to arrange it, drag a chip onto another box to connect it, `✕` on the selected box or
  Delete removes it (Start cannot be deleted), click a line and press Delete to remove that line.
  The console links `modules/campaigns/respondr-ui.css` (which imports the shared `flow-canvas.css`).
- **Keyword filter (inbound-text campaigns):** `Flow.trigger_keywords: Vec<String>` (serde default
  empty; `flow.keyword_match(text)` in `campaigns/flow.rs`) — an inbound-text campaign starts only
  when the whole first message matches one of the keywords, the same normalisation as
  `features::keyword` (lowercase, punctuation trimmed, spaces collapsed). Empty list = any first
  text starts it (unchanged). STOP / START / HELP go to consent first (`consent::handle_keywords`
  runs before the pick) and are refused as keywords; validation also refuses empty, over 40
  characters, duplicates, more than 20, and keywords on any trigger other than `inbound_text`.
  Builder UI: the `Starts on these keywords` chip list under the flow canvas (`#vt-keyword-chips`, add
  by Enter / `Add keyword`, comma-separated, `×` removes) is shown for inbound-text campaigns only.
- **Placeholder defaults editor:** the `Placeholder defaults` card (`#vt-placeholder-defaults`) in
  the builder edits `campaign.vars` on screen — one box per `flow::PLACEHOLDERS` entry (blank =
  account value). `Save` sends `{ flow, name, vars }` to `PUT .../campaigns/{id}`; only non-empty
  boxes are sent, so a blank never overrides the account's own knowledge. Master templates stay
  admin-only (`/respondr/admin/campaign-templates` still answers 401 to a workspace token).
- **Number schedule** (`scheduleScreen`, schedule switching): what runs on the number now (manual switch → first matching
  time slot → default), `Switch now` for 1 hour / 4 hours / a day / until switched back, `Back to the
  schedule`, `Default when no time slot matches`, `Week at a glance` heat grid, `Time slots` with
  `Add a time slot` / `Remove` / `Save schedule`, and `Split tests` (`Start split test`, `Stop`).
- **Analytics dashboard** (`analytics.js` `renderDashboard`): period buttons `Last 7 days` / `Last 30
  days` / `Last 90 days`; KPI cards `Missed calls caught`, `People in campaigns`, `Texts sent` (with
  quiet-hours held / not sent), `Receptionist minutes`, `Credits used` (meter against the plan);
  `By day` chart with `Show table` / `Show chart`; `Credits by action`; `When calls are missed`
  heatmap; `Call menu choices`; one card per split test with `Winner` and verdict; `By campaign` and
  `By schedule` tables (sortable columns; reply and booking rates). Admin adds a `By client` table.
- **Operator screen** (`admin.missedcallrespondr.com`, Campaigns & Engagement → Campaign Templates,
  view id `campaign-templates`, `mountAdmin`): tabs `All clients analytics` (always on, opens first),
  `Master template library` and `Monthly template drops`. The library tab assigns a template to a
  client account, downloads `docx` / `txt` / `json`, and edits **Plans and release** — the payment
  plans a template belongs to (none = every plan) and an optional release date — via
  `PUT /respondr/admin/campaign-templates/:tid/plans`; the master copy stays the library copy and
  the client's plan is read from its active `tenant_plans` row (`library::plan_for`, default
  `free`). The drops tab queues library templates for a release month linked to plan slugs
  (`respondr_template_drops` + `respondr_template_deliveries`, `POST /respondr/admin/template-drops`,
  `POST .../release`, `DELETE .../:id`): on the release date the worker tick delivers one row per
  (drop, template, account) to matching plans and the client sees it marked `New this month`
  (`LibraryItem.delivered` / `.new_this_month`); templates in a drop stay out of every library
  until delivered. The routes `/respondr/admin/campaign-templates*`, `/respondr/admin/template-drops*`
  and `/respondr/admin/analytics` answer only for a platform-admin session; the app's campaigns
  middleware checks the session role and adds `RESPONDR_ADMIN_KEY` server-side.
- **Guides + inline help:** every one of these screens is documented in `www-app/guide.html`
  (Campaign Analytics, Campaigns, Voice & texting capabilities, Leads, Agency portal), in
  `www-admin/admin-guide.html` (Voice and texting capabilities, Campaigns, Campaign analytics,
  Campaign Templates) and in `www/guide.html`; the inline guide maps in both shells carry an entry
  for every one of the 20 `vt*` view ids and for `campaign-templates` plus the other admin views.

## Monitoring

- Logs: `journalctl -u missedcallrespondr -n 100 --no-pager`
- Health: `curl http://localhost:8088/api/health`
- DB: a psql session on the MissedCall Respondr database

## Payments and the PayPal webhook receiver

- Checkout sessions: `/api/v1/checkout/create`, `/api/v1/checkout/sessions`; providers are
  configured via `/api/v1/payment-providers` (admin console -> Payment providers).
- `POST /api/v1/webhooks/paypal` is **signature-verified before anything is written or dispatched**
  (kanban t_5cf44e1b). The four `paypal-transmission-*` headers are required and the signature is
  checked against PayPal's `verify-webhook-signature` API, authenticated with the REST
  `client_id:client_secret` and verified against `PAYPAL_WEBHOOK_ID` (or the `webhook_secret` of the
  active `paypal` provider row — no redeploy needed). Fail-closed replies, in order:
  `401 missing_paypal_signature_headers`, `503 paypal_not_configured` (no webhook id or no
  credential: PayPal is **not** called and nothing is written),
  `401 paypal_verification_api_error` / `401 paypal_verification_unreachable` (the verdict itself
  could not be obtained), `401 signature_verification_failed` (a real FAILURE verdict). Only a
  verified event reaches `payment_webhook_events` and fulfilment.

## Deployment

The binary is IMAGE-BAKED (no bind mount), so `systemctl restart` / `docker restart` re-runs the
OLD binary and is **not** a deploy:

```bash
the MissedCall Respondr deploy script        # rebuilds image, recreates the container,
                                                   # proves sha256(repo) == sha256(container)
the MissedCall Respondr deploy script --verify   # parity + health only
```

## Cleaning up test rows (the fleet dry-run tool)

Test data may go without a per-row approval; **anything that is not provably test data needs the
owner's named approval.** The fleet tool finds the candidates and prints them — it never deletes on
its own:

```bash
python3 /opt/swift/fleet/remove-test-rows.py --app missedcallrespondr          # dry run
python3 /opt/swift/fleet/remove-test-rows.py --app missedcallrespondr --out /tmp/mcr-test-rows.json
```

The dry run is **read-only by construction** (every query runs inside `BEGIN READ ONLY`) and prints
the row count of every scanned table before and after the scan — identical counts are the proof that
nothing was written.

**What qualifies:** a non-routable address (`@example.com`, `*.invalid`, `*.test`, `*.local`) or a
machine identity at a local-part boundary (`probe-`, `canary-`, `verify`, `bounce+`, `zz…`, `dbg…`),
or a row inside a workspace stamped with a `probe_harness` marker. **What does not:** a name that
merely looks like machinery, a harness-ish token in the middle of an address, or a person-shaped
address on a fleet mail domain — those are listed as **report-only** and are never deletable.

**What is refused outright:** delivery sinks (`nobody-sink@…`), standing `verify-fixture-…`
accounts, the protected addresses, real customer rows (a row with no test evidence is not listed at
all), and workspace roots (`tenants`) — a root cascades, so the app's own purge action owns it.

**Deleting** needs three things at once: `--execute`, a **named approval** (`--approval "David
<date> approved <sha>"` or a kanban card id), and `--from <listing.json>` from a dry run less than an
hour old. The app's owning lane must run it. Only the ids in that listing are removed; every tier is
re-derived against the live rows first, a changed row refuses the whole batch, and the run writes a
JSON backup + receipt under `/opt/swift/audits/remove-test-rows/`.

Full guide: `/opt/swift/docs/fleet-remove-test-rows-dry-run-2026-12-06.md`.

## Spam Shield (operator)

Call-screening add-on; **ships off** for every account.

- Server switch: `SPAM_SHIELD_ENABLED=true` in `/etc/swift/env/missedcall.env`, with
  `SPAM_SHIELD_CONTACT_LOOKUP_URL=https://coreswiftcrm.com/api/v1/internal/contact-lookup`.
- Per account: **Spam Shield** in the admin console (Overview & Ops) → **Release** the workspace
  (`spam_shield_settings.operator_released = true`, row defaults `mode = 'off'`); same screen sets Off / Watch / On
  and Unrelease. The owner then picks Off / Watch / On on their **Spam Shield** screen (sidebar → Call Screening).
- Routes: `GET /api/v1/admin/spam-shield`, `PUT /api/v1/admin/spam-shield/:tenant_id` `{operator_released?, mode?}`
  (platform-admin only; live without release is refused 409).
- **Watch** (observe) rings as usual and records what it would have done — sends nothing, no sending switch needed.
- **On** (live) needs `RESPONDR_USE_ENABLED=1` (app-wide sending switch) and an empty `not_wired()` list.
- Contact lookup uses the workspace's CoreSwift key from `provider_keys` (provider `coreswift`) as `workspace_key`.
- Endpoints: `/api/v1/spam-shield/{settings,calls,calls/:id/feedback,numbers,report}` (owner screen calls all of them).
- Never records audio (transcription stops before the owner connects).
