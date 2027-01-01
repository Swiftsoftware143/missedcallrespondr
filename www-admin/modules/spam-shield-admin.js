// spam-shield-admin.js — operator screen: Spam Shield state per tenant + the release switch.
// Routes: GET /api/v1/admin/spam-shield, PUT /api/v1/admin/spam-shield/:tenant_id
// (handlers/spam_shield_admin.rs). The owner picks Off / Watch / On on their own screen.
import { html, API, viewState, renderApp } from './core.js';

const MODES = [['off', 'Off'], ['observe', 'Watch'], ['live', 'On']];
const MODE_TEXT = {
  off: 'Calls work as they always have.',
  observe: 'Watch: rings as usual, notes what it would have done, sends nothing.',
  live: 'On: unknown callers talk to the assistant first; known callers ring straight through.'
};

const SpamShieldAdmin = () => {
  const st = viewState('spam_shield_admin', { loaded: false, rows: [], err: null, notice: null, busy: null });

  const load = async () => {
    try {
      const d = await API.get('/admin/spam-shield');
      st.rows = Array.isArray(d.tenants) ? d.tenants : [];
      st.err = null;
    } catch (e) { st.err = (e && e.message) || 'request failed'; }
    st.loaded = true;
    renderApp();
  };
  if (!st.loaded) { st.loaded = true; load(); }

  const act = async (row, body, done) => {
    st.busy = row.tenant_id; st.err = null; st.notice = null; renderApp();
    try {
      await API.put('/admin/spam-shield/' + row.tenant_id, body);
      st.busy = null;
      st.notice = done;
      await load();
    } catch (e) {
      st.busy = null;
      st.err = (e && e.message) || 'request failed';
      renderApp();
    }
  };

  const badge = (m) => m === 'live' ? 'badge-green' : m === 'observe' ? 'badge-yellow' : 'badge-gray';

  return html`<div>
    <div class="mb-4"><h2 class="text-xl font-bold">Spam Shield</h2>
      <p class="text-sm text-gray-500">Call screening per account. Release an account here, then its owner picks Off / Watch / On on their own Spam Shield screen. Watch only records; On answers unknown callers with the assistant first and needs the app-wide sending switch on.</p></div>
    ${st.err && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700">${st.err}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p class="text-sm text-gray-700">${st.notice}</p></div>`}
    <div class="card p-0 overflow-hidden">
      <table class="table"><thead><tr><th>Workspace</th><th>Released</th><th>Mode</th><th>Calls</th><th></th></tr></thead>
        <tbody>${st.rows.map(r => html`<tr>
          <td class="font-medium">${r.tenant_name}</td>
          <td>${r.operator_released ? html`<span class="badge badge-green">released</span>` : html`<span class="badge badge-gray">not released</span>`}</td>
          <td>
            <div class="flex gap-1 flex-wrap">
              ${MODES.map(([m, label]) => html`<button class="btn btn-sm ${r.mode === m ? '' : 'btn-outline'}" aria-pressed=${r.mode === m}
                disabled=${st.busy === r.tenant_id || (!r.operator_released && m !== 'off')}
                title=${MODE_TEXT[m]}
                onClick=${() => act(r, { mode: m }, `Mode set to ${label} for ${r.tenant_name}.`)}>${label}</button>`)}
            </div>
          </td>
          <td class="text-sm text-gray-500">${r.calls} total · ${r.observed} watched</td>
          <td>${r.operator_released
            ? html`<button class="btn btn-sm btn-outline" disabled=${st.busy === r.tenant_id}
                onClick=${() => act(r, { operator_released: false, mode: 'off' }, `Released ${r.tenant_name} — Spam Shield is off again.`)}>Unrelease</button>`
            : html`<button class="btn btn-sm" disabled=${st.busy === r.tenant_id}
                onClick=${() => act(r, { operator_released: true }, `Released ${r.tenant_name} — its owner can pick Watch or On now.`)}>Release</button>`}</td>
        </tr>`)}
        ${st.rows.length === 0 && !st.err && html`<tr><td colspan="5" class="text-center text-gray-400 py-8">Loading…</td></tr>`}
      </tbody></table>
    </div>
    <p class="text-xs text-gray-500 mt-2">The server switch is <code>SPAM_SHIELD_ENABLED</code> in <code>/etc/swift/env/missedcall.env</code>; contact lookup is <code>SPAM_SHIELD_CONTACT_LOOKUP_URL</code>. On is refused while the app-wide sending switch (<code>RESPONDR_USE_ENABLED</code>) is off.</p>
  </div>`;
};

export { SpamShieldAdmin };
