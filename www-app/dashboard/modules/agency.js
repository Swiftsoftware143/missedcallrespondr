// agency.js — the AGENCY tab (the agency's own client roster), the AGENCY SETTINGS tab, the
// AGENCY CREDITS tab and the CLIENT ANALYTICS dashboard (the analytics-only login). Migration
// 000122 (roster + client login) and 000128 (Agency plans 1/2/3: client cap, per-client credit
// cap, own domain, logo + colours, credits). Kanban t_6238b191 + t_c311b10d.
//
// The Agency tab is rendered ONLY for a workspace the server flags `agency: true` (tenants.is_agency)
// — the tab is never public and no link to it exists outside the signed-in account. Every call
// here is scoped to that workspace by the server; the platform admin console has no client list.
//
// The client analytics login (role `client_analytics`) gets ONLY <ClientAnalytics/>: the console
// shell renders it alone, and the server refuses every other route with 403.
import { html, API, S, viewState, renderApp } from './core.js';

const EMPTY_FORM = { business: '', website: '', contact: '', phone: '', email: '', access_email: '', status: 'active', notes: '', workspace_tenant_id: '' };
const EMPTY_SETTINGS = { logo_url: '', primary_color: '#2563eb', accent_color: '#0ea5e9', custom_domain: '', support_email: '', report_schedule: 'monthly', report_fields: ['missed_calls', 'replies', 'bookings', 'message_answers'] };

