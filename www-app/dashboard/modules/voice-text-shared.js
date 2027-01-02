// voice-text-shared.js — the shared scaffolding for the fifteen voice + texting console panels
// (kanban t_79a51143, David 2026-12-27).
//
// Every capability has its OWN module file beside this one (voice-text-<name>.js), its OWN view id,
// its OWN nav entry and its OWN endpoint under /api/v1/voice-text/<endpoint> — never one catch-all
// screen. This file only carries the pieces all fifteen share: the field formatting, the capability
// switch (PUT /api/v1/voice-text/features/:key, owner/admin only) and the optional one-action form.
//
// Nav entries are added by the shell ONLY when GET /api/v1/voice-text/features says the capability
// is on for this workspace (app-wide env switch AND its respondr_tenant_features row). Everything
// ships OFF, so an account that has not switched a capability on sees the shipped menu unchanged.
// The one exception is Campaign Analytics: no switch, always on, permanent nav entry (see below).

import { html, API, viewState, renderApp } from './core.js';

const fmt = (v) => {
  if (v === null || v === undefined) return '—';
  if (typeof v === 'boolean') return v ? 'yes' : 'no';
  if (typeof v === 'object') return JSON.stringify(v);
  return String(v);
};

/** The fifteen capabilities: their own view id, panel title, icon and menu section. */
export const VT_NAV = [
  { key: 'voice_receptionist', id: 'vtReceptionist', label: 'Voice Receptionist', icon: '🗣️', section: 'sec-workspace' },
  { key: 'outbound_caller', id: 'vtOutboundCaller', label: 'Outbound Caller', icon: '📞', section: 'sec-overview' },
  { key: 'call_recording', id: 'vtCallRecording', label: 'Call Recording', icon: '⏺️', section: 'sec-library' },
  { key: 'voicemail_drop', id: 'vtVoicemailDrops', label: 'Voicemail Drops', icon: '📩', section: 'sec-workspace' },
  { key: 'thread_booking', id: 'vtThreadBooking', label: 'Thread Booking', icon: '🗓️', section: 'sec-workspace' },
  { key: 'two_minute_alarm', id: 'vtTwoMinuteAlarm', label: 'Two-Minute Alarm', icon: '⏱️', section: 'sec-overview' },
  { key: 'lead_finder', id: 'vtLeadFinder', label: 'Lead Finder', icon: '🔎', section: 'sec-overview' },
  { key: 'hub_link', id: 'vtHubLink', label: 'Agent Hub Link', icon: '🔗', section: 'sec-workspace' },
  { key: 'tendlc_intake', id: 'vtTendlcIntake', label: '10DLC Intake', icon: '📋', section: 'sec-workspace' },
  { key: 'tendlc_gate', id: 'vtTendlcGate', label: '10DLC Gate', icon: '🚦', section: 'sec-workspace' },
  { key: 'quiet_hours', id: 'vtQuietHours', label: 'Quiet Hours', icon: '🌙', section: 'sec-workspace' },
  { key: 'consent_records', id: 'vtConsent', label: 'Consent Records', icon: '✅', section: 'sec-workspace' },
  { key: 'kill_switch', id: 'vtKillSwitch', label: 'Kill Switch', icon: '🛑', section: 'sec-workspace' },
  { key: 'pause_by_text', id: 'vtPauseByText', label: 'Pause by Text', icon: '⏸️', section: 'sec-workspace' },
  { key: 'leak_check', id: 'vtLeakCheck', label: 'Leak Check', icon: '💧', section: 'sec-workspace' },
  // Campaigns update (kanban t_5f549b34): same panel, one nav entry per switch so each appears
  // only when its own capability is on for this workspace.
  { key: 'campaign_templates', id: 'vtCampaigns', label: 'Campaign Templates', icon: '🧩', section: 'sec-workspace' },
  { key: 'campaign_flows', id: 'vtCampaignFlows', label: 'Campaign Builder', icon: '🛠️', section: 'sec-workspace' },
  { key: 'campaign_switching', id: 'vtCampaignSwitching', label: 'Number Schedule', icon: '🔀', section: 'sec-workspace' },
  { key: 'split_testing', id: 'vtSplitTesting', label: 'Split Tests', icon: '🧪', section: 'sec-workspace' }
];

// Campaign Analytics is deliberately NOT in VT_NAV and has NO switch (Duet 01MAX68W1V, David's
// Dec 28 rule: every analytics dashboard is always on and is the first screen after sign-in).
// Its nav entry is a permanent item at the top of index.html's sec-overview menu and its view id
// is `vtCampaignAnalytics`; it is never gated on GET /api/v1/voice-text/features.

/**
 * One capability panel. `def` = { key, endpoint, title, blurb, fields: [[dataKey, label]],
 * switchKey?, actions?: [{ label, button, method, path, fields: [{name, label, placeholder}], ok }],
 * downloads?: [{ label, button, path, filename, ok }] }.
 * `endpoint` and every action `path` / download `path` is the FULL path under /api/v1
 * ('/voice-text/<name>'), so the panel that owns a route names it as a path literal.
 */
