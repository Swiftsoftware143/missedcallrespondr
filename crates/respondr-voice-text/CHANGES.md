# Change list: MissedCall Respondr voice and texting update (Dec 27, 2026)

Source: the parked MissedCall Respondr list (15 items; the 16th was deleted on David's Dec 27
order) in the "Agent Hub session audit", and
David's Dec 27 decision that anything voice or text belongs in MissedCall Respondr.

## Built (one module each, all behind switches that are off by default)

| # | Item | Module | Notes |
|---|---|---|---|
| 1 | Voice Receptionist | `features/receptionist.rs` | After hours by default or always; says it's an automated assistant; answers from `knowledge.faq`; books 3 CoreSwift slots by voice; transfers to owner on request; takes a message (CoreSwift note + owner text); turn limit. |
| 2 | Outbound Caller | `features/outbound_caller.rs` | Callback 60 s after a missed call (setting); voice consent required; machine detection; a person gets the receptionist. |
| 3 | Call recording and urgency scoring | `features/recording.rs` | Announcement spoken before recording starts; transcript + recording link to CoreSwift; 0–100 score; hot-lead text to owner at 70+. |
| 4 | Voicemail drops | `features/voicemail_drop.rs` | Plays after the beep, hangs up; a live person gets a short line instead of the recording. Treated as a call (consent, hours, limits). |
| 5 | Book inside the text thread | `features/thread_booking.rs` | Numbered slots + booking link; reply 1–3 books; offer lasts 30 min. |
| 6 | Two-minute alarm | `features/alarm.rs` | Pages the VA once when a missed call has no text after 120 s; sends from the alert number. |
| 7 | Text-back that finds leads | `features/lead_finder.rs` | Caller-name and line-type lookup; no text to landlines; asks the client's qualifying questions; scores; pushes to CoreSwift with tags. Only people who called. |
| 8 | Link an existing Respondr account | `features/hub_link.rs` | Hands missed calls to the client's Agent Hub deployment through its existing missed-call hook; Respondr then skips its own text-back (no double texts); falls back to Respondr if the hub call fails. |
| 9 | Texting registration in the intake | `features/tendlc.rs` | All brand/campaign fields, checked for common carrier rejections before saving. |
| 10 | 10DLC send gate | `gate.rs` | No text before approval. Status set by admin route (or imported). |
| 11 | Quiet hours and text limits | `gate.rs` | 8am–9pm in the lead's time (area code, else client zone); 3 unprompted texts and 3 calls per person per 24 h; held messages go out at 8am. |
| 12 | Consent records | `features/consent.rs` | Append-only, never deleted; CSV export (formula-safe); STOP honored across the whole client account for texts and calls. |
| 13 | Per-client kill switch | `features/kill_switch.rs` | Stops every text and call for the client; staff alerts still go. |
| 14 | Pause or cancel by text reply | `features/pause_by_text.rs` | PAUSE, RESUME, SKIP; cancel needs CANCEL PLAN then CONFIRM. |
| 15 | Leak Check text intake | `features/leak_check.rs` | LEAK keyword = recorded consent; asks business name and main number; tells the VA. |

Shared: `gate.rs` (the only way out for texts and calls), `events.rs` (hooks for Respondr's
existing webhook and missed-call path), `worker.rs`, `routes.rs` (admin JSON, bearer key),
`store.rs` + `store/sqlite.rs`, migrations for SQLite and Postgres, `examples/host_wiring.rs`.

## Design choices worth knowing

- "CANCEL" alone is a carrier opt-out word, so it is treated as STOP; plans cancel with "CANCEL PLAN".
- STOP blocks both texts and calls for that number across the client's account.
- Florida numbers need written consent (any source not starting "verbal") for unprompted texts and calls.
- The missed-call text-back doesn't need a consent record unless `RESPONDR_TEXT_BACK_REQUIRES_CONSENT` is on (matches today's behavior).
- Every text-back or unprompted text gets "Reply STOP to opt out." if it doesn't mention STOP.
- A refused or held send is never silently retried: held sends become a job that is checked again; refusals (opt-out, kill switch) drop the job.

