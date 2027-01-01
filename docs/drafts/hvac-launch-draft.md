# HVAC — launch draft (target: mid-March 2027)

**STATUS: DRAFT ONLY — NOT PUBLISHED, NOT ENABLED.**
Nothing in this file is live. No SMS is sent, no customer is contacted, no page is public.
Launch waits for David's explicit go. Card: `t_19a946a6` (bus seq 12653).

Target window: **mid-March 2027** (Monday, 15 March 2027), pending the gates below.

---

## 1. What HVAC is

A fourth demo vertical (after plumbers / handyman / junk) for **HVAC** — heating, cooling and
tune-up shops. The HVAC text-back templates already exist in the library
(`respondr_campaign_templates`): `hvac-apologize`, `hvac-discount`, `hvac-with-another-client`.
**No code was changed for HVAC** — this is content only. Adding `/demo/hvac` is a separate
change, gated on David's go.

## 2. Demo page copy — HVAC (`/demo/hvac`, when built)

Page title / H1:

> **HVAC: what one missed call turns into**

Sub:

> Type the last 4 digits of your phone, press call, and watch the demo line ring, go unanswered,
> and send the text back — on this screen.

Demo line block:

> One shared demo line · last 4 digits of your phone · ring → missed → text-back shown on screen.
> No message is sent to a phone (pre-10DLC).

The three text-back picks (the real library rows, with demo values filled):

1. **HVAC — Apologize**
   > Sorry we missed your call! This is Rivera HVAC - reply here with what's going on and we'll get back to you fast.
2. **HVAC — Discount**
   > Thanks for reaching Rivera HVAC! We have an opening 10:30 AM on Tuesday for a tune-up or repair - just reply to book.
3. **HVAC — With another client**
   > This is Rivera HVAC. Our techs are on a job site right now but saw your call and will text you as soon as they're free.

Demo business name placeholder: **Rivera HVAC** (same family as the plumbers demo's Rivera).

## 3. Pricing block — the two sides, never blurred

The copy follows David's two-sides ruling (Muse seq 12646) and the new managed default
(Muse seq 12653).

**SaaS — do it yourself**

- Price from the real `plans` rows (blank until the visitor picks one)
- **no setup fee** · you set it up and run it yourself

**Managed by SwiftImpact Solutions**

- **$149/mo** · **$299 one-time setup** · SwiftImpact Solutions sets it up and runs it for you
- **Included every month: 1,500 texts · 300 call minutes · 1 phone number**
- **Add-on pack: 1,000 texts + 200 minutes a month for $26/month**
- Managed-only setup offer badge: **$100 off setup — first 5 clients, 7 days · setup becomes $199 · managed side only**

Rule: the setup fee, the inclusions and the add-on pack live in the **managed column only**.
The SaaS column never carries a setup fee, an offer, or the managed inclusions.

## 4. Campaign content — mid-March launch

### 4a. Headline set (to pick from)

1. "Every missed HVAC call is a $400 job walking to the next contractor."
2. "Your truck is on a job site. Your phone is ringing. MissedCall Respondr answers anyway."
3. "Miss a call, send a text back in seconds — see it on a real demo line."

### 4b. Short body copy

> Heating and cooling shops miss calls at the worst time — on a roof, in an attic, on a job site.
> MissedCall Respondr texts back the caller within seconds so the job stays with you instead of
> going to the next name on Google. Try the demo line: it rings, misses and shows the text back
> on screen. Managed setup by SwiftImpact Solutions — $149/mo, $299 setup, 1,500 texts,
> 300 call minutes and 1 phone number included. Extra room? Add 1,000 texts + 200 minutes for $26.

### 4c. Seasonal angle (mid-March)

Mid-March is the shoulder season: tune-ups, first AC calls of spring, and last furnace service
calls. Copy leans on **"the spring rush starts with the phone"** and on missed calls while the
tech is on a roof.

### 4d. Suggested 3-step sequence (draft — no sends until 10DLC and David's go)

1. **Day 0 — missed call**: the caller gets the text-back from the library template.
2. **Day 0 + 10 min — second touch** (optional, managed clients only): "Still need the HVAC
   hand? Reply with a time window that works."
3. **Day 2 — booking nudge**: "We have {next_open_time} on {next_open_date} open — reply to book."

Tokens `{business}`, `{caller_first_name}`, `{next_open_time}`, `{next_open_date}`,
`{booking_link}` are filled by the existing token filler.

### 4e. WhatsApp / social one-liner

> Missed HVAC calls = lost jobs. See one missed call turn into a text-back on a live demo line.
> Managed by SwiftImpact Solutions — $149/mo + $299 setup.

## 5. Launch gates — all must be cleared before anything goes public

- [ ] David's explicit go (this card and the HVAC vertical card).
- [ ] A2P 10DLC registration live — until then the demo shows the text back on screen only and
      no real SMS is sent.
- [ ] nginx proxies `/demo/` to the app (`t_cfa32ec2` — currently 404 at the edge).
- [ ] A demo number is assigned and set in the admin Demo Line screen.
- [ ] HVAC is added as a fourth vertical (`VERTICALS` in `src/demo_line.rs` + `/demo/hvac`),
      with the `hvac-` template prefix.
- [ ] Admin switch `demo_line_calls` is turned ON only at launch (it ships OFF).
- [ ] Pricing copy reviewed once more against the two-sides rule and the managed default.

## 6. What this draft does NOT touch

- No plan row, plan add-on row, customer, tenant plan or billing setting.
- No template row — the `hvac-*` templates are read-only in the library.
- No SMS, no campaign send, no live charge.
