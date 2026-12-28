// voice-text-campaigns.js — the campaign screens (kanban t_5f549b34, Duet 01MAWMN84NYC11HTCRQSFQN8E1).
//
// One panel that mounts the crate's own campaign app (`./campaigns/campaigns-app.js`, copied
// verbatim from crates/respondr-voice-text/ui) for the signed-in workspace:
//   Template library | Campaign builder | Number schedule and split tests | Analytics
//
// The four remaining switches (`campaign_templates`, `campaign_flows`, `campaign_switching`,
// `split_testing`) are OFF by default, and their routes answer 404 while they are off — the nav
// entries in voice-text-shared.js only appear when GET /api/v1/voice-text/features says the
// capability is on for this workspace.
// ANALYTICS IS NOT ONE OF THEM (Duet 01MAX68W1V, David's Dec 28 rule): it has no switch, is always
// on, and is the first screen after sign-in — its nav entry is permanent (index.html, sec-overview)
// and its view id is the landing view.
//
// Auth: the crate's makeApi does a same-origin fetch, so the session bearer is passed in as a
// header (the console's token in sessionStorage, the same one core.js sends on /api/v1 calls).
// Hooks live in the SEPARATE vendor/hooks.js module (preact.js exports components only) —
// importing them from preact.js broke the whole dashboard module graph at boot (found by the
// t_c311b10d screenshot run, 2026-12-27: "does not provide an export named 'useEffect'").
import { useEffect, useRef } from '../vendor/hooks.js';
import { html, API } from './core.js';
import { mountCampaigns, makeApi } from './campaigns/campaigns-app.js';

function tenantId() {
  try {
    const u = JSON.parse(sessionStorage.getItem('mc_user') || 'null') || {};
    return u.account_id || u.aid || u.tenant_id || '';
  } catch (e) {
    return '';
  }
}

function authHeaders() {
  const t = sessionStorage.getItem('mc_token');
  return t ? { Authorization: 'Bearer ' + t } : {};
}

async function firstNumber() {
  try {
    const d = await API.get('/telnyx/numbers');
    const list = Array.isArray(d) ? d : (d && Array.isArray(d.numbers) ? d.numbers : []);
    const hit = list.find((n) => n && (n.phone_number || n.number));
    return hit ? (hit.phone_number || hit.number) : '';
  } catch (e) {
    return '';
  }
}

const make = (start) => () => {
  const ref = useRef(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const tid = tenantId();
    if (!tid) {
      el.textContent = 'Campaigns need a signed-in workspace.';
      return;
    }
    (async () => {
      const number = await firstNumber();
      const api = makeApi('', tid, authHeaders());
      await mountCampaigns(el, api, { tenantId: tid, number, start });
    })().catch((e) => {
      el.textContent = 'Campaigns could not load: ' + (e && e.message ? e.message : e);
    });
  }, []);
  return html`<div class="rsp" ref=${ref}></div>`;
};

// One component per switch, so the shell can gate each nav entry on its own capability
// (campaign_templates, campaign_flows, campaign_switching, split_testing) and open the matching
// tab. CampaignsAnalytics is NOT switch-gated: always on and the landing screen (see above).
const Campaigns = make('library');
const CampaignsBuilder = make('builder');
const CampaignsSchedule = make('schedule');
const CampaignsAnalytics = make('analytics');

export { Campaigns, CampaignsBuilder, CampaignsSchedule, CampaignsAnalytics };
