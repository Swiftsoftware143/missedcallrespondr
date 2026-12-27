// credit-pricing.js — DRAFT credit pricing v2 screen (kanban t_26081670, Duet
// 01MAWH2Y8JNDKW0JDGBYDET6C7). Operator only; the API refuses any other role.
//
// One screen, five sections — every value it edits lives in admin_settings.credit_pricing
// ("draft": true), plan_addons (is_draft = true) or tenants.credit_policy_v2 (a test account).
// Nothing on this screen changes a live customer's price, plan or balance.
//   GET  /api/v1/admin/credit-pricing[?tenant_id=]
//   PUT  /api/v1/admin/credit-pricing
//   PUT  /api/v1/admin/credit-pricing/tenants/:id
//   POST /api/v1/admin/credit-pricing/simulate
//   GET/POST /api/v1/admin/add-ons, PUT /api/v1/admin/add-ons/:id, POST /api/v1/admin/add-ons/:id/assign
import { h, render, html, useState, useEffect, API, feedbackToast } from './core.js';

const ACTIONS = [
  ['text_sent', 'Text sent', 'per segment (160 plain chars / 70 with emoji)'],
  ['text_received', 'Text received', 'per segment'],
  ['mms_sent', 'MMS sent', 'per picture text'],
  ['call_minute', 'Plain call minute', 'callback leg / transfer leg'],
  ['ai_receptionist_minute', 'AI receptionist minute', 'per started minute'],
  ['recording_minute', 'Recording + transcript + urgency', 'per minute'],
  ['transfer_to_owner', 'Transfer to owner', 'per transfer'],
  ['callback_attempt', 'Callback attempt', 'first minute + machine detection'],
  ['voicemail_drop', 'Voicemail drop', 'per drop'],
  ['lead_lookup', 'Lead lookup', 'caller name + network'],
  ['guardrails', 'Guardrails', 'always free']
];

const money = (cents) => '$' + (Number(cents || 0) / 100).toFixed(2);