export function vtPanel(def) {
  const Comp = () => {
    const st = viewState('vt_' + def.key, { data: null, loaded: false, error: null, msg: null, busy: false, form: {}, use: undefined });
    const load = async () => {
      st.error = null;
      // `def.endpoint` is the FULL path under /api/v1 (e.g. '/voice-text/hub-link'), so the module
      // that owns a panel names the route it calls as a path literal (ui-coverage watch, t_6c8ae42d).
      try { st.data = await API.get(def.endpoint); }
      catch (e) { st.error = e.message; st.data = null; }
      // USE vs AVAILABILITY (Duet 01MAY9WHXG): the capability stays on and settable; use stays off
      // until the owner turns sending on. Read the gate's answer once so the panel can say so.
      if (st.use === undefined) {
        try { const f = await API.get('/voice-text/features'); st.use = !!(f && f.use_enabled); } catch (e) {}
      }
      st.busy = false; st.loaded = true; renderApp();
    };
    if (!st.loaded) { st.loaded = true; load(); }
    const data = st.data || {};
    const on = !!data.on;
    const acts = def.actions || (def.action ? [def.action] : []);
    const flip = async () => {
      st.busy = true; st.msg = null; renderApp();
      try {
        const r = await API.put('/voice-text/features/' + (def.switchKey || def.key), { on: !on });
        st.msg = r.on ? 'Switched ON for this workspace.' : 'Switched OFF for this workspace.';
        st.loaded = false; await load();
      } catch (e) { st.busy = false; st.msg = 'Could not change the switch: ' + e.message; renderApp(); }
    };
    const run = async (a) => {
      if (!a) return;
      st.busy = true; st.msg = null; renderApp();
      try {
        const body = {};
        (a.fields || []).forEach(f => { const v = (st.form[f.name] || '').trim(); if (v) body[f.name] = v; });
        if (a.method === 'DELETE') await API.del(a.path);
        else if (a.method === 'PUT') await API.put(a.path, body);
        else await API.post(a.path, body);
        st.msg = a.ok || 'Saved.';
        if (a.clear !== false) st.form = {};
        st.loaded = false; await load();
      } catch (e) { st.busy = false; st.msg = 'Could not save: ' + e.message; renderApp(); }
    };
    // A GET that returns a FILE (the consent log's CSV export). The console's API client parses
    // every answer as JSON, so a download fetches it itself with the session bearer and hands the
    // bytes to the browser — the CSV route is reached by a real control, not just documented.
    const download = async (a) => {
      if (!a) return;
      st.busy = true; st.msg = null; renderApp();
      try {
        const r = await fetch(window.location.origin + '/api/v1' + a.path, { headers: { Authorization: 'Bearer ' + API.token } });
        if (!r.ok) {
          let m = 'Download failed (' + r.status + ')';
          try { const d = await r.json(); if (d && (d.error || d.message)) m = d.error || d.message; } catch (e) {}
          throw new Error(m);
        }
        const url = URL.createObjectURL(await r.blob());
        const link = document.createElement('a');
        link.href = url; link.download = a.filename || 'download.csv';
        document.body.appendChild(link); link.click(); link.remove();
        URL.revokeObjectURL(url);
        st.msg = a.ok || 'Downloaded.';
      } catch (e) { st.msg = 'Could not download: ' + e.message; }
      st.busy = false; renderApp();
    };
    const dl = def.downloads || [];
    return html`<div>
      <div class="flex items-center justify-between mb-4" style="flex-wrap:wrap;gap:8px">
        <h2 class="text-xl font-bold">${def.title}</h2>
        <div class="flex items-center gap-2">
          <span class="badge" id="vt-state-${def.key}">${on ? 'ON' : 'OFF'}</span>
          <button type="button" class="btn btn-sm btn-outline" id="vt-toggle-${def.key}" disabled=${st.busy} onClick=${flip}>${on ? 'Switch off' : 'Switch on'}</button>
          <button type="button" class="btn btn-sm btn-outline" id="vt-refresh-${def.key}" onClick=${() => { st.loaded = false; st.loaded = true; load(); }}>Refresh</button>
        </div>
      </div>
      <p class="text-sm text-gray-500 mb-4">${def.blurb}</p>
      ${st.use === false && html`<div class="card" id="vt-use-off-${def.key}" style="border-left:4px solid #d97706"><p class="text-sm">This feature is available and can be set up. Sending and campaigns are switched off until the owner turns them on (RESPONDR_USE_ENABLED).</p></div>`}
      ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700">${st.error}</p></div>`}
      ${st.msg && html`<div class="card" id="vt-msg-${def.key}"><p class="text-sm">${st.msg}</p></div>`}
      <div class="card" id="vt-panel-${def.key}">
        ${!st.data ? html`<p class="text-sm text-gray-500">Loading…</p>` : html`
          <table class="w-full text-sm"><tbody>
            ${def.fields.map(([k, label]) => html`<tr><td class="text-gray-500" style="width:40%">${label}</td><td>${fmt(data[k])}</td></tr>`)}
          </tbody></table>`}
      </div>
      ${acts.map(a => html`<div class="card" id="vt-action-${def.key}-${a.method}">
        <div class="text-sm font-medium mb-2">${a.label}</div>
        ${(a.fields || []).map(f => html`<input class="input mb-2" id="vt-${def.key}-${f.name}" placeholder=${f.placeholder || f.label} value=${st.form[f.name] || ''} onInput=${e => { st.form[f.name] = e.target.value; }} />`)}
        <button type="button" class="btn btn-sm" id="vt-run-${def.key}-${a.method}" disabled=${st.busy} onClick=${() => run(a)}>${a.button || a.label}</button>
      </div>`)}
      ${dl.map(a => html`<div class="card" id="vt-download-${def.key}">
        <div class="text-sm font-medium mb-2">${a.label}</div>
        <button type="button" class="btn btn-sm" id="vt-download-run-${def.key}" disabled=${st.busy} onClick=${() => download(a)}>${a.button || a.label}</button>
      </div>`)}
    </div>`;
  };
  return Comp;
}