const Agency = () => {
  const st = viewState('agency', {
    loaded: false, clients: [], limits: null, capOffer: null, credits: null,
    settings: EMPTY_SETTINGS, settingsLoaded: false, tab: 'clients', capEdit: {},
    error: null, busy: null, notice: null, claimLink: null, editing: null,
    form: Object.assign({}, EMPTY_FORM),
  });
  const load = async () => {
    st.error = null;
    try {
      const d = await API.get('/agency/clients');
      st.clients = (d && d.clients) || [];
      st.limits = (d && d.limits) || null;
      st.capOffer = (d && d.cap_offer) || null;
    } catch (e) { st.error = e.message; st.clients = []; }
    try {
      st.credits = await API.get('/agency/credits');
    } catch (e) { st.credits = null; }
    try {
      const s = await API.get('/agency/settings');
      const cur = (s && s.settings) || {};
      st.settings = Object.assign({}, EMPTY_SETTINGS, {
        logo_url: cur.logo_url || '', primary_color: cur.primary_color || '#2563eb',
        accent_color: cur.accent_color || '#0ea5e9', custom_domain: cur.custom_domain || '',
        support_email: cur.support_email || '', report_schedule: cur.report_schedule || 'monthly',
        report_fields: cur.report_fields || EMPTY_SETTINGS.report_fields,
      });
      st.settingsLoaded = true;
    } catch (e) { st.settingsLoaded = true; }
    st.loaded = true; renderApp();
  };
  if (!st.loaded) { st.loaded = true; load(); }

  const setField = (k, v) => { st.form[k] = v; renderApp(); };
  const setSetting = (k, v) => { st.settings[k] = v; renderApp(); };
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
    } catch (e) {
      // 402 = the Agency plan's client cap is reached: the server names the plan; the console
      // renders the in-app upgrade offer from `/agency/limits`.
      st.error = e.message;
      if (e && e.body && e.body.code === 'agency_client_cap') st.capOffer = e.body;
      else { try { const l = await API.get('/agency/limits'); st.limits = l.limits; st.capOffer = l.cap_offer || null; } catch (e2) { /* keep the sentence */ } }
    }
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

  const saveSettings = async () => {
    st.busy = 'settings'; st.error = null; st.notice = null; renderApp();
    try {
      const s = await API.put('/agency/settings', {
        logo_url: st.settings.logo_url, primary_color: st.settings.primary_color,
        accent_color: st.settings.accent_color, custom_domain: st.settings.custom_domain,
        support_email: st.settings.support_email, report_schedule: st.settings.report_schedule,
        report_fields: st.settings.report_fields,
      });
      const cur = (s && s.settings) || {};
      st.settings = Object.assign({}, st.settings, cur);
      st.notice = 'Agency settings saved.';
    } catch (e) { st.error = e.message; }
    st.busy = null; renderApp();
  };

  const saveCap = async (c) => {
    const raw = st.capEdit[c.id];
    const cap = raw === undefined ? c.monthly_credit_cap : raw;
    st.busy = 'cap-' + c.id; st.error = null; st.notice = null; renderApp();
    try {
      await API.put('/agency/clients/' + encodeURIComponent(c.id) + '/credit-cap', {
        monthly_credit_cap: (cap === '' || cap === null || cap === undefined) ? null : Number(cap),
      });
      st.notice = 'Credit cap saved for ' + c.business + '.';
      delete st.capEdit[c.id];
    } catch (e) { st.error = e.message; }
    st.busy = null; await load();
  };

  const lim = st.limits || {};
  const atCap = !!(st.capOffer && st.capOffer.at_cap);
  const capCard = atCap ? html`<div class="card" id="agency-cap-prompt" data-agency-cap="prompt" style="border-left:4px solid #d97706">
      <h3 class="font-semibold">${st.capOffer.message}</h3>
      <p class="text-sm text-gray-600 mt-1">Your plan holds ${st.capOffer.cap} client accounts (${st.capOffer.count} in use). Adding another client is blocked on this plan — add-ons and overage accounts do not raise a client cap.</p>
      <div class="mt-3" data-agency-cap="cta">
        ${st.capOffer.cta === 'upgrade' && st.capOffer.next_plan
          ? html`<p class="text-sm"><strong>${st.capOffer.next_plan.name}</strong> — $${Number(st.capOffer.next_plan.price_monthly || 0).toFixed(0)}/month · ${st.capOffer.next_plan.max_client_accounts} client accounts</p>
            <p class="text-xs text-gray-500">Draft pricing: upgrades are not purchasable yet — nothing is charged.</p>`
          : html`<p class="text-sm"><strong>${st.capOffer.cta_label || 'contact SwiftSoftware'}</strong></p>`}
      </div>
    </div>` : null;

  const row = (c) => html`<tr data-agency-client=${c.id}>
    <td><strong>${c.business}</strong>${c.website ? html`<div class="text-xs text-gray-500">${c.website}</div>` : null}</td>
    <td>${c.contact || '—'}<div class="text-xs text-gray-500">${c.email || ''}</div></td>
    <td>${c.phone || '—'}</td>
    <td>${c.access_email || '—'}${c.login_created ? html`<span class="badge badge-blue ml-1" data-agency-login="created">login</span>` : null}</td>
    <td><span class="badge ${c.status === 'active' ? 'badge-blue' : 'badge-yellow'}">${c.status}</span></td>
    <td style="white-space:nowrap">
      <input class="input" style="width:90px;display:inline-block" type="number" min="0" placeholder="no cap"
        data-agency-cap-input=${c.id} value=${st.capEdit[c.id] !== undefined ? st.capEdit[c.id] : (c.monthly_credit_cap === null || c.monthly_credit_cap === undefined ? '' : c.monthly_credit_cap)}
        onInput=${e => { st.capEdit[c.id] = e.target.value; }} />
      <button type="button" class="btn btn-sm btn-outline" data-agency-cap-save=${c.id} disabled=${st.busy === 'cap-' + c.id} onClick=${() => saveCap(c)}>Save cap</button>
    </td>
    <td style="white-space:nowrap">
      <button type="button" class="btn btn-sm btn-outline" data-agency-edit=${c.id} onClick=${() => startEdit(c)}>Edit</button>
      <button type="button" class="btn btn-sm btn-red" data-agency-del=${c.id} disabled=${st.busy === 'del-' + c.id} onClick=${() => remove(c)}>Remove</button>
    </td>
  </tr>`;

  const field = (k, label, type, placeholder) => html`<label class="block"><span class="text-sm font-medium">${label}</span>
    <input class="input mt-1" data-agency-field=${k} type=${type || 'text'} placeholder=${placeholder || ''} value=${st.form[k] || ''} onInput=${e => setField(k, e.target.value)} /></label>`;

  const tabBar = html`<div class="flex gap-2 mb-4" style="flex-wrap:wrap" data-agency-tabs="1">
    ${[['clients', 'Clients'], ['settings', 'Agency settings'], ['credits', 'Credits']].map(([id, label]) =>
      html`<button type="button" class="btn btn-sm ${st.tab === id ? '' : 'btn-outline'}" data-agency-tab=${id} onClick=${() => { st.tab = id; renderApp(); }}>${label}</button>`)}
  </div>`;

  const head = html`<div class="flex items-center justify-between mb-4" style="flex-wrap:wrap;gap:8px">
      <div>
        <h2 class="text-xl font-bold">Agency</h2>
        <p class="text-sm text-gray-500">${lim.plan_name ? html`<strong>${lim.plan_name}</strong> · ` : null}${lim.max_client_accounts !== null && lim.max_client_accounts !== undefined
          ? html`<span data-agency-limits="clients">${lim.clients_used || st.clients.length} of ${lim.max_client_accounts} client accounts</span> · <span data-agency-limits="domains">${lim.max_domains} domain${lim.max_domains === 1 ? '' : 's'}</span> · <span data-agency-limits="credits">${lim.included_credits || 0} credits a month</span>`
          : html`<span class="text-xs">No Agency plan seated on this workspace yet.</span>`}
          ${lim.override_active ? html` <span class="badge badge-yellow" data-agency-limits="override">override on</span>` : null}</p>
      </div>
      <button type="button" class="btn btn-sm btn-outline" data-agency-refresh onClick=${() => { st.loaded = false; load(); }}>Refresh</button>
    </div>`;

  const messages = html`${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700" data-agency="error">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p class="text-sm text-gray-700" data-agency="notice">${st.notice}</p></div>`}
    ${st.claimLink && html`<div class="card" id="agency-claim-link"><p class="text-sm text-gray-700">No email could be sent — give the client this single-use set-password link:</p><p class="text-xs" style="word-break:break-all"><code>${st.claimLink}</code></p></div>`}`;

  const clientsTab = html`${capCard}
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
        <button type="button" class="btn" data-agency-save disabled=${!!st.busy || atCap || !String(st.form.business || '').trim()} onClick=${save}>${st.busy === 'save' ? 'Saving…' : (st.editing ? 'Save changes' : 'Add client')}</button>
        ${st.editing && html`<button type="button" class="btn btn-outline" onClick=${resetForm}>Cancel</button>`}
      </div>
    </div>
    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Business</th><th>Contact</th><th>Phone</th><th>Client login</th><th>Status</th><th>Monthly credit cap</th><th></th></tr></thead>
        <tbody>
          ${st.clients.length === 0
            ? html`<tr><td colspan="7" class="text-sm text-gray-400">No clients yet — add your first one above.</td></tr>`
            : st.clients.map(row)}
        </tbody>
      </table>
    </div>`;

  const settingsTab = html`<div class="card" data-agency-settings="screen">
    <h3 class="font-semibold mb-1">Agency settings</h3>
    <p class="text-sm text-gray-500 mb-3">Your logo, colours and own domain on your <strong>agency portal</strong> only. Respondr's own pages keep Respondr branding.</p>
    <div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(220px,1fr))">
      <label class="block"><span class="text-sm font-medium">Logo URL</span>
        <input class="input mt-1" data-agency-settings-field="logo_url" placeholder="https://..." value=${st.settings.logo_url || ''} onInput=${e => setSetting('logo_url', e.target.value)} /></label>
      <label class="block"><span class="text-sm font-medium">Primary colour</span>
        <input class="input mt-1" data-agency-settings-field="primary_color" type="color" value=${st.settings.primary_color || '#2563eb'} onInput=${e => setSetting('primary_color', e.target.value)} /></label>
      <label class="block"><span class="text-sm font-medium">Accent colour</span>
        <input class="input mt-1" data-agency-settings-field="accent_color" type="color" value=${st.settings.accent_color || '#0ea5e9'} onInput=${e => setSetting('accent_color', e.target.value)} /></label>
      <label class="block"><span class="text-sm font-medium">Own domain / subdomain</span>
        <input class="input mt-1" data-agency-settings-field="custom_domain" placeholder="portal.youragency.com" value=${st.settings.custom_domain || ''} onInput=${e => setSetting('custom_domain', e.target.value)} />
        <span class="text-xs text-gray-500">Included: ${lim.max_domains !== null && lim.max_domains !== undefined ? lim.max_domains : 0}. Extra domains are $10/month on Agency plans.</span></label>
      <label class="block"><span class="text-sm font-medium">Support email shown to clients</span>
        <input class="input mt-1" data-agency-settings-field="support_email" type="email" value=${st.settings.support_email || ''} onInput=${e => setSetting('support_email', e.target.value)} /></label>
      <label class="block"><span class="text-sm font-medium">Monthly report</span>
        <select class="input mt-1" data-agency-settings-field="report_schedule" value=${st.settings.report_schedule || 'monthly'} onChange=${e => setSetting('report_schedule', e.target.value)}>
          <option value="monthly">Send every month</option><option value="off">Off</option>
        </select></label>
    </div>
    <div class="card mt-3" id="agency-brand-preview" data-agency-preview="1" style=${'border-left:6px solid ' + (st.settings.primary_color || '#2563eb') + ';background:' + (st.settings.accent_color || '#0ea5e9') + '12'}>
      <p class="text-sm font-semibold" style=${'color:' + (st.settings.primary_color || '#2563eb')}>Live preview</p>
      ${st.settings.logo_url ? html`<img src=${st.settings.logo_url} alt="Agency logo" style="max-height:48px" />` : html`<p class="text-xs text-gray-500">Logo appears here.</p>`}
      <p class="text-xs text-gray-600 mt-1">${st.settings.custom_domain ? 'Your clients sign in at ' : 'Sign-in at '}${st.settings.custom_domain || '(default portal address)'}${st.settings.support_email ? ' · help: ' + st.settings.support_email : ''}</p>
    </div>
    <div class="mt-3">
      <button type="button" class="btn" data-agency-settings-save disabled=${st.busy === 'settings'} onClick=${saveSettings}>${st.busy === 'settings' ? 'Saving…' : 'Save agency settings'}</button>
    </div>
  </div>`;

  const cr = st.credits || {};
  const creditsTab = html`<div class="card" data-agency-credits="screen">
    <h3 class="font-semibold mb-1">Agency credits</h3>
    <p class="text-sm text-gray-500 mb-3">One balance for the whole agency: your plan's monthly credits (they reset each month) plus any packs you buy (packs roll over). Each new client is 1,100 credits once; each active client is 750 credits a month. No overage accounts.</p>
    <div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(150px,1fr))">
      <div class="card" style="margin:0"><div class="text-2xl font-bold" data-agency-credits="balance">${cr.balance || 0}</div><div class="text-xs text-gray-500">credits left</div></div>
      <div class="card" style="margin:0"><div class="text-2xl font-bold" data-agency-credits="plan">${(cr.plan && cr.plan.included_credits) || 0}</div><div class="text-xs text-gray-500">plan credits a month</div></div>
      <div class="card" style="margin:0"><div class="text-2xl font-bold" data-agency-credits="used">${cr.usage_this_period || 0}</div><div class="text-xs text-gray-500">used this period</div></div>
    </div>
    <div class="mt-3">
      <h4 class="font-semibold text-sm">Packs</h4>
      <p class="text-xs text-gray-500">${(cr.packs || []).map(p => html`<span class="badge badge-blue mr-2">${p.label || p.id}: ${p.credits} credits · $${(p.price_cents / 100).toFixed(0)}</span>`)}</p>
      <p class="text-xs text-gray-500">Packs roll over. Overage: ${cr.overage_enabled ? 'on' : 'off'}.</p>
    </div>
    <div class="mt-3">
      <h4 class="font-semibold text-sm">Per client this period</h4>
      <table class="table"><thead><tr><th>Client</th><th>Status</th><th>Used</th><th>Monthly cap</th></tr></thead><tbody>
        ${(cr.clients || []).map(c => html`<tr><td>${c.business}</td><td>${c.status}</td><td data-agency-credits-usage=${c.id}>${c.credits_used_this_period || 0}</td><td>${c.monthly_credit_cap === null || c.monthly_credit_cap === undefined ? 'no cap' : c.monthly_credit_cap}</td></tr>`)}
      </tbody></table>
    </div>
    <div class="mt-3">
      <h4 class="font-semibold text-sm">Change history</h4>
      <table class="table"><thead><tr><th>When</th><th>Action</th><th>Credits</th><th>Balance after</th><th></th></tr></thead><tbody>
        ${(cr.history || []).length === 0 ? html`<tr><td colspan="5" class="text-sm text-gray-400">No credit changes yet.</td></tr>`
          : (cr.history || []).map(h => html`<tr><td class="text-xs">${h.created_at || ''}</td><td>${h.action}</td><td>${h.amount}</td><td>${h.balance_after}</td><td class="text-xs text-gray-500">${h.description || ''}</td></tr>`)}
      </tbody></table>
    </div>
  </div>`;

  return html`<div data-agency="screen">
    ${head}
    ${tabBar}
    ${messages}
    ${st.tab === 'settings' ? settingsTab : (st.tab === 'credits' ? creditsTab : clientsTab)}
  </div>`;
};

// The CLIENT's own analysis dashboard — the ONLY screen a `client_analytics` login can open.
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
