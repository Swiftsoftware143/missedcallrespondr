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

// The Agency plan's client portal keeps its OWN limits override (max client accounts, max domains,
// and the "Powered by MissedCall Respondr" line), written through the portal's super-admin route
// (PUT /respondr/admin/agencies/:id/limits — kanban t_f8b6a8d0). It is a root-level path, not
// /api/v1, so it is called with fetch + the session token; the server swaps a platform admin's
// session onto the portal's admin key.
const portalCall = async (path, method, body) => {
  const token = sessionStorage.getItem('mc_token');
  const r = await fetch(window.location.origin + path, {
    method: method || 'GET',
    headers: Object.assign({ 'Content-Type': 'application/json' }, token ? { Authorization: 'Bearer ' + token } : {}),
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  let d = null;
  try { d = await r.json(); } catch (e) { d = null; }
  if (!r.ok) {
    const err = new Error((d && (d.error || d.message)) || ('Request failed (' + r.status + ')'));
    err.status = r.status; throw err;
  }
  if (d === null) {
    const err = new Error('The agency portal modules are not switched on for this installation.');
    err.status = 404; throw err;
  }
  return d;
};

const AgencyOverridesScreen = () => {
  const [tenants, setTenants] = useState([]);
  const [tenantId, setTenantId] = useState('');
  const [overrides, setOverrides] = useState([]);
  const [audit, setAudit] = useState([]);
  const [err, setErr] = useState(null);
  const [note, setNote] = useState(null);
  const [busy, setBusy] = useState(false);
  const [form, setForm] = useState({ client_cap: '', max_domains: '', monthly_credit_cap: '', daily_credit_ceiling: '', reason: '' });
  const [portal, setPortal] = useState({ loaded: false, off: false, error: null, limits: null, already_overridden: false, powered_by: true, max_clients: '', max_domains: '', hide_powered_by: false, reason: '' });

  const loadPortal = (tid) => {
    if (!tid) { setPortal({ loaded: true, off: true, error: null }); return; }
    Promise.all([
      portalCall('/respondr/agency/' + encodeURIComponent(tid) + '/status'),
      portalCall('/respondr/agency/' + encodeURIComponent(tid) + '/settings'),
    ]).then(([st, se]) => {
      const lim = (st && st.limits) || {};
      const s = (se && se.settings) || {};
      setPortal({
        loaded: true, off: false, error: null,
        limits: lim, already_overridden: !!lim.overridden,
        powered_by: s.powered_by !== false,
        max_clients: lim.max_clients !== undefined && lim.max_clients !== null ? String(lim.max_clients) : '',
        max_domains: lim.max_domains !== undefined && lim.max_domains !== null ? String(lim.max_domains) : '',
        hide_powered_by: s.powered_by === false,
        reason: '',
      });
    }).catch(e => setPortal({ loaded: true, off: true, error: e.message || String(e) }));
  };

  const setPortalField = (k, v) => setPortal(Object.assign({}, portal, { [k]: v }));

  const savePortal = () => {
    if (!tenantId) { setErr('Choose a workspace first.'); return; }
    if (!String(portal.reason || '').trim()) { setErr('A reason is required for the agency portal override too — its audit log records who, when and why.'); return; }
    setBusy(true); setErr(null);
    portalCall('/respondr/admin/agencies/' + encodeURIComponent(tenantId) + '/limits', 'PUT', {
      max_clients: Number(portal.max_clients || 0), max_domains: Number(portal.max_domains || 0),
      hide_powered_by: !!portal.hide_powered_by, reason: String(portal.reason).trim(),
    }).then(d => {
      setNote('Agency portal override saved: ' + (d && d.max_clients) + ' client accounts, ' + (d && d.max_domains) + ' domains'
        + (d && d.hide_powered_by ? ', Powered-by line hidden' : ', Powered-by line shown') + '.');
      loadPortal(tenantId);
    }).catch(e => setErr(e.message || String(e))).then(() => setBusy(false));
  };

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
        <select class="input mt-1" data-override-field="tenant_id" value=${tenantId} onChange=${e => { const v = e.target.value; setTenantId(v); if (v) load(v); loadPortal(v); }}>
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
    ${tenantId ? html`<div class="card" data-agency-portal-override="screen">
      <h3 class="font-semibold mb-1">Agency portal override</h3>
      <p class="text-sm text-gray-500 mb-3">The Agency plan's client-portal allowance for this workspace: how many client accounts and custom domains its portal may hold, and whether the "Powered by MissedCall Respondr" line shows on its client pages and report emails. Saved through the portal's own super-admin route and written to the portal's audit log.</p>
      ${portal.off ? html`<p class="text-sm text-amber-800" data-agency-portal-override="off">${portal.error || 'The agency portal modules are not switched on for this installation.'}</p>` : html`
      <div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(180px,1fr))">
        <label class="block"><span class="text-sm font-medium">Max client accounts</span>
          <input class="input mt-1" type="number" min="0" data-agency-portal-field="max_clients" value=${portal.max_clients} onInput=${e => setPortalField('max_clients', e.target.value)} /></label>
        <label class="block"><span class="text-sm font-medium">Max domains</span>
          <input class="input mt-1" type="number" min="0" data-agency-portal-field="max_domains" value=${portal.max_domains} onInput=${e => setPortalField('max_domains', e.target.value)} /></label>
        <label class="block"><span class="text-sm font-medium">Client pages</span>
          <select class="input mt-1" data-agency-portal-field="hide_powered_by" value=${portal.hide_powered_by ? 'hide' : 'show'} onChange=${e => setPortalField('hide_powered_by', e.target.value === 'hide')}>
            <option value="show">Show the Powered-by line</option>
            <option value="hide">Hide the Powered-by line</option>
          </select></label>
      </div>
      ${portal.limits ? html`<p class="text-xs text-gray-500 mt-2" data-agency-portal-override="current">Current allowance: ${portal.limits.max_clients} client accounts, ${portal.limits.max_domains} domains${portal.already_overridden ? ' (super-admin override in force)' : ''}. Powered-by line: ${portal.powered_by ? 'shown' : 'hidden'}.</p>` : null}
      <label class="block mt-3"><span class="text-sm font-medium">Why (required)</span>
        <input class="input mt-1" data-agency-portal-field="reason" placeholder="e.g. David approved extra client accounts for the launch"
          value=${portal.reason} onInput=${e => setPortalField('reason', e.target.value)} /></label>
      <div class="mt-3"><button class="btn" data-agency-portal="save" disabled=${busy} onClick=${savePortal}>${busy ? 'Saving…' : 'Save portal override'}</button></div>`}
    </div>` : null}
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