const CreditPricingScreen = () => {
  const [doc, setDoc] = useState(null);
  const [tenants, setTenants] = useState([]);
  const [tenantId, setTenantId] = useState('');
  const [view, setView] = useState(null);
  const [err, setErr] = useState(null);
  const [note, setNote] = useState(null);
  const [busy, setBusy] = useState(false);
  const [simAction, setSimAction] = useState('text_sent');
  const [simUnits, setSimUnits] = useState('1');
  const [simCount, setSimCount] = useState('1');
  const [simTextBack, setSimTextBack] = useState(false);
  const [simResult, setSimResult] = useState(null);
  const [ceiling, setCeiling] = useState('');

  const flash = (m) => { setNote(m); setTimeout(() => setNote(null), 5000); };

  const loadView = (tid) => API.get('/admin/credit-pricing' + (tid ? ('?tenant_id=' + tid) : ''))
    .then(d => {
      setView(d); setErr(null);
      if (!tid) setDoc(JSON.parse(JSON.stringify(d)));
      if (tid && d.tenant) setCeiling(String(d.tenant.daily_ceiling));
    }).catch(e => setErr(e.message || String(e)));

  useEffect(() => {
    loadView('');
    API.get('/admin/tenants').then(d => {
      const list = Array.isArray(d) ? d : (d.tenants || d.accounts || d.data || []);
      setTenants(list);
      const t = list.find(x => x.is_test_account) || list.find(x => /test/i.test(x.name || '')) || list[0];
      if (t) { setTenantId(t.id); loadView(t.id); }
    }).catch(e => setErr(e.message || String(e)));
  }, []);

  const setCost = (k, v) => setDoc({ ...doc, costs: { ...doc.costs, [k]: parseInt(v, 10) || 0 } });
  const setCap = (k, v) => setDoc({ ...doc, caps: { ...doc.caps, [k]: v } });
  const setPack = (i, k, v) => {
    const packs = doc.packs.map((p, j) => j === i ? { ...p, [k]: (k === 'label' || k === 'id') ? v : (parseInt(v, 10) || 0) } : p);
    setDoc({ ...doc, packs });
  };
  const addPack = () => setDoc({ ...doc, packs: [...doc.packs, { id: 'pack_' + Date.now(), label: 'new pack', credits: 100, price_cents: 200 }] });
  const dropPack = (i) => setDoc({ ...doc, packs: doc.packs.filter((_, j) => j !== i) });

  const saveDoc = async () => {
    setBusy(true);
    try {
      await API.put('/admin/credit-pricing', doc);
      flash('Draft pricing saved (still DRAFT — nothing live changed)');
      await loadView(tenantId);
    } catch (e) { feedbackToast('Not saved: ' + (e.message || e), false); }
    setBusy(false);
  };

  const saveTenant = async (patch) => {
    if (!tenantId) return;
    setBusy(true);
    try {
      await API.put('/admin/credit-pricing/tenants/' + tenantId, patch);
      flash('Test account settings saved');
      await loadView(tenantId);
    } catch (e) { feedbackToast('Not saved: ' + (e.message || e), false); }
    setBusy(false);
  };

  const toggleAddon = async (a, patch) => {
    setBusy(true);
    try {
      await API.put('/admin/add-ons/' + a.id, patch);
      flash('Add-on updated: ' + a.name);
      await loadView(tenantId);
    } catch (e) { feedbackToast('Not saved: ' + (e.message || e), false); }
    setBusy(false);
  };

  const assignAddon = async (a) => {
    if (!tenantId) return;
    setBusy(true);
    try {
      await API.post('/admin/add-ons/' + a.id + '/assign', { tenant_id: tenantId, status: 'test' });
      flash('Add-on attached to the test account (status: test): ' + a.name);
      await loadView(tenantId);
    } catch (e) { feedbackToast('Not attached: ' + (e.message || e), false); }
    setBusy(false);
  };

  const runSim = async () => {
    if (!tenantId) return;
    const n = Math.max(1, Math.min(200, parseInt(simCount, 10) || 1));
    const events = [];
    for (let i = 0; i < n; i++) events.push({ action: simAction, units: parseInt(simUnits, 10) || 1, text_back: simTextBack });
    setBusy(true);
    try {
      const r = await API.post('/admin/credit-pricing/simulate', { tenant_id: tenantId, events });
      setSimResult(r);
      await loadView(tenantId);
    } catch (e) { feedbackToast('Simulation refused: ' + (e.message || e), false); }
    setBusy(false);
  };

  if (err) return html`<div class="p-4 text-red-600">Credit pricing could not load: ${err}</div>`;
  if (!doc) return html`<div class="p-4">Loading credit pricing…</div>`;

  const t = view && view.tenant;

  return html`<div class="p-4 space-y-6">
    <div class="flex items-center justify-between flex-wrap gap-2">
      <div>
        <h1 class="text-xl font-bold">Credit Pricing (DRAFT)</h1>
        <p class="text-sm text-gray-600">1 credit = one text segment = $0.02. Everything on this screen is TEST-MODE:
        the draft document is not read by any live price screen or by the live charge path.</p>
      </div>
      <span class="px-2 py-1 rounded text-sm ${doc.draft ? 'bg-yellow-200' : 'bg-red-200'}">
        ${doc.draft ? 'DRAFT — not live' : 'LIVE VALUES — draft flag off'}
      </span>
    </div>
    ${note ? html`<div class="px-3 py-2 rounded bg-green-100 text-green-800 text-sm">${note}</div>` : null}

    <div class="card p-4">
      <label class="block text-sm font-semibold mb-1">Test account (simulations and add-on attachments only)</label>
      <select class="input" value=${tenantId} onChange=${e => { setTenantId(e.target.value); loadView(e.target.value); }}>
        <option value="">— pick a workspace —</option>
        ${tenants.map(x => html`<option value=${x.id}>${x.name || x.slug || x.id}${x.is_test_account ? ' [TEST]' : ''}</option>`)}
      </select>
    </div>

    <div class="card p-4">
      <h2 class="font-semibold mb-2">Per-action credit costs</h2>
      <table class="w-full text-sm">
        <thead><tr class="text-left text-gray-500"><th>Action</th><th>Note</th><th style="width:120px">Credits</th></tr></thead>
        <tbody>
          ${ACTIONS.map(([k, label, hint]) => html`<tr class="border-t">
            <td class="py-1">${label}</td><td class="text-gray-500">${hint}</td>
            <td><input class="input" type="number" min="0" value=${doc.costs[k]}
              onInput=${e => setCost(k, e.target.value)} /></td>
          </tr>`)}
        </tbody>
      </table>
      <p class="text-xs text-gray-500 mt-2">BYOK (own-key) accounts: ${doc.byok_billable ? 'billable' : '0 credits, recorded non-billable'}.</p>
    </div>

    <div class="card p-4">
      <h2 class="font-semibold mb-2">Credit packs</h2>
      <table class="w-full text-sm">
        <thead><tr class="text-left text-gray-500"><th>Id</th><th>Label</th><th>Credits</th><th>Price</th><th></th></tr></thead>
        <tbody>
          ${doc.packs.map((p, i) => html`<tr class="border-t">
            <td><input class="input" value=${p.id} onInput=${e => setPack(i, 'id', e.target.value)} /></td>
            <td><input class="input" value=${p.label} onInput=${e => setPack(i, 'label', e.target.value)} /></td>
            <td><input class="input" type="number" value=${p.credits} onInput=${e => setPack(i, 'credits', e.target.value)} /></td>
            <td><input class="input" type="number" value=${p.price_cents} onInput=${e => setPack(i, 'price_cents', e.target.value)} /> <span class="text-gray-500">${money(p.price_cents)}</span></td>
            <td><button class="btn btn-sm btn-outline" onClick=${() => dropPack(i)}>drop</button></td>
          </tr>`)}
        </tbody>
      </table>
      <button class="btn btn-sm btn-outline mt-2" onClick=${addPack}>Add pack</button>
      <p class="text-xs text-gray-500 mt-2">Live packs the app sells today: ${(view.live.packs || []).map(p => money(p.price_cents) + ' = ' + p.credits + ' credits').join(' · ') || 'none'}</p>
    </div>

    <div class="card p-4">
      <h2 class="font-semibold mb-2">Overage and caps</h2>
      <div class="grid grid-cols-2 gap-3 text-sm">
        <label>Text credit overage (cents)<input class="input" type="number" value=${doc.overage.text_credit_cents}
          onInput=${e => setDoc({ ...doc, overage: { ...doc.overage, text_credit_cents: parseInt(e.target.value, 10) || 0 } })} /></label>
        <label>Call minute overage (cents)<input class="input" type="number" value=${doc.overage.call_minute_cents}
          onInput=${e => setDoc({ ...doc, overage: { ...doc.overage, call_minute_cents: parseInt(e.target.value, 10) || 0 } })} /></label>
        <label>Alert percentages (comma separated)<input class="input" value=${(doc.caps.alert_percentages || []).join(',')}
          onInput=${e => setCap('alert_percentages', e.target.value.split(',').map(x => parseInt(x, 10)).filter(x => !isNaN(x)))} /></label>
        <label>Daily ceiling default (credits/business/day)<input class="input" type="number" value=${doc.caps.daily_ceiling_default}
          onInput=${e => setCap('daily_ceiling_default', parseInt(e.target.value, 10) || 0)} /></label>
        <label>Text-back buffer (credits)<input class="input" type="number" value=${doc.caps.textback_buffer_credits}
          onInput=${e => setCap('textback_buffer_credits', parseInt(e.target.value, 10) || 0)} /></label>
        <label>AI call max minutes<input class="input" type="number" value=${doc.caps.ai_call_max_minutes}
          onInput=${e => setCap('ai_call_max_minutes', parseInt(e.target.value, 10) || 0)} /></label>
      </div>
      <div class="flex gap-4 mt-3 text-sm">
        <label class="flex items-center gap-2"><input type="checkbox" checked=${doc.caps.zero_credit_stop}
          onChange=${e => setCap('zero_credit_stop', e.target.checked)} /> Stop at 0 credits (text-back keeps going on the buffer)</label>
        <label class="flex items-center gap-2"><input type="checkbox" checked=${doc.overage.enabled_by_default}
          onChange=${e => setDoc({ ...doc, overage: { ...doc.overage, enabled_by_default: e.target.checked } })} /> Overage on by default</label>
      </div>
      <p class="text-xs text-gray-500 mt-2">The Free tier never overages, whatever these switches say.</p>
      <button class="btn mt-3" disabled=${busy} onClick=${saveDoc}>Save draft pricing</button>
    </div>

    <div class="card p-4">
      <h2 class="font-semibold mb-2">Add-ons (draft catalogue)</h2>
      <table class="w-full text-sm">
        <thead><tr class="text-left text-gray-500"><th>Name</th><th>Price</th><th>Credits/mo</th><th>Unlocks</th><th>State</th><th></th></tr></thead>
        <tbody>
          ${(view.addons || []).map(a => html`<tr class="border-t">
            <td class="py-1">${a.name}<div class="text-xs text-gray-500">${a.slug} · ${a.holders} attached</div></td>
            <td>${money(a.price_monthly_cents)}/mo</td>
            <td>${a.credits_monthly.toLocaleString()}</td>
            <td class="text-xs">${(a.unlocks || []).join(', ')}</td>
            <td>${a.is_draft ? 'draft' : 'live'} · ${a.is_active ? 'active' : 'inactive'}</td>
            <td class="flex gap-1">
              <button class="btn btn-sm btn-outline" disabled=${busy} onClick=${() => toggleAddon(a, { is_active: !a.is_active })}>${a.is_active ? 'deactivate' : 'activate'}</button>
              <button class="btn btn-sm btn-outline" disabled=${busy || !tenantId} onClick=${() => assignAddon(a)}>attach to test account</button>
            </td>
          </tr>`)}
        </tbody>
      </table>
      <p class="text-xs text-gray-500 mt-2">Always included, never sold separately: ${(doc.always_included || []).join(', ')}. Ungated: ${(doc.ungated || []).join(', ')}.</p>
    </div>

    ${t ? html`<div class="card p-4">
      <h2 class="font-semibold mb-2">Test account meter — ${t.plan_slug} plan, ${t.balance} credits, ${t.used_today} used today</h2>
      <div class="grid grid-cols-3 gap-3 text-sm mb-3">
        <label class="flex items-center gap-2"><input type="checkbox" checked=${t.is_test_account} disabled=${busy}
          onChange=${e => saveTenant({ is_test_account: e.target.checked })} /> Test account</label>
        <label class="flex items-center gap-2"><input type="checkbox" checked=${t.credit_policy_v2} disabled=${busy}
          onChange=${e => saveTenant({ credit_policy_v2: e.target.checked })} /> v2 meter ON (test only)</label>
        <div class="flex items-end gap-1">Daily ceiling
          <input class="input" type="number" value=${ceiling} onInput=${e => setCeiling(e.target.value)} />
          <button class="btn btn-sm" disabled=${busy} onClick=${() => saveTenant({ daily_credit_ceiling: parseInt(ceiling, 10) || 0 })}>Save</button>
        </div>
      </div>
      <h3 class="font-semibold text-sm mb-1">Simulate usage (no real text, no real call)</h3>
      <div class="flex flex-wrap items-end gap-2 text-sm">
        <label>Action<select class="input" value=${simAction} onChange=${e => setSimAction(e.target.value)}>
          ${ACTIONS.map(([k, label]) => html`<option value=${k}>${label}</option>`)}</select></label>
        <label>Units each<input class="input" style="width:80px" type="number" min="1" value=${simUnits} onInput=${e => setSimUnits(e.target.value)} /></label>
        <label>Events<input class="input" style="width:80px" type="number" min="1" max="200" value=${simCount} onInput=${e => setSimCount(e.target.value)} /></label>
        <label class="flex items-center gap-1"><input type="checkbox" checked=${simTextBack} onChange=${e => setSimTextBack(e.target.checked)} /> missed-call text-back</label>
        <button class="btn" disabled=${busy} onClick=${runSim}>Run simulation</button>
      </div>
      ${simResult ? html`<div class="mt-3 text-sm">
        <div class="font-semibold">Balance ${simResult.balance_before} → ${simResult.balance_after} (used today ${simResult.used_today}/${simResult.daily_ceiling})</div>
        <table class="w-full text-xs mt-1">
          <thead><tr class="text-left text-gray-500"><th>Action</th><th>Units</th><th>Credits</th><th>Outcome</th><th>Balance after</th><th>Alerts</th></tr></thead>
          <tbody>${simResult.outcomes.map(o => html`<tr class="border-t">
            <td>${o.action}</td><td>${o.units}</td><td>${o.credits}</td><td>${o.outcome}</td>
            <td>${o.balance_after}</td><td>${(o.alerts || []).join(', ')}</td></tr>`)}</tbody>
        </table>
      </div>` : null}
      <h3 class="font-semibold text-sm mt-4 mb-1">Recent alerts</h3>
      ${(t.alerts || []).length === 0 ? html`<div class="text-xs text-gray-500">No alerts yet.</div>` : html`<ul class="text-xs">
        ${t.alerts.map(a => html`<li>${a.period} · ${a.threshold}% · balance ${a.balance_after} (used ${a.credits_used} of ${a.credits_grant})</li>`)}</ul>`}
      <h3 class="font-semibold text-sm mt-4 mb-1">Recent usage events</h3>
      ${(t.events || []).length === 0 ? html`<div class="text-xs text-gray-500">No usage yet.</div>` : html`<table class="w-full text-xs">
        <thead><tr class="text-left text-gray-500"><th>Action</th><th>Units</th><th>Credits</th><th>Outcome</th><th>Simulated</th></tr></thead>
        <tbody>${t.events.map(ev => html`<tr class="border-t">
          <td>${ev.action}</td><td>${ev.units}</td><td>${ev.credits}</td><td>${ev.outcome}</td><td>${ev.simulated ? 'yes' : 'no'}</td></tr>`)}</tbody>
      </table>`}
    </div>` : null}
  </div>`;
};

export { CreditPricingScreen };
