// agency-overrides.js — SUPER-ADMIN override screen (kanban t_c311b10d, Duet
// 01MAWPQ4P1JKJ61N5W3M5JR0VY note 174 "Admin override").
//
// David's rule: the super admin only (David) can lift any limit for a chosen account — client
// cap, number of domains, credit caps and plan features. Every change goes in the audit log with
// who, when and why. The account's own billing screen shows that an override is on.
//
// The server refuses every role except `super_admin` (403), so an ordinary platform admin who
// opens this screen sees the refusal sentence, not a form.
//
//   GET  /api/v1/admin/agency-overrides[?tenant_id=]
//   PUT  /api/v1/admin/agency-overrides/:tenant_id   { client_cap, max_domains,
//                                                      monthly_credit_cap, daily_credit_ceiling,
//                                                      plan_features, reason, is_active }
//   GET  /api/v1/admin/agency-overrides/audit[?tenant_id=]
import { h, html, useState, useEffect, API } from './core.js';

const AgencyOverridesScreen = () => {
  const [tenants, setTenants] = useState([]);
  const [tenantId, setTenantId] = useState('');
  const [overrides, setOverrides] = useState([]);
  const [audit, setAudit] = useState([]);
  const [err, setErr] = useState(null);
  const [note, setNote] = useState(null);
  const [busy, setBusy] = useState(false);
  const [form, setForm] = useState({ client_cap: '', max_domains: '', monthly_credit_cap: '', daily_credit_ceiling: '', reason: '' });

  const load = (tid) => {
    const q = tid ? ('?tenant_id=' + encodeURIComponent(tid)) : '';
    API.get('/admin/agency-overrides' + q)
      .then(d => { setOverrides((d && d.overrides) || []); setErr(null); })
      .catch(e => setErr(e.message || String(e)));
    API.get('/admin/agency-overrides/audit' + q)
      .then(d => setAudit((d && d.audit) || []))
      .catch(() => setAudit([]));
  };

  useEffect(() => {
    API.get('/admin/tenants')
      .then(d => { const list = Array.isArray(d) ? d : (d.tenants || d.accounts || d.data || []); setTenants(list); })
      .catch(() => setTenants([]));
    load('');
  }, []);

  const set = (k, v) => setForm(Object.assign({}, form, { [k]: v }));
  const num = (v) => (String(v || '').trim() === '' ? null : Number(v));

  const save = () => {
    if (!tenantId) { setErr('Choose a workspace first.'); return; }
    if (!String(form.reason || '').trim()) { setErr('A reason is required — the audit log records who, when and why.'); return; }
    setBusy(true); setErr(null);
    API.put('/admin/agency-overrides/' + encodeURIComponent(tenantId), {
      client_cap: num(form.client_cap), max_domains: num(form.max_domains),
      monthly_credit_cap: num(form.monthly_credit_cap), daily_credit_ceiling: num(form.daily_credit_ceiling),
      reason: String(form.reason).trim(), is_active: true,
    }).then(d => { setNote('Override saved (' + (d && d.action) + ').'); load(tenantId); })
      .catch(e => setErr(e.message || String(e)))
      .then(() => setBusy(false));
  };

  const clearIt = () => {
    if (!tenantId) return;
    setBusy(true); setErr(null);
    API.put('/admin/agency-overrides/' + encodeURIComponent(tenantId), { reason: String(form.reason || 'cleared').trim() || 'cleared', is_active: false })
      .then(() => { setNote('Override cleared.'); load(tenantId); })
      .catch(e => setErr(e.message || String(e)))
      .then(() => setBusy(false));
  };

  const field = (k, label, placeholder) => html`<label class="block"><span class="text-sm font-medium">${label}</span>
    <input class="input mt-1" data-override-field=${k} type="number" min="0" placeholder=${placeholder || ''}
      value=${form[k]} onInput=${e => set(k, e.target.value)} /></label>`;

  return html`<div data-agency-overrides="screen">
    <h2 class="text-xl font-bold mb-1">Agency overrides</h2>
    <p class="text-sm text-gray-500 mb-4">Super admin only. Lifts a workspace's client cap, domain count or credit caps without changing its plan. Every change is written to the audit log with who, when and why.</p>
    ${err && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700" data-overrides="error">${err}</p></div>`}
    ${note && html`<div class="card" style="border-left:4px solid #059669"><p class="text-sm text-gray-700" data-overrides="notice">${note}</p></div>`}
    <div class="card">
      <h3 class="font-semibold mb-2">Set an override</h3>
      <label class="block mb-2"><span class="text-sm font-medium">Workspace</span>
        <select class="input mt-1" data-override-field="tenant_id" value=${tenantId} onChange=${e => { const v = e.target.value; setTenantId(v); if (v) load(v); }}>
          <option value="">— choose a workspace —</option>
          ${tenants.map(t => html`<option value=${t.id}>${t.name || t.id}</option>`)}
        </select></label>
      <div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(180px,1fr))">
        ${field('client_cap', 'Client cap', 'e.g. 250')}
        ${field('max_domains', 'Domains', 'e.g. 25')}
        ${field('monthly_credit_cap', 'Monthly credit cap', 'e.g. 50000')}
        ${field('daily_credit_ceiling', 'Daily credit ceiling', 'e.g. 2000')}
      </div>
      <label class="block mt-3"><span class="text-sm font-medium">Why (required)</span>
        <input class="input mt-1" data-override-field="reason" placeholder="e.g. David approved a temporary lift for the launch"
          value=${form.reason} onInput=${e => set('reason', e.target.value)} /></label>
      <div class="mt-3" style="display:flex;gap:8px">
        <button class="btn" data-overrides="save" disabled=${busy || !tenantId} onClick=${save}>${busy ? 'Saving…' : 'Save override'}</button>
        <button class="btn btn-outline" data-overrides="clear" disabled=${busy || !tenantId} onClick=${clearIt}>Clear override</button>
      </div>
    </div>
    <div class="card">
      <h3 class="font-semibold mb-2">Overrides in force</h3>
      <table class="table"><thead><tr><th>Workspace</th><th>Client cap</th><th>Domains</th><th>Monthly credit cap</th><th>Daily ceiling</th><th>Why</th><th>Set by</th><th>Active</th></tr></thead>
        <tbody>
          ${overrides.length === 0 ? html`<tr><td colSpan="8" class="text-sm text-gray-400">No overrides yet.</td></tr>`
            : overrides.map(o => html`<tr data-override-id=${o.id}>
                <td>${o.tenant_name}</td><td>${o.client_cap != null ? o.client_cap : '—'}</td>
                <td>${o.max_domains != null ? o.max_domains : '—'}</td>
                <td>${o.monthly_credit_cap != null ? o.monthly_credit_cap : '—'}</td>
                <td>${o.daily_credit_ceiling != null ? o.daily_credit_ceiling : '—'}</td>
                <td class="text-xs">${o.reason}</td><td class="text-xs">${o.set_by_email || '—'}</td>
                <td><span class=${'badge ' + (o.is_active ? 'badge-blue' : 'badge-yellow')}>${o.is_active ? 'on' : 'cleared'}</span></td>
              </tr>`)}
        </tbody></table>
    </div>
    <div class="card">
      <h3 class="font-semibold mb-2">Audit log (who / when / why)</h3>
      <table class="table"><thead><tr><th>When</th><th>Who</th><th>Action</th><th>Why</th></tr></thead>
        <tbody>
          ${audit.length === 0 ? html`<tr><td colSpan="4" class="text-sm text-gray-400">No audit rows yet.</td></tr>`
            : audit.map(a => html`<tr data-audit-id=${a.id}>
                <td class="text-xs">${a.created_at || ''}</td>
                <td class="text-xs">${a.actor_email || '—'} <span class="text-gray-400">${a.actor_role || ''}</span></td>
                <td class="text-xs">${a.action}</td>
                <td class="text-xs">${a.reason || ''}</td>
              </tr>`)}
        </tbody></table>
    </div>
  </div>`;
};

export { AgencyOverridesScreen };
