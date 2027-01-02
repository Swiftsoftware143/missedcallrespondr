// sms-compliance.js — SMS Compliance & 10DLC (card t_6f1e1587).
//
// The console screen behind the carrier rules the fleet's SMS gateway enforces:
//   * the 10DLC registration form, validated on the server before anything is submitted (legal name,
//     address, EIN, own-domain website, privacy policy carrying the required sentence, opt-in proof
//     URL, 2–3 sample messages that match live copy);
//   * the live status: SIMULATED until VERIFIED, brand score / daily cap, provider, quiet window,
//     what the contact-local clock says right now and whether sends are being HELD;
//   * the STOP / HELP / START audit trail and the held / skipped / canceled queue, so an operator can
//     see what the carrier saw instead of taking it on faith.
//
// All values come from the API (`GET /api/v1/sms/status|registration|keywords|queue`). Nothing here
// invents a status: a field the server did not send paints an em dash, never a plausible default.
import { h, html, useState, useEffect, API } from './core.js';

const dash = (v) => (v === null || v === undefined || v === '' ? '—' : v);

const Row = ({ label, value, hint }) => html`<div style="display:flex;gap:12px;padding:6px 0;border-bottom:1px solid #f1f5f9">
  <div style="width:230px;color:var(--text-muted);font-size:13px">${label}</div>
  <div style="flex:1;font-size:13px;color:var(--text-primary)">${value}${hint ? html`<div style="color:var(--text-muted);font-size:12px;margin-top:2px">${hint}</div>` : null}</div>
</div>`;

const Card = ({ title, children }) => html`<div class="card" style="background:#fff;border:1px solid #e5e7eb;border-radius:12px;padding:16px;margin-bottom:16px">
  <div style="font-weight:600;margin-bottom:8px">${title}</div>
  ${children}
</div>`;

