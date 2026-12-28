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
const EMPTY_MEMBER = { email: '', name: '', role: 'manager' };
const EMPTY_DOMAIN = { host: '' };
const EMPTY_LOGIN = { tenant_id: '', email: '', name: '', monthly_report: true };

// The Agency screens' tabs. Each one has its own view id so the sidebar's Agency section can open it
// directly (www-app/dashboard/index.html) and the tab bar and the nav agree on what is open.
const AGENCY_TABS = [
  { id: 'clients', label: 'Clients', view: 'agency' },
  { id: 'team', label: 'Team members', view: 'agency-team' },
  { id: 'domains', label: 'Domains', view: 'agency-domains' },
  { id: 'logins', label: 'Client logins', view: 'agency-logins' },
  { id: 'settings', label: 'Agency settings', view: 'agency-settings' },
  { id: 'credits', label: 'Credits', view: 'agency-credits' },
];
const ROLE_LABEL = { owner: 'Owner', manager: 'Manager', read_only: 'Read-only' };
const ROLE_RANK = { read_only: 1, manager: 2, owner: 3 };

// The agency portal routes (crates/respondr-voice-text, mounted at /respondr/agency/<id>/... — the
// same door the admin console's campaign screens use for /respondr/admin/...). They are NOT under
// /api/v1, so they are called with fetch + the session token; the server scopes every call to the
// signed-in agency and resolves the person's role from the agency's own team list.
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
    err.status = r.status; err.body = d; throw err;
  }
  if (d === null) {
    const err = new Error('The agency portal modules are not reachable from this console yet.');
    err.status = 404; throw err;
  }
  return d;
};

