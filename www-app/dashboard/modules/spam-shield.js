// spam-shield.js — Spam Shield owner screen (call screening add-on, 2026-12-31).
// One view id "spam-shield" with three tabs inside: Calls, Report, Settings.
// Wires to /api/v1/spam-shield/{settings,calls,calls/:id/feedback,numbers,numbers/:id,report}
// (crates/respondr-spam-shield/src/api.rs). Ships OFF: mode "off" until the account is released.
import { html, API, viewState, renderApp } from './core.js';

const OUT = {
  connected: ['Connected to you', 'good'], known_passed: ['Known caller, rang you', 'good'],
  message_taken: ['Message taken', 'good'], spam_ended: ['Likely spam, ended', 'bad'],
  silent_dropped: ['Never spoke, ended', 'bad'], refused: ['On your blocklist', 'bad'],
  silent_texted: ['Never spoke, sent a text', 'maybe'], abandoned: ['Hung up early, sent a text', 'maybe'],
  failed_over: ['Rang you directly', 'maybe'], observed: ['Watched only', 'maybe'],
  cap_reached: ['Not screened, minute limit reached', 'maybe'], shield_unavailable: ['Not screened', 'maybe']
};
const TABS = [['calls', 'Calls'], ['report', 'Report'], ['settings', 'Settings']];
const MODES = {
  off: 'Calls work the way they always have.',
  observe: 'Watch only. Your phone rings as usual, and we note what we would have done.',
  live: 'On. New callers talk to the assistant first. Known callers ring straight through.'
};
const STRICT = {
  gentle: 'When we are not sure, your phone rings.',
  standard: 'When we are not sure, we take a message and text the caller.',
  strict: 'More questions for unknown numbers. When we are not sure, we take a message.'
};
const nice = (n) => n ? String(n).replace(/^\+1(\d{3})(\d{3})(\d{4})$/, '($1) $2-$3') : 'Number withheld';
const when = (t) => { const d = new Date(t); return isNaN(d) ? '' : d.toLocaleString([], { weekday: 'short', hour: 'numeric', minute: '2-digit' }); };
const words = (v) => String(v || '').split(',').map(x => x.trim()).filter(Boolean);
const tagOf = (k) => k === 'good' ? 'badge-green' : k === 'bad' ? 'badge-red' : 'badge-yellow';