const SmsCompliance = () => {
  const [status, setStatus] = useState(null);
  const [reg, setReg] = useState(null);
  const [keywords, setKeywords] = useState([]);
  const [queue, setQueue] = useState([]);
  const [error, setError] = useState(null);
  const [notice, setNotice] = useState(null);
  const [form, setForm] = useState({
    legal_business_name: '', business_address: '', ein: '', website: '',
    privacy_policy_url: '', privacy_policy_has_sentence: false,
    opt_in_proof_url: '', provider: 'telnyx', sample_messages: ''
  });
  const [quiet, setQuiet] = useState({ start: 9, end: 20, timezone: '' });
  // The carrier's own verdict on the 10DLC registration (platform admin only —
  // PUT /sms/registration/verdict). A tenant cannot verify itself.
  const [verdict, setVerdict] = useState({ brand_status: 'VERIFIED', brand_score: '', daily_cap: '', rejection_reason: '' });
  const [verdictBusy, setVerdictBusy] = useState(false);

  const load = () => {
    setError(null);
    Promise.all([
      API.get('/sms/status'),
      API.get('/sms/registration'),
      API.get('/sms/keywords?limit=25'),
      API.get('/sms/queue?limit=25')
    ]).then(([s, r, k, q]) => {
      setStatus(s); setReg(r);
      setKeywords(k.events || []); setQueue(q.queue || []);
      setQuiet({ start: (s.quiet_hours || {}).start ?? 9, end: (s.quiet_hours || {}).end ?? 20, timezone: (s.quiet_hours || {}).timezone || '' });
      // Prefill the form with what the workspace already submitted, so an operator edits facts
      // instead of retyping them.
      setForm((f) => ({
        ...f,
        legal_business_name: r.legal_business_name || f.legal_business_name,
        business_address: r.business_address || f.business_address,
        ein: r.ein || f.ein,
        website: r.website || f.website,
        privacy_policy_url: r.privacy_policy_url || f.privacy_policy_url,
        opt_in_proof_url: r.opt_in_proof_url || f.opt_in_proof_url,
        provider: r.provider || f.provider,
        sample_messages: (r.sample_messages || []).join('\n') || f.sample_messages
      }));
    }).catch((e) => setError(e.message));
  };
  useEffect(load, []);

  const submit = () => {
    setError(null); setNotice(null);
    const samples = String(form.sample_messages || '')
      .split('\n').map((s) => s.trim()).filter(Boolean);
    API.put('/sms/registration', { ...form, sample_messages: samples })
      .then((d) => { setNotice(d.message || 'Registration submitted.'); load(); })
      .catch((e) => setError(e.message));
  };

  const saveQuiet = () => {
    setError(null); setNotice(null);
    API.put('/sms/quiet-hours', quiet)
      .then(() => { setNotice('Quiet hours saved.'); load(); })
      .catch((e) => setError(e.message));
  };

  const applyVerdict = () => {
    setError(null); setNotice(null); setVerdictBusy(true);
    const body = { brand_status: verdict.brand_status };
    if (String(verdict.brand_score).trim() !== '') body.brand_score = Number(verdict.brand_score);
    if (String(verdict.daily_cap).trim() !== '') body.daily_cap = Number(verdict.daily_cap);
    if (String(verdict.rejection_reason).trim() !== '') body.rejection_reason = String(verdict.rejection_reason).trim();
    API.put('/sms/registration/verdict', body)
      .then((d) => { setVerdictBusy(false); setNotice('Carrier verdict applied: ' + ((d && d.brand_status) || body.brand_status) + '.'); load(); })
      .catch((e) => { setVerdictBusy(false); setError(e.message); });
  };

  if (!status) return html`<div class="card" style="padding:16px">${error ? html`<div style="color:var(--danger)">${error}</div>` : 'Loading SMS compliance…'}</div>`;

  const q = status.quiet_hours || {};
  const simulated = status.sms_mode !== 'live';

  return html`<div>
    <div style="display:flex;align-items:center;gap:10px;margin-bottom:12px">
      <h2 style="font-size:20px;font-weight:700">SMS Compliance &amp; 10DLC</h2>
      <span data-sms-mode=${status.sms_mode} style=${'padding:2px 10px;border-radius:12px;font-size:12px;font-weight:600;' + (simulated ? 'background:#fef3c7;color:#92400e' : 'background:#dcfce7;color:#166534')}>
        ${simulated ? 'SIMULATED — nothing is sent' : 'LIVE'}
      </span>
    </div>
    ${error && html`<div data-sms-error="1" style="margin-bottom:12px;padding:10px 14px;border:1px solid #fecaca;background:var(--danger-soft);color:var(--danger);border-radius:10px;font-size:13px">${error}</div>`}
    ${notice && html`<div data-sms-notice="1" style="margin-bottom:12px;padding:10px 14px;border:1px solid #bbf7d0;background:#f0fdf4;color:#166534;border-radius:10px;font-size:13px">${notice}</div>`}

    <${Card} title="Carrier status">
      <${Row} label="Brand status" value=${html`<strong data-brand-status=${status.registration.brand_status}>${dash(status.registration.brand_status)}</strong>`} hint=${simulated ? 'SMS steps stay simulated until VERIFIED.' : 'Verified by the carrier.'} />
      <${Row} label="Registered business" value=${dash(status.registration.legal_business_name)} />
      <${Row} label="Provider (BYOK)" value=${dash(status.registration.provider)} />
      <${Row} label="Brand score" value=${dash(status.registration.brand_score)} hint="Carrier trust score, shown for T-Mobile's daily cap." />
      <${Row} label="Daily cap" value=${dash(status.registration.daily_cap)} />
      ${status.registration.rejection_reason ? html`<${Row} label="Rejection reason" value=${status.registration.rejection_reason} />` : null}
      <${Row} label="Sending number" value=${dash(status.sender_number)} />
      <${Row} label="Opted out" value=${html`<span data-opted-out-count=${status.opted_out_count}>${status.opted_out_count}</span> people (STOP)`} />
      <${Row} label="Held right now" value=${html`<span data-held-count=${status.held_count}>${status.held_count}</span> messages`} hint="Sends outside the quiet window are queued, never delivered." />
      <${Row} label="Required privacy sentence" value=${html`<code style="font-size:12px">${status.privacy_sentence}</code>`} />
      <${Row} label="First-message footer" value=${html`<code style="font-size:12px">${status.stop_footer}</code>`} hint="Appended once per person, on the first text they ever receive." />
    <//>

    <${Card} title="Quiet hours (contact-local)">
      <div style="display:flex;gap:12px;align-items:flex-end;flex-wrap:wrap">
        <label style="font-size:13px">Start<br/><input data-quiet-start type="number" min="0" max="23" value=${quiet.start} onInput=${(e) => setQuiet({ ...quiet, start: Number(e.target.value) })} style="width:80px;padding:6px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">End<br/><input data-quiet-end type="number" min="1" max="24" value=${quiet.end} onInput=${(e) => setQuiet({ ...quiet, end: Number(e.target.value) })} style="width:80px;padding:6px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px;flex:1;min-width:220px">Workspace timezone (contacts with none inherit it)<br/><input data-quiet-tz value=${quiet.timezone} placeholder="America/New_York" onInput=${(e) => setQuiet({ ...quiet, timezone: e.target.value })} style="width:100%;padding:6px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <button type="button" data-quiet-save onClick=${saveQuiet} style="padding:8px 14px;background:var(--accent);color:#fff;border:0;border-radius:8px;cursor:pointer">Save window</button>
      </div>
      <div style="margin-top:10px;font-size:13px;color:var(--text-muted)">
        Now ${dash(q.local_hour)}:00 in ${dash(q.effective_timezone)} —
        ${q.holding_now ? html`<strong data-holding-now="1" style="color:#92400e">outside the window: sends are HELD</strong>` : html`<strong data-holding-now="0" style="color:#166534">inside the window: sends go out</strong>`}
      </div>
    <//>

    <${Card} title=${'10DLC registration' + (status.registration.brand_status === 'VERIFIED' ? ' (verified — read only)' : '')}>
      <div style="font-size:13px;color:var(--text-muted);margin-bottom:10px">
        Every field is checked on the server before submission. Legal name must match the IRS CP575 / W-9
        character for character (LLC vs Inc is a rejection); the website must be your own domain; the privacy
        policy must carry the sentence verbatim; sample messages must name the business and carry the STOP line.
      </div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
        <label style="font-size:13px">Legal business name<br/><input data-reg-legal value=${form.legal_business_name} onInput=${(e) => setForm({ ...form, legal_business_name: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">EIN (9 digits)<br/><input data-reg-ein value=${form.ein} onInput=${(e) => setForm({ ...form, ein: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px;grid-column:1 / span 2">Business address<br/><input data-reg-address value=${form.business_address} onInput=${(e) => setForm({ ...form, business_address: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">Website (your own domain)<br/><input data-reg-website value=${form.website} placeholder="https://yourbusiness.com" onInput=${(e) => setForm({ ...form, website: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">Privacy policy URL<br/><input data-reg-privacy value=${form.privacy_policy_url} onInput=${(e) => setForm({ ...form, privacy_policy_url: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px;grid-column:1 / span 2;display:flex;gap:8px;align-items:flex-start">
          <input type="checkbox" data-reg-privacy-sentence checked=${form.privacy_policy_has_sentence} onChange=${(e) => setForm({ ...form, privacy_policy_has_sentence: e.target.checked })}/>
          <span>The policy page contains, verbatim: <code>${status.privacy_sentence}</code></span>
        </label>
        <label style="font-size:13px;grid-column:1 / span 2">Opt-in proof URL (the page with the unchecked consent box)<br/><input data-reg-optin value=${form.opt_in_proof_url} onInput=${(e) => setForm({ ...form, opt_in_proof_url: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">Provider<br/><select data-reg-provider value=${form.provider} onChange=${(e) => setForm({ ...form, provider: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"><option value="telnyx">Telnyx</option><option value="twilio">Twilio</option></select></label>
        <label style="font-size:13px;grid-column:1 / span 2">Sample messages (one per line, 2–3)<br/><textarea data-reg-samples rows="4" value=${form.sample_messages} onInput=${(e) => setForm({ ...form, sample_messages: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px;font-family:inherit"></textarea></label>
      </div>
      <div style="margin-top:12px">
        <button type="button" data-reg-submit disabled=${status.registration.brand_status === 'VERIFIED'} onClick=${submit} style="padding:9px 16px;background:var(--accent);color:#fff;border:0;border-radius:8px;cursor:pointer;opacity:${status.registration.brand_status === 'VERIFIED' ? '.5' : '1'}">Submit for review</button>
      </div>
    <//>

    <${Card} title="Carrier verdict (platform admin)">
      <div style="font-size:13px;color:var(--text-muted);margin-bottom:10px">
        The carrier's own verdict on this workspace's 10DLC registration. Only a platform administrator can
        apply it — a tenant cannot verify itself. The brand status above changes only through this door.
      </div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px">
        <label style="font-size:13px">Carrier verdict<br/><select data-verdict-status value=${verdict.brand_status} onChange=${(e) => setVerdict({ ...verdict, brand_status: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px">
          <option value="VERIFIED">VERIFIED</option><option value="REJECTED">REJECTED</option><option value="PENDING">PENDING</option><option value="UNVERIFIED">UNVERIFIED</option>
        </select></label>
        <label style="font-size:13px">Brand score (optional)<br/><input data-verdict-score type="number" value=${verdict.brand_score} placeholder="e.g. 78" onInput=${(e) => setVerdict({ ...verdict, brand_score: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">Daily cap (optional)<br/><input data-verdict-cap type="number" value=${verdict.daily_cap} placeholder="messages per day" onInput=${(e) => setVerdict({ ...verdict, daily_cap: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
        <label style="font-size:13px">Rejection reason (optional)<br/><input data-verdict-reason value=${verdict.rejection_reason} placeholder="what the carrier said" onInput=${(e) => setVerdict({ ...verdict, rejection_reason: e.target.value })} style="width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px"/></label>
      </div>
      <div style="margin-top:12px">
        <button type="button" data-verdict-apply disabled=${verdictBusy} onClick=${applyVerdict} style="padding:9px 16px;background:var(--accent);color:#fff;border:0;border-radius:8px;cursor:pointer">Apply verdict</button>
      </div>
    <//>

    <${Card} title="Keyword trail (STOP / HELP / START)">
      ${keywords.length === 0 ? html`<div style="font-size:13px;color:var(--text-muted)">No keyword has been received yet.</div>`
        : html`<table style="width:100%;font-size:13px;border-collapse:collapse">
            <thead><tr style="text-align:left;color:var(--text-muted)"><th style="padding:4px 0">When</th><th>Number</th><th>Keyword</th><th>Action</th><th>Confirmation</th></tr></thead>
            <tbody>${keywords.map((k) => html`<tr style="border-top:1px solid #f1f5f9"><td style="padding:4px 0">${utc(k.created_at)}</td><td>${k.phone_normalized}</td><td>${dash(k.keyword)}</td><td>${k.action}</td><td>${k.confirmation_sent ? 'sent' : 'not sent'}</td></tr>`)}</tbody>
          </table>`}
    <//>

    <${Card} title="Send queue (held / skipped / canceled / refused)">
      ${queue.length === 0 ? html`<div style="font-size:13px;color:var(--text-muted)">Nothing has been held or skipped.</div>`
        : html`<table style="width:100%;font-size:13px;border-collapse:collapse">
            <thead><tr style="text-align:left;color:var(--text-muted)"><th style="padding:4px 0">When</th><th>To</th><th>Status</th><th>Reason</th><th>Sequence</th><th>Releases</th></tr></thead>
            <tbody>${queue.map((r) => html`<tr style="border-top:1px solid #f1f5f9"><td style="padding:4px 0">${utc(r.created_at)}</td><td>${r.to_number}</td><td><span data-queue-status=${r.status}>${r.status}</span></td><td>${dash(r.hold_reason)}</td><td>${dash(r.sequence_id)}</td><td>${dash(r.release_at && utc(r.release_at))}</td></tr>`)}</tbody>
          </table>`}
    <//>
  </div>`;
};

const utc = (iso) => {
  if (!iso) return '—';
  try { return new Date(iso).toLocaleString(); } catch (e) { return String(iso); }
};

export { SmsCompliance };