## Left out on purpose

- The 12 voice/SMS features already live in Agent Hub (SMS channel, Callback Closer, inbound SMS agent, reminder texts, follow-up texts, SMS consent/STOP, alerts, numbered menu, Texting Registrar, SMS broadcasts, inbound voice line, report line). They stay in Agent Hub, unchanged.
- SMS/WhatsApp broadcasts: David placed them with Respondr, but SMS broadcasts are already deployed in Agent Hub (switch off), so they are on the "may move later" list, not rebuilt here. WhatsApp stays in Agent Hub as a chat channel.
- A Postgres `Store` impl (tables are provided).
- Submitting 10DLC to Telnyx (Agent Hub's Texting Registrar or the portal does that).

## Second update (Dec 27): campaigns, builder, switching, split tests, analytics, booking

From David's messages on Dec 27: his "SMS Campaign Flow" doc as a template, templates for the
basic text-back and every add-on (scripts for the recorded parts), downloads like his doc,
switching campaign types on one number by day and time, split testing, the visual builder
like the picture in his doc, a robust analytics dashboard, and every booking reading the
CoreSwift calendar.

| Item | Where | Notes |
|---|---|---|
| Flow graph and checks | `campaigns/flow.rs` | 18 step types matching his canvas: Start, Play recording, Menu (press a key; outputs per key, Timeout, Wrong key), Take a voicemail, Send text, Wait for YES / NO (Yes, No, No match, Timeout), Split test, Day and time, Offer open times, Send booking link, Ask for a callback, Alert the owner, Close the lead, Voice receptionist, Transfer, Wait, Hang up, End. Checked on every save: unconnected outputs, call steps in a text-only campaign or after a hang-up, opt-out words used as YES/NO, bad placeholders, recording notice. |
| Template library | `campaigns/library.rs` | 13 built-ins: his SMS Campaign Flow (call menu: voicemail or text, YES/NO), missed-call text-back, text-back with YES/NO, inbound text, open hours transfer / after-hours menu, split test of the first text; scripts for Voice receptionist, callback, voicemail drop, book by text, lead questions, two-minute alarm, pause by text. Labels like Agent Hub (strategy, Cold/Warm/Hot, Good for, We use it for). Plan unlocks, monthly release date, admin assign to accounts, locked add-on templates in the user menu. |
| Downloads | `campaigns/export.rs` | Word (.docx, laid out like his doc: labels, script, flow in words, what's waiting on a decision), plain text, JSON (uploadable back as a custom template). Samples of all 13 are in `../templates/`. |
| Flow runner | `campaigns/runner.rs` | Answers the call, plays, gathers a key, records a voicemail (saved to CoreSwift as a note), hangs up, texts, waits for replies, offers times, alerts the owner. Every text through the gate. Credits checked before each paid step and recorded after. |
| Switching on one number | `campaigns/schedule.rs` | One campaign active per number: manual toggle (for N hours or until switched back), then time slots by day and time, then the default. Overlaps are flagged. |
| Split tests | `campaigns/split.rs` | Between campaigns on a number, or inside a flow with the Split test step. Weighted, sticky per caller. Winner only with the minimum sample per side and 95% confidence; otherwise "not enough data yet" with counts. |
| Analytics | `campaigns/analytics.rs`, `ui/analytics.js` | Missed calls caught, people, texts sent/held/blocked, reply rate, YES/NO/other/no reply, time offers, bookings and rate, voicemails, menu choices, receptionist and call minutes, transfers, opt-outs, credits used vs plan, credits by action, by day (with table view), missed calls by weekday and hour, by campaign, by schedule slot, split-test results, and per client for the admin. Compared with the period before. |
| Builder and screens | `ui/` | Drag-and-drop canvas with connected lines (`flow-canvas.js`), library, schedule week grid with toggle and split-test setup, dashboard, admin master library. `preview.html` runs everything on sample data. |
| Booking | `booking.rs` (+ receptionist, thread booking) | One path that reads the CoreSwift calendar, re-checks the time before booking, and falls back to the link. |
| Usage meter | `campaigns/usage.rs` | Per-action credit costs from David's Dec 27 decision (1 credit = 1 text at $0.02, figures halved); segments and started minutes counted like Telnyx. |

YES: thank them, text open times from the calendar, alert the owner (as built). NO: changed in
the third update below, from David's choice.

## Third update (Dec 27): NO reply, agency plan, Agency settings, client portal

**NO reply, as David chose ("Yes, set it up", Dec 27):** one friendly text ("No problem, thanks
for letting us know. If anything changes, just reply here."), the lead closes as not
interested, automatic texts stop, and it goes in the owner's daily summary instead of an
instant alert. The lead stays on record and reopens by itself if they text back (the owner gets
a text then). STOP stays separate. New step type "Add to daily summary" (`owner_summary`),
new `campaigns/digest.rs`. All templates updated; no more "to confirm" lines.

**Agency plan and portal** (`src/portal/`, switch `agency_portal`, paid Agency plan only):

| Item | Notes |
|---|---|
| Client dashboard on the agency's domain | Analytics only, the agency's brand. Semi white label as David chose: one "Powered by MissedCall Respondr" line on the login page, dashboard footer, client emails and PDF, and the product name nowhere else. Only the platform admin can hide the line for an agency. Range picker, tiles with change vs the period before, day chart with table view, campaigns, missed calls by hour. |
| Downloads | PDF and CSV by date range (up to 400 days), and a monthly emailed report on the agency's chosen day. |
| Custom domain | Only Agency plan accounts. Self-serve DNS steps (TXT + CNAME), Check now, automatic HTTPS (on-demand TLS ask endpoint). Domain count by tier. |
| Agency settings tab | Branding (name, logo, favicon, three colors, live preview, contrast check), Domain, Clients (add, pause, remove, monthly credit cap, usage, per-client PDF/CSV), Client logins, Team (owner, manager, read-only), Reports (which metrics clients see, report day), Alerts, Credits (balance, packs), Activity log. |
| Sign-in | Emailed one-time link (15 minutes, used once, stored hashed), 30-day session, rate limited, no account guessing. |
| Limits | Tiers as approved: 25 / 50 / 100 clients, 1 / 3 / 10 domains; hard caps with an upgrade message; super-admin override with a reason, logged. Prices and fees stay in billing. |

8 new tables in migration `20261227000003_respondr_portal.sql` (SQLite and Postgres).
Screens: `ui/agency-settings.js`, `ui/portal-app.js`, `ui/agency-preview.html`.

## Dec 28: analytics always on

From David: "it's supposed to start on when people log in that's not even an option to cut it
off" and "All analytic dashboard should be like that". The `analytics` switch is removed, the
client and admin screens open on Analytics, and the agency client portal's dashboard can't be
emptied by unticking every number. Other switches are unchanged. 106 tests.

## Tested

104 offline unit tests after the third update (18 new, including the powered-by line: the NO reply, daily summary, reopen on text-back, STOP after NO, and 14 for the portal: plan gate, domains, limits and override, roles, branding checks, sign-in links, metrics shown, downloads, monthly report, credit cap, pause, pages end to end, no product name). Before that, 86 (53 before, 33 new: every built-in template validates, his flow end to
end for press 1, no key, YES with booking, NO, unclear replies, STOP, hang-ups, switching by
day and manual toggle, split tests, kill switch, no credits, switches off, add-on steps
skipped, consent on follow-ups, the API with sign-in checks, downloads, receptionist minutes).
Earlier: 53 offline unit tests with mocked Telnyx, CoreSwift, Agent Hub and plans, test numbers only
(555-01xx), run twice: in-memory store and SQLite with the real migration. Also builds with no
optional features. Nothing was run against live Telnyx, CoreSwift, Agent Hub or Respondr.