const SpamShield = () => {
  const st = viewState('spamshield', {
    loaded: false, tab: 'calls', settings: null, minutes_used: 0, greeting_preview: '', can_edit: false,
    calls: null, report: null, numbers: null, error: null, notice: null, busy: false,
    g: '', e: '', t: '', num: '', lab: ''
  });

  const loadTab = async (tab) => {
    try {
      if (tab === 'calls') st.calls = (await API.get('/spam-shield/calls')).calls || [];
      if (tab === 'report') st.report = await API.get('/spam-shield/report');
      if (tab === 'settings') st.numbers = (await API.get('/spam-shield/numbers')).numbers || [];
    } catch (e) { st.error = 'Could not load this tab: ' + (e.message || e); }
    renderApp();
  };

  const load = async () => {
    try {
      const d = await API.get('/spam-shield/settings');
      st.settings = d.settings; st.minutes_used = d.minutes_used || 0;
      st.greeting_preview = d.greeting_preview || ''; st.can_edit = !!d.can_edit;
      st.g = (d.settings && d.settings.greeting) || '';
      st.e = ((d.settings && d.settings.emergency_words) || []).join(', ');
      st.t = ((d.settings && d.settings.trusted_words) || []).join(', ');
      st.error = null;
    } catch (e) { st.error = 'Could not load Spam Shield: ' + (e.message || e); }
    st.loaded = true; st.calls = null; st.report = null; st.numbers = null;
    renderApp();
    loadTab(st.tab);
  };
  if (!st.loaded) { st.loaded = true; load(); }

  const act = async (fn, done) => {
    if (st.busy) return;
    st.busy = true; st.error = null; st.notice = null; renderApp();
    try { await fn(); st.busy = false; await load(); st.notice = done; renderApp(); }
    catch (e) { st.busy = false; st.error = e.message || String(e); renderApp(); }
  };

  const pick = (k, opts, edit) => html`<div class="flex gap-2 flex-wrap">${opts.map(([v, l]) =>
    html`<button class=${'btn btn-sm ' + (st.settings[k] === v ? '' : 'btn-outline')} aria-pressed=${st.settings[k] === v} disabled=${!edit}
      onClick=${() => act(() => API.put('/spam-shield/settings', { [k]: v }), 'Changes saved')}>${l}</button>`)}</div>`;

  const callsView = () => {
    const list = st.calls || [];
    return html`<div>
      <p class="text-sm text-gray-500 mb-3">Tap Spam or Real after a call. Real callers ring straight through next time.</p>
      ${!list.length
        ? html`<p class="text-sm text-gray-500">No calls yet. They will show up here as they come in.</p>`
        : list.map(c => {
          const o = OUT[c.outcome] || ['In progress', 'maybe'];
          return html`<div class="card" key=${c.id}>
            <div class="flex justify-between items-baseline gap-3">
              <strong>${c.caller_name || nice(c.caller_number)}</strong>
              <span class="text-xs text-gray-500">${when(c.started_at)}</span>
            </div>
            ${c.caller_name ? html`<div class="text-xs text-gray-500">${nice(c.caller_number)}</div>` : null}
            <p class="text-sm mt-2">${c.reason || 'No details'}</p>
            <p class="mt-1"><span class=${'badge ' + tagOf(o[1])}>${o[0]}</span></p>
            ${st.can_edit ? html`<div class="flex gap-2 mt-3">
              <button class=${'btn btn-sm ' + (c.feedback === 'spam' ? '' : 'btn-outline')} aria-pressed=${c.feedback === 'spam'} disabled=${st.busy}
                onClick=${() => act(() => API.post('/spam-shield/calls/' + c.id + '/feedback', { verdict: 'spam' }), 'Marked as spam.')}>Spam</button>
              <button class=${'btn btn-sm ' + (c.feedback === 'real' ? '' : 'btn-outline')} aria-pressed=${c.feedback === 'real'} disabled=${st.busy}
                onClick=${() => act(() => API.post('/spam-shield/calls/' + c.id + '/feedback', { verdict: 'real' }), 'Marked as real. They will ring straight through.')}>Real</button>
            </div>` : null}
          </div>`;
        })}
    </div>`;
  };

  const reportView = () => {
    const r = st.report;
    if (!r) return html`<div class="card"><p class="text-sm text-gray-500">Loading…</p></div>`;
    const c = r.counts || {};
    const rows = [
      ['Likely spam screened out', c.spam_blocked],
      ['Known callers, rang you directly', c.known_passed],
      ['New callers connected to you', c.real_passed],
      ['Missed calls recovered by text', c.missed_recovered],
      ['Not sure, sent a text to be safe', c.unclear],
      ['Times you corrected us', c.owner_overrides],
      ['Screening minutes used', Math.ceil((c.screen_seconds || 0) / 60)]
    ];
    return html`<div>
      <div class="card">
        <h3 class="font-semibold mb-1">This month</h3>
        <p class="text-sm mb-3">${r.summary}</p>
        ${rows.map(([a, b]) => html`<div class="flex justify-between items-center gap-3 py-2" style="border-top:1px solid var(--border)">
          <span class="text-sm">${a}</span><strong>${b ?? 0}</strong></div>`)}
      </div>
      <p class="text-xs text-gray-500">Screening is a best effort. Some spam will still reach you, and you can correct any call under Calls.</p>
    </div>`;
  };

  const settingsView = () => {
    const s = st.settings;
    const edit = st.can_edit && !st.busy;
    return html`<div>
      <div class="card">
        <h3 class="font-semibold mb-1">Spam Shield</h3>
        ${s.operator_released
          ? html`<div>${pick('mode', [['off', 'Off'], ['observe', 'Watch'], ['live', 'On']], edit)}
              <p class="text-xs text-gray-500 mt-2">${MODES[s.mode] || ''}</p></div>`
          : html`<p class="text-sm">Spam Shield is not switched on for your account yet. Contact support to turn it on.</p>`}
        <h3 class="font-semibold mt-4 mb-1">How careful should we be?</h3>
        ${pick('strictness', [['gentle', 'Gentle'], ['standard', 'Standard'], ['strict', 'Strict']], edit)}
        <p class="text-xs text-gray-500 mt-2">${STRICT[s.strictness] || ''}</p>
        <p class="text-xs text-gray-500 mt-3">${st.minutes_used} of ${s.monthly_minute_cap} screening minutes used this month. If you reach the limit, calls ring you as they did before.</p>
      </div>
      <div class="card">
        <h3 class="font-semibold mb-2">Greeting and words</h3>
        <form onSubmit=${(e) => { e.preventDefault(); act(() => API.put('/spam-shield/settings', { greeting: st.g, emergency_words: words(st.e), trusted_words: words(st.t) }), 'Changes saved'); }}>
          <label class="text-sm font-medium block mb-1" for="ss-g">Greeting</label>
          <textarea id="ss-g" class="input" rows="2" maxlength="300" placeholder="Thanks for calling [your business]." value=${st.g} disabled=${!edit}
            onInput=${(e) => { st.g = e.target.value; }}></textarea>
          <p class="text-xs text-gray-500 mt-1">After this we always say that it is an automated assistant, that the call may be transcribed, and that saying "person" reaches you.</p>
          <label class="text-sm font-medium block mb-1" style="margin-top:12px" for="ss-e">Words that mean it's urgent</label>
          <input id="ss-e" class="input" value=${st.e} disabled=${!edit} onInput=${(e) => { st.e = e.target.value; }} />
          <p class="text-xs text-gray-500 mt-1">Common ones like gas leak and burst pipe are already covered.</p>
          <label class="text-sm font-medium block mb-1" style="margin-top:12px" for="ss-t">Words your customers use</label>
          <input id="ss-t" class="input" placeholder="solar, financing" value=${st.t} disabled=${!edit} onInput=${(e) => { st.t = e.target.value; }} />
          <p class="text-xs text-gray-500 mt-1">Helps us not mistake a customer for a sales call.</p>
          <button class="btn" style="margin-top:12px" disabled=${!edit}>Save changes</button>
        </form>
      </div>
      <div class="card">
        <h3 class="font-semibold mb-1">Your numbers</h3>
        <p class="text-xs text-gray-500 mb-3">Always let through: skips the assistant and rings you. Block: refused before it rings.</p>
        <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
          <input id="ss-num" class="input" inputmode="tel" placeholder="Phone number" value=${st.num} disabled=${!edit} onInput=${(e) => { st.num = e.target.value; }} />
          <input id="ss-lab" class="input" placeholder="Name (optional)" value=${st.lab} disabled=${!edit} onInput=${(e) => { st.lab = e.target.value; }} />
        </div>
        <div class="flex gap-2 mt-3">
          <button class="btn btn-sm" disabled=${!edit} onClick=${() => { const n = st.num, l = st.lab; st.num = ''; st.lab = ''; act(() => API.post('/spam-shield/numbers', { number: n, list: 'allow', label: l || null }), 'Number added'); }}>Always let through</button>
          <button class="btn btn-sm btn-red" disabled=${!edit} onClick=${() => { const n = st.num, l = st.lab; st.num = ''; st.lab = ''; act(() => API.post('/spam-shield/numbers', { number: n, list: 'block', label: l || null }), 'Number added'); }}>Block</button>
        </div>
        <div class="mt-3">
          ${(st.numbers || []).map(n => html`<div class="flex justify-between items-center gap-3 py-2" style="border-top:1px solid var(--border)" key=${n.id}>
            <div><strong>${n.label || nice(n.number)}</strong>
              <div class="text-xs text-gray-500">${n.label ? nice(n.number) + ', ' : ''}${n.list === 'allow' ? 'always let through' : 'blocked'}</div></div>
            ${st.can_edit ? html`<button class="btn btn-sm btn-outline" disabled=${st.busy} onClick=${() => { if (confirm('Remove ' + nice(n.number) + '?')) act(() => API.del('/spam-shield/numbers/' + n.id), 'Number removed'); }}>Remove</button>` : null}
          </div>`)}
          ${!(st.numbers || []).length ? html`<p class="text-sm text-gray-500">Nothing here yet.</p>` : null}
        </div>
      </div>
    </div>`;
  };

  const s = st.settings;
  const tabBar = html`<div class="flex gap-2 mb-4">${TABS.map(([k, l]) =>
    html`<button class=${'btn btn-sm ' + (st.tab === k ? '' : 'btn-outline')} aria-pressed=${st.tab === k}
      onClick=${() => { st.tab = k; st.error = null; st.notice = null; renderApp(); loadTab(k); }}>${l}</button>`)}</div>`;

  return html`<div>
    <div class="mb-4">
      <h2 class="text-xl font-bold">Spam Shield</h2>
      <p class="text-xs text-gray-500">Answer your phone again. Screens calls before they ring you — everything starts off.</p>
    </div>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p id="ss-error" class="text-sm text-red-700">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p id="ss-notice" class="text-sm text-gray-700">${st.notice}</p></div>`}
    ${!s ? html`<div class="card"><p class="text-sm text-gray-500">Loading…</p></div>` : html`<div>
      ${tabBar}
      ${st.tab === 'calls' ? callsView() : st.tab === 'report' ? reportView() : settingsView()}
    </div>`}
  </div>`;
};

export { SpamShield };