const Agency = (props) => {
  const st = viewState('agency', {
    loaded: false, clients: [], limits: null, capOffer: null, credits: null,
    settings: EMPTY_SETTINGS, settingsLoaded: false, tab: 'clients', capEdit: {},
    error: null, busy: null, notice: null, claimLink: null, editing: null,
    form: Object.assign({}, EMPTY_FORM),
    // The agency portal half (team members, domains, client logins): the signed-in person's role on
    // the agency comes from the portal's own status route, never from a client-side guess.
    aid: '', role: null, status: null, portalOff: false, portalError: null,
    teamOwner: null, team: [], teamLoaded: false, teamError: null, teamBusy: null,
    memberForm: Object.assign({}, EMPTY_MEMBER),
    domains: [], domExtra: null, domainsLoaded: false, domainsError: null, domExtraError: null,
    domainBusy: null, domainForm: Object.assign({}, EMPTY_DOMAIN),
    logins: [], portalClients: [], loginsLoaded: false, loginsError: null, loginBusy: null,
    loginForm: Object.assign({}, EMPTY_LOGIN),
  });
  // The nav entry decides which tab opens; the tab bar moves the view id so both stay in step.
  const wantTab = (props && props.tab) || 'clients';
  if (st.tab !== wantTab) st.tab = wantTab;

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
    await loadPortal();
    st.loaded = true; renderApp();
  };

  // ── the agency portal half (team members, domains, client logins) ─────────────────────────────
  const agencyId = async () => {
    let u = API.user || {};
    // `/auth/me` names the account (tenant) id `account_id`; the login answer may carry tenant_id.
    if (!u.account_id && !u.tenant_id) { try { await API.refreshMe(); } catch (e) { /* keep the empty id */ } u = API.user || {}; }
    return u.account_id || u.tenant_id || '';
  };
  const portalBase = () => '/respondr/agency/' + encodeURIComponent(st.aid);

  const loadPortal = async () => {
    st.portalOff = false; st.portalError = null;
    st.aid = await agencyId();
    if (!st.aid) { st.portalOff = true; st.portalError = 'Could not read this account id from the signed-in session.'; return; }
    try {
      const s = await portalCall(portalBase() + '/status');
      st.status = s || null;
      st.role = (s && s.role) || null;
    } catch (e) {
      st.status = null; st.role = null; st.portalOff = true; st.portalError = e.message;
    }
  };

  const loadTeam = async () => {
    try {
      const d = await portalCall(portalBase() + '/team');
      st.teamOwner = (d && d.owner) || null;
      st.team = (d && d.members) || [];
      st.teamError = null;
    } catch (e) { st.teamError = e.message; st.team = []; }
    st.teamLoaded = true;
  };

  const loadDomains = async () => {
    try {
      const d = await portalCall(portalBase() + '/domains');
      st.domains = Array.isArray(d) ? d : ((d && d.domains) || []);
      st.domainsError = null;
    } catch (e) { st.domainsError = e.message; st.domains = []; }
    // The host's own /agency/domains carries the extra-domain add-on (draft $10/mo line + allowance).
    try { st.domExtra = await API.get('/agency/domains'); st.domExtraError = null; }
    catch (e) { st.domExtra = null; st.domExtraError = e.message; }
    st.domainsLoaded = true;
  };

  const loadLogins = async () => {
    try {
      const d = await portalCall(portalBase() + '/logins');
      st.logins = Array.isArray(d) ? d : ((d && d.logins) || []);
      st.loginsError = null;
    } catch (e) { st.loginsError = e.message; st.logins = []; }
    try {
      const c = await portalCall(portalBase() + '/clients');
      st.portalClients = Array.isArray(c) ? c : ((c && c.clients) || []);
    } catch (e) { st.portalClients = []; }
    st.loginsLoaded = true;
  };

  const canManage = () => (ROLE_RANK[st.role] || 0) >= 2;
  const isOwner = () => st.role === 'owner';

  const openTab = (id) => {
    st.tab = id;
    const t = AGENCY_TABS.filter(x => x.id === id)[0];
    if (t) S.view = t.view;
    renderApp();
  };

  if (!st.loaded) { st.loaded = true; load(); }
  // Open a tab's data the first time that tab is shown (the nav entries and the tab bar both land here).
  if (st.loaded && !st.portalOff && st.status && st.status.on_agency_plan) {
    if (st.tab === 'team' && !st.teamLoaded) { st.teamLoaded = true; loadTeam().then(() => renderApp()); }
    if (st.tab === 'domains' && !st.domainsLoaded) { st.domainsLoaded = true; loadDomains().then(() => renderApp()); }
    if (st.tab === 'logins' && !st.loginsLoaded) { st.loginsLoaded = true; loadLogins().then(() => renderApp()); }
  }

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

  // ── agency portal actions: team, domains, client logins ──────────────────────────────────────
  const inviteMember = async () => {
    const email = String(st.memberForm.email || '').trim().toLowerCase();
    if (!email) { st.teamError = 'Enter the email address to invite.'; renderApp(); return; }
    st.teamBusy = 'invite'; st.teamError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/team/' + encodeURIComponent(email), 'PUT', { name: String(st.memberForm.name || '').trim(), role: st.memberForm.role || 'manager' });
      st.notice = 'Invited ' + email + ' to the agency team as ' + (ROLE_LABEL[st.memberForm.role] || st.memberForm.role) + '.';
      st.memberForm = Object.assign({}, EMPTY_MEMBER);
      await loadTeam();
    } catch (e) { st.teamError = e.message; }
    st.teamBusy = null; renderApp();
  };

  const setMemberRole = async (m, role) => {
    if (role === m.role) return;
    st.teamBusy = 'role-' + m.email; st.teamError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/team/' + encodeURIComponent(m.email), 'PUT', { name: m.name || '', role: role });
      st.notice = m.email + ' is now ' + (ROLE_LABEL[role] || role) + ' on the agency team.';
      await loadTeam();
    } catch (e) { st.teamError = e.message; }
    st.teamBusy = null; renderApp();
  };

  const removeMember = async (m) => {
    st.teamBusy = 'del-' + m.email; st.teamError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/team/' + encodeURIComponent(m.email), 'DELETE');
      st.notice = 'Removed ' + m.email + ' from the agency team.';
      await loadTeam();
    } catch (e) { st.teamError = e.message; }
    st.teamBusy = null; renderApp();
  };

  const addDomain = async () => {
    const host = String(st.domainForm.host || '').trim().toLowerCase();
    if (!host) { st.domainsError = 'Enter the domain or subdomain to add.'; renderApp(); return; }
    st.domainBusy = 'add'; st.domainsError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/domains', 'POST', { host: host });
      st.notice = 'Added ' + host + '. Create the DNS records shown for it, then press Check DNS now.';
      st.domainForm = Object.assign({}, EMPTY_DOMAIN);
      await loadDomains();
    } catch (e) { st.domainsError = e.message; }
    st.domainBusy = null; renderApp();
  };

  const checkDomain = async (d) => {
    const host = d.domain && d.domain.host ? d.domain.host : (d.host || '');
    st.domainBusy = 'check-' + host; st.domainsError = null; st.notice = null; renderApp();
    try {
      const r = await portalCall(portalBase() + '/domains/' + encodeURIComponent(host) + '/check', 'POST');
      const ok = r && r.domain && r.domain.status === 'verified';
      st.notice = host + (ok ? ': DNS verified — the client portal answers on this domain.' : ': still pending — the DNS record has not been found yet.');
      await loadDomains();
    } catch (e) { st.domainsError = e.message; }
    st.domainBusy = null; renderApp();
  };

  const removeDomain = async (host) => {
    st.domainBusy = 'del-' + host; st.domainsError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/domains/' + encodeURIComponent(host), 'DELETE');
      st.notice = 'Removed ' + host + ' from the agency domains.';
      await loadDomains();
    } catch (e) { st.domainsError = e.message; }
    st.domainBusy = null; renderApp();
  };

  const addExtraDomain = async () => {
    st.domainBusy = 'extra'; st.domainsError = null; st.notice = null; renderApp();
    try {
      const r = await API.post('/agency/domains/extra-domain', {});
      st.notice = 'Extra domain added to this period as a DRAFT invoice line ($' + ((r && r.price_cents ? r.price_cents : 1000) / 100).toFixed(0) + '/mo) — no card is charged.';
      await loadDomains();
    } catch (e) { st.domainsError = e.message; }
    st.domainBusy = null; renderApp();
  };

  const createLogin = async () => {
    const f = st.loginForm;
    if (!f.tenant_id) { st.loginsError = 'Choose the client this login is for.'; renderApp(); return; }
    if (!String(f.email || '').trim()) { st.loginsError = 'Enter the email address the client signs in with.'; renderApp(); return; }
    st.loginBusy = 'new'; st.loginsError = null; st.notice = null; renderApp();
    try {
      const u = await portalCall(portalBase() + '/logins', 'POST', { tenant_id: f.tenant_id, email: String(f.email).trim(), name: String(f.name || '').trim(), monthly_report: !!f.monthly_report });
      st.notice = 'Created the login for ' + ((u && u.email) || f.email) + '. The client signs in with a one-time link sent to that address.';
      st.loginForm = Object.assign({}, EMPTY_LOGIN, { tenant_id: f.tenant_id });
      await loadLogins();
    } catch (e) { st.loginsError = e.message; }
    st.loginBusy = null; renderApp();
  };

  const patchLogin = async (u, patch, what) => {
    st.loginBusy = 'upd-' + u.id; st.loginsError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/logins/' + encodeURIComponent(u.id), 'PUT', patch);
      st.notice = what + ' ' + u.email + '.';
      await loadLogins();
    } catch (e) { st.loginsError = e.message; }
    st.loginBusy = null; renderApp();
  };

  const removeLogin = async (u) => {
    st.loginBusy = 'del-' + u.id; st.loginsError = null; st.notice = null; renderApp();
    try {
      await portalCall(portalBase() + '/logins/' + encodeURIComponent(u.id), 'DELETE');
      st.notice = 'Removed the login for ' + u.email + '.';
      await loadLogins();
    } catch (e) { st.loginsError = e.message; }
    st.loginBusy = null; renderApp();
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
    ${AGENCY_TABS.map(t =>
      html`<button type="button" class="btn btn-sm ${st.tab === t.id ? '' : 'btn-outline'}" data-agency-tab=${t.id} onClick=${() => openTab(t.id)}>${t.label}</button>`)}
  </div>`;

  const head = html`<div class="flex items-center justify-between mb-4" style="flex-wrap:wrap;gap:8px">
      <div>
        <h2 class="text-xl font-bold">Agency</h2>
        <p class="text-sm text-gray-500">${lim.plan_name ? html`<strong>${lim.plan_name}</strong> · ` : null}${lim.max_client_accounts !== null && lim.max_client_accounts !== undefined
          ? html`<span data-agency-limits="clients">${lim.clients_used || st.clients.length} of ${lim.max_client_accounts} client accounts</span> · <span data-agency-limits="domains">${lim.max_domains} domain${lim.max_domains === 1 ? '' : 's'}</span> · <span data-agency-limits="credits">${lim.included_credits || 0} credits a month</span>`
          : html`<span class="text-xs">No Agency plan seated on this workspace yet.</span>`}
          ${lim.override_active ? html` <span class="badge badge-yellow" data-agency-limits="override">override on</span>` : null}
          ${st.role ? html` · <span class="badge badge-blue" data-agency-limits="role">your role: ${ROLE_LABEL[st.role] || st.role}</span>` : null}</p>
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
    <p class="text-xs text-gray-500 mb-3" data-agency-settings="hint">Team members, custom domains and client logins each have their own tab:
      <button type="button" class="btn btn-sm btn-outline" data-agency-settings="to-team" onClick=${() => openTab('team')}>Team members</button>
      <button type="button" class="btn btn-sm btn-outline" data-agency-settings="to-domains" onClick=${() => openTab('domains')}>Domains</button>
      <button type="button" class="btn btn-sm btn-outline" data-agency-settings="to-logins" onClick=${() => openTab('logins')}>Client logins</button></p>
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

  // ── team members, domains and client logins: the three agency portal screens ─────────────────
  const portalOffCard = (what) => html`<div class="card" data-agency-portal="off" style="border-left:4px solid #d97706">
      <h3 class="font-semibold">${what} is not available yet</h3>
      <p class="text-sm text-gray-600 mt-1">${st.portalError || 'The agency portal modules are switched off for this installation.'}</p>
    </div>`;

  const planOffCard = () => html`<div class="card" data-agency-portal="no-plan" style="border-left:4px solid #d97706">
      <p class="text-sm text-gray-700">This workspace is not on an Agency plan yet, so the team, domain and client-login tools are switched off until a plan is seated.</p>
    </div>`;

  const teamTab = html`<div data-agency-team="screen">
    ${st.portalOff ? portalOffCard('The agency team screen') : (st.status && !st.status.on_agency_plan ? planOffCard() : html`
    <div class="card">
      <h3 class="font-semibold mb-1">Team members</h3>
      <p class="text-sm text-gray-500 mb-3">People who can sign in to this agency's console. Your role: <span class="badge badge-blue" data-agency-team="my-role">${ROLE_LABEL[st.role] || st.role || 'unknown'}</span>.
        ${isOwner() ? ' As the owner you can invite people, set their role and remove them.' : ' Only the agency owner can invite people, change a role or remove someone.'}</p>
      ${st.teamError && html`<p class="text-sm text-red-700" data-agency-team="error">${st.teamError}</p>`}
      ${isOwner() ? html`<div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(180px,1fr))">
        <label class="block"><span class="text-sm font-medium">Email</span>
          <input class="input mt-1" type="email" data-agency-team-field="email" placeholder="name@youragency.com" value=${st.memberForm.email || ''} onInput=${e => { st.memberForm.email = e.target.value; }} /></label>
        <label class="block"><span class="text-sm font-medium">Name (optional)</span>
          <input class="input mt-1" data-agency-team-field="name" value=${st.memberForm.name || ''} onInput=${e => { st.memberForm.name = e.target.value; }} /></label>
        <label class="block"><span class="text-sm font-medium">Role</span>
          <select class="input mt-1" data-agency-team-field="role" value=${st.memberForm.role} onChange=${e => { st.memberForm.role = e.target.value; }}>
            ${['manager', 'read_only', 'owner'].map(r => html`<option value=${r} selected=${r === st.memberForm.role}>${ROLE_LABEL[r]}</option>`)}
          </select></label>
      </div>
      <div class="mt-3"><button type="button" class="btn" data-agency-team="invite" disabled=${st.teamBusy === 'invite'} onClick=${inviteMember}>${st.teamBusy === 'invite' ? 'Sending…' : 'Invite to the agency team'}</button></div>`
        : html`<p class="text-xs text-gray-500" data-agency-team="locked">Inviting, changing a role and removing a team member are the agency owner's controls.</p>`}
    </div>
    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Email</th><th>Name</th><th>Role</th><th>Added</th><th></th></tr></thead>
        <tbody>
          ${st.teamOwner && !(st.team || []).some(m => String(m.email || '').toLowerCase() === String(st.teamOwner).toLowerCase()) ? html`<tr data-agency-team-row=${st.teamOwner}>
            <td><strong>${st.teamOwner}</strong></td><td>—</td>
            <td><span class="badge badge-blue">Owner</span> <span class="text-xs text-gray-500">agency owner</span></td><td>—</td><td></td></tr>` : null}
          ${(st.team || []).length === 0 && !st.teamOwner
            ? html`<tr><td colspan="5" class="text-sm text-gray-400" data-agency-team="empty">No team members yet.</td></tr>`
            : (st.team || []).map(m => {
              const isAgencyOwner = !!st.teamOwner && String(m.email || '').toLowerCase() === String(st.teamOwner).toLowerCase();
              return html`<tr data-agency-team-row=${m.email}>
                <td><strong>${m.email}</strong>${isAgencyOwner ? html` <span class="text-xs text-gray-500">· agency owner</span>` : null}</td>
                <td>${m.name || '—'}</td>
                <td>${isOwner() && !isAgencyOwner
                  ? html`<select class="input" style="width:auto;display:inline-block" data-agency-team-role=${m.email} value=${m.role} onChange=${e => setMemberRole(m, e.target.value)} disabled=${st.teamBusy === 'role-' + m.email}>
                      ${['owner', 'manager', 'read_only'].map(r => html`<option value=${r} selected=${r === m.role}>${ROLE_LABEL[r]}</option>`)}
                    </select>`
                  : html`<span class="badge ${m.role === 'owner' ? 'badge-blue' : (m.role === 'read_only' ? '' : 'badge-yellow')}">${ROLE_LABEL[m.role] || m.role}</span>`}</td>
                <td class="text-xs">${m.added_at || ''}</td>
                <td style="white-space:nowrap">${isOwner() && !isAgencyOwner ? html`<button type="button" class="btn btn-sm btn-red" data-agency-team-del=${m.email} disabled=${st.teamBusy === 'del-' + m.email} onClick=${() => removeMember(m)}>Remove</button>` : null}</td>
              </tr>`;
            })}
        </tbody>
      </table>
    </div>`)}
  </div>`;

  const domainCard = (d) => {
    const dom = d.domain || {};
    const records = d.records || [];
    const host = dom.host || d.host || '';
    const verified = dom.status === 'verified';
    return html`<div class="card" data-agency-domain=${host}>
      <div class="flex items-center justify-between" style="flex-wrap:wrap;gap:8px">
        <div>
          <strong>${host}</strong>
          <span class="badge ${verified ? 'badge-blue' : 'badge-yellow'} ml-1" data-agency-domain-status=${host}>${verified ? 'verified' : 'pending DNS'}</span>
          ${dom.points_here ? html`<span class="text-xs text-gray-500 ml-1" data-agency-domain-dns=${host}>CNAME points here</span>` : null}
          ${dom.checked_at ? html`<div class="text-xs text-gray-500">Last checked ${dom.checked_at}</div>` : null}
          ${dom.verified_at ? html`<div class="text-xs text-gray-500">Verified ${dom.verified_at}</div>` : null}
          ${dom.last_error ? html`<div class="text-xs text-red-700">${dom.last_error}</div>` : null}
        </div>
        <div style="white-space:nowrap">
          ${canManage() ? html`<button type="button" class="btn btn-sm btn-outline" data-agency-domain-check=${host} disabled=${st.domainBusy === 'check-' + host} onClick=${() => checkDomain(d)}>${st.domainBusy === 'check-' + host ? 'Checking…' : 'Check DNS now'}</button>
            <button type="button" class="btn btn-sm btn-red" data-agency-domain-del=${host} disabled=${st.domainBusy === 'del-' + host} onClick=${() => removeDomain(host)}>Remove</button>` : null}
        </div>
      </div>
      ${records.length ? html`<p class="text-xs text-gray-500 mt-3">Add these records at your DNS provider, then press Check DNS now:</p>
        <table class="table" data-agency-domain-records=${host}>
          <thead><tr><th>Type</th><th>Name</th><th>Value</th><th>Why</th></tr></thead>
          <tbody>${records.map(r => html`<tr><td><code>${r.record_type}</code></td><td><code>${r.name}</code></td><td style="word-break:break-all"><code>${r.value}</code></td><td class="text-xs text-gray-500">${r.why || ''}</td></tr>`)}</tbody>
        </table>` : html`<p class="text-xs text-gray-500 mt-2">No DNS records to show yet — press Check DNS now to refresh them.</p>`}
    </div>`;
  };

  const domainsTab = html`<div data-agency-domains="screen">
    ${st.portalOff ? portalOffCard('The agency domains screen') : (st.status && !st.status.on_agency_plan ? planOffCard() : html`
    <div class="card">
      <h3 class="font-semibold mb-1">Domains</h3>
      <p class="text-sm text-gray-500 mb-3">The domains your client portal answers on. Add a domain, create the DNS records shown and press Check DNS now.
        Your plan includes ${st.domExtra ? st.domExtra.included_domains : (st.status && st.status.limits ? st.status.limits.max_domains : 0)} domain(s)${st.domExtra && st.domExtra.extra_domains_this_period ? html` plus ${st.domExtra.extra_domains_this_period} extra-domain add-on(s) this period` : null}.
        Your role: <span class="badge badge-blue" data-agency-domains="my-role">${ROLE_LABEL[st.role] || st.role || 'unknown'}</span>.</p>
      ${st.domainsError && html`<p class="text-sm text-red-700" data-agency-domains="error">${st.domainsError}</p>`}
      ${canManage() ? html`<div class="flex gap-2" style="flex-wrap:wrap;align-items:end">
        <label class="block" style="flex:1;min-width:220px"><span class="text-sm font-medium">Domain or subdomain</span>
          <input class="input mt-1" data-agency-domain-field="host" placeholder="portal.youragency.com" value=${st.domainForm.host || ''} onInput=${e => { st.domainForm.host = e.target.value; }} /></label>
        <button type="button" class="btn" data-agency-domain="add" disabled=${st.domainBusy === 'add'} onClick=${addDomain}>${st.domainBusy === 'add' ? 'Adding…' : 'Add domain'}</button>
      </div>` : html`<p class="text-xs text-gray-500" data-agency-domains="locked">Only a manager or the owner can add, check or remove a domain.</p>`}
    </div>
    ${(st.domains || []).length === 0
      ? html`<div class="card"><p class="text-sm text-gray-400" data-agency-domains="empty">No domains added yet.</p></div>`
      : (st.domains || []).map(domainCard)}
    <div class="card" data-agency-domains="extra">
      <h3 class="font-semibold mb-1">Extra domain — $10/month (draft)</h3>
      <p class="text-sm text-gray-600">An extra domain costs <strong>$10/month</strong> each, recorded on this agency's bill as a <strong>DRAFT invoice line</strong>. No card is charged and no payment processor object is created.</p>
      ${st.domExtra ? html`<p class="text-sm text-gray-600 mt-1" data-agency-domains="extra-summary">Included: ${st.domExtra.included_domains} · Extra this period: ${st.domExtra.extra_domains_this_period} · Allowed now: ${st.domExtra.allowed_domains} · Period ${st.domExtra.period}</p>` : null}
      ${st.domExtra && st.domExtra.extra_domain_addon ? html`<p class="text-xs text-gray-500">${st.domExtra.extra_domain_addon.note}</p>` : null}
      ${canManage() ? html`<div class="mt-2"><button type="button" class="btn btn-sm btn-outline" data-agency-domains="extra-add" disabled=${st.domainBusy === 'extra'} onClick=${addExtraDomain}>${st.domainBusy === 'extra' ? 'Adding…' : 'Add an extra domain ($10/mo draft)'}</button></div>` : null}
      ${st.domExtra && (st.domExtra.extra_domain_charges || []).length > 0 ? html`<table class="table mt-3" data-agency-domains="extra-charges">
        <thead><tr><th>Period</th><th>Add-on</th><th>Quantity</th><th>Price</th><th>Status</th></tr></thead>
        <tbody>${st.domExtra.extra_domain_charges.map(c => html`<tr data-agency-extra-charge=${c.period}><td>${c.period}</td><td>${c.addon_slug}</td><td>${c.quantity}</td><td>$${(c.price_cents / 100).toFixed(0)}/mo</td><td><span class="badge badge-yellow">${c.status}</span></td></tr>`)}</tbody>
      </table>` : null}
    </div>`)}
  </div>`;

  const clientName = (tid) => {
    const c = (st.portalClients || []).filter(x => String(x.tenant_id) === String(tid))[0];
    return c ? c.business_name : tid;
  };

  const loginsTab = html`<div data-agency-logins="screen">
    ${st.portalOff ? portalOffCard('The client logins screen') : (st.status && !st.status.on_agency_plan ? planOffCard() : html`
    <div class="card">
      <h3 class="font-semibold mb-1">Client logins</h3>
      <p class="text-sm text-gray-500 mb-3">Analytics-only logins for your clients on your portal domain. They sign in with a one-time link emailed to the address below — no password is stored. Reset access re-enables a disabled login so the client can sign in again.
        Your role: <span class="badge badge-blue" data-agency-logins="my-role">${ROLE_LABEL[st.role] || st.role || 'unknown'}</span>.</p>
      ${st.loginsError && html`<p class="text-sm text-red-700" data-agency-logins="error">${st.loginsError}</p>`}
      ${canManage() ? html`<div class="grid gap-3" style="grid-template-columns:repeat(auto-fit,minmax(180px,1fr))">
        <label class="block"><span class="text-sm font-medium">Client</span>
          <select class="input mt-1" data-agency-login-field="tenant_id" value=${st.loginForm.tenant_id} onChange=${e => { st.loginForm.tenant_id = e.target.value; }}>
            <option value="">— choose a client —</option>
            ${(st.portalClients || []).map(c => html`<option value=${c.tenant_id} selected=${c.tenant_id === st.loginForm.tenant_id}>${c.business_name}</option>`)}
          </select></label>
        <label class="block"><span class="text-sm font-medium">Email</span>
          <input class="input mt-1" type="email" data-agency-login-field="email" placeholder="owner@theirbusiness.com" value=${st.loginForm.email || ''} onInput=${e => { st.loginForm.email = e.target.value; }} /></label>
        <label class="block"><span class="text-sm font-medium">Name (optional)</span>
          <input class="input mt-1" data-agency-login-field="name" value=${st.loginForm.name || ''} onInput=${e => { st.loginForm.name = e.target.value; }} /></label>
        <label class="block"><span class="text-sm font-medium">Monthly report</span>
          <select class="input mt-1" data-agency-login-field="monthly_report" value=${st.loginForm.monthly_report ? 'on' : 'off'} onChange=${e => { st.loginForm.monthly_report = e.target.value === 'on'; }}>
            <option value="on" selected=${!!st.loginForm.monthly_report}>Email the monthly report</option>
            <option value="off" selected=${!st.loginForm.monthly_report}>No monthly report</option>
          </select></label>
      </div>
      <div class="mt-3"><button type="button" class="btn" data-agency-login="create" disabled=${st.loginBusy === 'new'} onClick=${createLogin}>${st.loginBusy === 'new' ? 'Creating…' : 'Create client login'}</button></div>`
        : html`<p class="text-xs text-gray-500" data-agency-logins="locked">Only a manager or the owner can create, reset or remove a client login.</p>`}
    </div>
    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Client</th><th>Email</th><th>Name</th><th>Monthly report</th><th>Status</th><th>Last report</th><th></th></tr></thead>
        <tbody>
          ${(st.logins || []).length === 0
            ? html`<tr><td colspan="7" class="text-sm text-gray-400" data-agency-logins="empty">No client logins yet.</td></tr>`
            : (st.logins || []).map(u => html`<tr data-agency-login-row=${u.email}>
                <td>${clientName(u.tenant_id)}</td>
                <td><strong>${u.email}</strong></td>
                <td>${u.name || '—'}</td>
                <td><span class="badge ${u.monthly_report ? 'badge-blue' : ''}" data-agency-login-monthly=${u.email}>${u.monthly_report ? 'on' : 'off'}</span>
                  ${canManage() ? html`<button type="button" class="btn btn-sm btn-outline ml-1" data-agency-login-monthly-toggle=${u.email} disabled=${st.loginBusy === 'upd-' + u.id} onClick=${() => patchLogin(u, { monthly_report: !u.monthly_report }, u.monthly_report ? 'Monthly report turned off for' : 'Monthly report turned on for')}>${u.monthly_report ? 'Turn off' : 'Turn on'}</button>` : null}</td>
                <td><span class="badge ${u.disabled ? 'badge-yellow' : 'badge-blue'}" data-agency-login-status=${u.email}>${u.disabled ? 'disabled' : 'active'}</span></td>
                <td class="text-xs">${u.last_report || '—'}</td>
                <td style="white-space:nowrap">
                  ${canManage() ? html`${u.disabled
                      ? html`<button type="button" class="btn btn-sm" data-agency-login-reset=${u.email} disabled=${st.loginBusy === 'upd-' + u.id} onClick=${() => patchLogin(u, { disabled: false }, 'Access reset (re-enabled) for')}>Reset access</button>`
                      : html`<button type="button" class="btn btn-sm btn-outline" data-agency-login-disable=${u.email} disabled=${st.loginBusy === 'upd-' + u.id} onClick=${() => patchLogin(u, { disabled: true }, 'Access disabled for')}>Disable</button>`}
                    <button type="button" class="btn btn-sm btn-red" data-agency-login-del=${u.email} disabled=${st.loginBusy === 'del-' + u.id} onClick=${() => removeLogin(u)}>Remove</button>` : null}
                </td>
              </tr>`)}
        </tbody>
      </table>
    </div>`)}
  </div>`;

  return html`<div data-agency="screen">
    ${head}
    ${tabBar}
    ${messages}
    ${st.tab === 'team' ? teamTab : (st.tab === 'domains' ? domainsTab : (st.tab === 'logins' ? loginsTab : (st.tab === 'settings' ? settingsTab : (st.tab === 'credits' ? creditsTab : clientsTab))))}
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
