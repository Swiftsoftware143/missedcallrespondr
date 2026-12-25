// agency.js — the AGENCY tab (SwiftImpact Solutions' own client roster) and the CLIENT ANALYTICS
// dashboard (the analytics-only login). Migration 000122, Muse bus 9563/9566/9567/9571,
// kanban t_6238b191.
//
// The Agency tab is rendered ONLY for a workspace the server flags `agency: true` (tenants.is_agency)
// — the tab is never public and no link to it exists outside the signed-in SwiftImpact account.
// Every call here is scoped to that workspace by the server; the platform admin console has no
// client list (Muse bus 9567).
//
// The client analytics login (role `client_analytics`) gets ONLY <ClientAnalytics/>: the console
// shell renders it alone, and the server refuses every other route with 403.
import { html, API, S, viewState, renderApp } from './core.js';

const EMPTY_FORM = { business: '', website: '', contact: '', phone: '', email: '', access_email: '', status: 'active', notes: '', workspace_tenant_id: '' };

const Agency = () => {
  const st = viewState('agency', { loaded: false, clients: [], error: null, busy: null, notice: null, claimLink: null, editing: null, form: Object.assign({}, EMPTY_FORM) });
  const load = async () => {
    st.error = null;
    try {
      const d = await API.get('/agency/clients');
      st.clients = (d && d.clients) || [];
    } catch (e) { st.error = e.message; st.clients = []; }
    st.loaded = true; renderApp();
  };
  if (!st.loaded) { st.loaded = true; load(); }

  const setField = (k, v) => { st.form[k] = v; renderApp(); };
  const startEdit = (c) => {
    st.editing = c.id;
    st.form = { business: c.business || '', website: c.website || '', contact: c.contact || '', phone: c.phone || '', email: c.email || '', access_email: c.access_email || '', status: c.status || 'active', notes: c.notes || '', workspace_tenant_id: c.workspace_tenant_id || '' };
    st.notice = null; st.claimLink = null; renderApp();
  };
  const resetForm = () => { st.editing = null; st.form = Object.assign({}, EMPTY_FORM); renderApp(); };

  const save = async () => {
    st.busy = 'save'; st.error = null; st.notice = null; st.claimLink = null; renderApp();
    const body = {};
    Object.keys(EMPTY_FORM).forEach(k => { const v = String(st.form[k] || '').trim(); if (v !== '') body[k] = v; });
    try {
      const d = st.editing
        ? await API.put('/agency/clients/' + encodeURIComponent(st.editing), body)
        : await API.post('/agency/clients', body);
      const cs = (d && d.core_sync) || null;
      let msg = st.editing ? 'Client saved.' : 'Client added.';
      if (cs) {
        if (cs.configured === false) msg += ' ' + (cs.detail || 'CoreSwift is not connected.');
        else msg += (cs.contact_synced ? ' Contact synced to CoreSwift.' : ' ' + (cs.contact_note || 'Contact not synced.')) + (cs.company_synced ? ' Company synced.' : ' ' + (cs.company_note || 'Company not synced.'));
      }
      if (d && d.login && d.login.created) msg += ' ' + (d.login.detail || '');
      st.notice = msg;
      st.claimLink = (d && d.login && d.login.claim_link) || null;
      st.editing = null; st.form = Object.assign({}, EMPTY_FORM);
      await load();
    } catch (e) { st.error = e.message; }
    st.busy = null; renderApp();
  };

  const remove = async (c) => {
    st.busy = 'del-' + c.id; st.error = null; st.notice = null; renderApp();
    try {
      await API.del('/agency/clients/' + encodeURIComponent(c.id));
      st.notice = 'Removed ' + c.business + ' and revoked its login.';
    } catch (e) { st.error = e.message; }
    st.busy = null; await load();
  };

  const row = (c) => html`<tr data-agency-client=${c.id}>
    <td><strong>${c.business}</strong>${c.website ? html`<div class="text-xs text-gray-500">${c.website}</div>` : null}</td>
    <td>${c.contact || '—'}<div class="text-xs text-gray-500">${c.email || ''}</div></td>
    <td>${c.phone || '—'}</td>
    <td>${c.access_email || '—'}${c.login_created ? html`<span class="badge badge-blue ml-1" data-agency-login="created">login</span>` : null}</td>
    <td><span class="badge ${c.status === 'active' ? 'badge-blue' : 'badge-yellow'}">${c.status}</span></td>
    <td style="white-space:nowrap">
      <button type="button" class="btn btn-sm btn-outline" data-agency-edit=${c.id} onClick=${() => startEdit(c)}>Edit</button>
      <button type="button" class="btn btn-sm btn-red" data-agency-del=${c.id} disabled=${st.busy === 'del-' + c.id} onClick=${() => remove(c)}>Remove</button>
    </td>
  </tr>`;

  const field = (k, label, type, placeholder) => html`<label class="block"><span class="text-sm font-medium">${label}</span>
    <input class="input mt-1" data-agency-field=${k} type=${type || 'text'} placeholder=${placeholder || ''} value=${st.form[k] || ''} onInput=${e => setField(k, e.target.value)} /></label>`;

  return html`<div data-agency="screen">
    <div class="flex items-center justify-between mb-4" style="flex-wrap:wrap;gap:8px">
      <div>
        <h2 class="text-xl font-bold">Agency clients</h2>
        <p class="text-sm text-gray-500">Your own client roster. Each client's <strong>access email</strong> gets an analytics-only login — its own dashboard, nothing else.</p>
      </div>
      <button type="button" class="btn btn-sm btn-outline" data-agency-refresh onClick=${() => { st.loaded = false; load(); }}>Refresh</button>
    </div>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700" data-agency="error">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p class="text-sm text-gray-700" data-agency="notice">${st.notice}</p></div>`}
    ${st.claimLink && html`<div class="card" id="agency-claim-link"><p class="text-sm text-gray-700">No email could be sent — give the client this single-use set-password link:</p><p class="text-xs" style="word-break:break-all"><code>${st.claimLink}</code></p></div>`}
    <div class="card">
      <h3 class="font-semibold mb-2">${st.editing ? 'Edit client' : 'Add a client'}</h3>
      <div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(200px,1fr))">
        ${field('business', 'Business name *')}
        ${field('website', 'Website', 'url', 'https://...')}
        ${field('contact', 'Contact person')}
        ${field('phone', 'Phone', 'tel')}
        ${field('email', 'Email')}
        ${field('access_email', 'Access email (client login)', 'email')}
        <label class="block"><span class="text-sm font-medium">Status</span>
          <select class="input mt-1" data-agency-field="status" value=${st.form.status} onChange=${e => setField('status', e.target.value)}>
            <option value="active">active</option><option value="paused">paused</option><option value="archived">archived</option>
          </select></label>
        ${field('workspace_tenant_id', 'Workspace id (optional)')}
      </div>
      <div class="mt-3">
        <label class="block"><span class="text-sm font-medium">Notes</span>
          <textarea class="input mt-1" data-agency-field="notes" rows="2" value=${st.form.notes || ''} onInput=${e => setField('notes', e.target.value)}></textarea></label>
      </div>
      <div class="mt-3" style="display:flex;gap:8px">
        <button type="button" class="btn" data-agency-save disabled=${!!st.busy || !String(st.form.business || '').trim()} onClick=${save}>${st.busy === 'save' ? 'Saving…' : (st.editing ? 'Save changes' : 'Add client')}</button>
        ${st.editing && html`<button type="button" class="btn btn-outline" onClick=${resetForm}>Cancel</button>`}
      </div>
    </div>
    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Business</th><th>Contact</th><th>Phone</th><th>Client login</th><th>Status</th><th></th></tr></thead>
        <tbody>
          ${st.clients.length === 0
            ? html`<tr><td colspan="6" class="text-sm text-gray-400">No clients yet — add your first one above.</td></tr>`
            : st.clients.map(row)}
        </tbody>
      </table>
    </div>
  </div>`;
};

// The CLIENT's own analytics dashboard — the ONLY screen a `client_analytics` login can open.
const ClientAnalytics = () => {
  const st = viewState('client_analytics', { loaded: false, data: null, error: null });
  const load = async () => {
    st.error = null;
    try { st.data = await API.get('/agency/client/analytics'); }
    catch (e) { st.error = e.message; st.data = null; }
    st.loaded = true; renderApp();
  };
  if (!st.loaded) { st.loaded = true; load(); }
  const d = st.data || {};
  const c = d.client || {};
  const a = d.analytics || {};
  return html`<div class="main" style="margin-left:0;max-width:900px;margin:0 auto;padding:24px" data-client-analytics="screen">
    <div class="flex items-center justify-between mb-4" style="flex-wrap:wrap;gap:8px">
      <div>
        <h2 class="text-xl font-bold">${c.business || 'Your analytics'}</h2>
        <p class="text-sm text-gray-500">Your own analytics dashboard${c.website ? html` · ${c.website}` : null}</p>
      </div>
      <button type="button" class="btn btn-sm btn-outline" data-client-analytics-refresh onClick=${() => { st.loaded = false; load(); }}>Refresh</button>
    </div>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700" data-client-analytics="error">${st.error}</p></div>`}
    <div class="card">
      <p class="text-sm text-gray-600">Period <strong>${a.period || '—'}</strong>. ${a.note || ''}</p>
      <div class="grid gap-3 mt-3" style="grid-template-columns:repeat(auto-fit,minmax(150px,1fr))">
        <div class="card" style="margin:0"><div class="text-2xl font-bold" data-client-analytics="calls">${a.calls || 0}</div><div class="text-xs text-gray-500">calls</div></div>
        <div class="card" style="margin:0"><div class="text-2xl font-bold" data-client-analytics="texts">${a.texts_sent || 0}</div><div class="text-xs text-gray-500">texts sent</div></div>
        <div class="card" style="margin:0"><div class="text-2xl font-bold" data-client-analytics="leads">${a.leads || 0}</div><div class="text-xs text-gray-500">leads</div></div>
        <div class="card" style="margin:0"><div class="text-2xl font-bold" data-client-analytics="rate">${a.response_rate_percent || 0}%</div><div class="text-xs text-gray-500">response rate</div></div>
      </div>
    </div>
    <div class="card">
      <h3 class="font-semibold mb-1">Your details</h3>
      <p class="text-sm text-gray-700">Contact: <strong>${c.contact || '—'}</strong> · Phone: <strong>${c.phone || '—'}</strong> · Email: <strong>${c.email || '—'}</strong></p>
      <p class="text-xs text-gray-500 mt-2">This login is an analytics-only login: it opens this dashboard and nothing else. Your agency manages your account settings.</p>
      <button type="button" class="btn btn-sm btn-outline mt-2" onClick=${() => { API.logout(); location.href = '/'; }}>Sign out</button>
    </div>
  </div>`;
};

export { Agency, ClientAnalytics };
