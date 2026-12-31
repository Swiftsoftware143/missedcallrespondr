// voice-text-campaigns.js — operator campaigns screen (kanban t_5f549b34, Duet 01MAWMN84NYC11HTCRQSFQN8E1).
//
// Master template library (assign to a client account, download as docx/txt/json) and the
// all-clients analytics dashboard, mounting the crate's own admin app
// (`./campaigns/campaigns-app.js` -> mountAdmin, copied verbatim from the crate's ui/).
//
// Routes: /respondr/admin/campaign-templates[...], /respondr/admin/analytics. They are answered
// only for a platform-admin session: the app's campaigns middleware checks the session role and
// adds the crate's RESPONDR_ADMIN_KEY server-side, so the key never reaches this browser.
// Hooks live in the SEPARATE vendor/hooks.js module (preact.js exports components only) —
// importing them from preact.js broke the whole admin console module graph at boot (found by the
// t_c311b10d screenshot run, 2026-12-27: "does not provide an export named 'useEffect'").
import { useEffect, useRef } from '../vendor/hooks.js';
import { html, API } from './core.js';
import { mountAdmin } from './campaigns/campaigns-app.js';

function authHeaders() {
  const t = sessionStorage.getItem('mc_token');
  return t ? { Authorization: 'Bearer ' + t } : {};
}

async function j(method, url, body) {
  const r = await fetch(url, {
    method,
    headers: { 'content-type': 'application/json', ...authHeaders() },
    body: body ? JSON.stringify(body) : undefined,
    credentials: 'same-origin',
  });
  const v = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(v.error || r.statusText);
  return v;
}

const adminApi = {
  templates: async () => {
    const v = await j('GET', '/respondr/admin/campaign-templates');
    const rows = v.templates || v || [];
    return rows.map((t) => ({ template: t.template || t, assigned_to: t.assigned_to || t.assigned || [] }));
  },
  assign: (tid, tenantIds) => j('PUT', `/respondr/admin/campaign-templates/${encodeURIComponent(tid)}/assign`, { tenant_ids: tenantIds }),
  unassign: (tid, tenant) => j('DELETE', `/respondr/admin/campaign-templates/${encodeURIComponent(tid)}/assign/${encodeURIComponent(tenant)}`),
  downloadUrl: (tid, fmt) => `/respondr/admin/campaign-templates/${encodeURIComponent(tid)}/download?format=${encodeURIComponent(fmt)}`,
  analytics: (days) => j('GET', `/respondr/admin/analytics?days=${days}`),
  plans: async () => {
    try {
      const d = await API.get('/admin/plans');
      const list = Array.isArray(d) ? d : (d && Array.isArray(d.plans) ? d.plans : []);
      return list
        .filter((p) => p.is_active !== false)
        .map((p) => ({ slug: String(p.slug), name: p.name || String(p.slug) }));
    } catch (e) {
      return [];
    }
  },
  setPlans: (tid, body) => j('PUT', `/respondr/admin/campaign-templates/${encodeURIComponent(tid)}/plans`, body),
  drops: async () => {
    const v = await j('GET', '/respondr/admin/template-drops');
    return Array.isArray(v) ? v : (v && Array.isArray(v.drops) ? v.drops : []);
  },
  saveDrop: (body) => j('POST', '/respondr/admin/template-drops', body),
  deleteDrop: (id) => j('DELETE', `/respondr/admin/template-drops/${encodeURIComponent(id)}`),
  releaseDrop: (id) => j('POST', `/respondr/admin/template-drops/${encodeURIComponent(id)}/release`, {}),
  tenants: async () => {
    try {
      const d = await API.get('/admin/tenants');
      const list = Array.isArray(d) ? d : (d && Array.isArray(d.tenants) ? d.tenants : []);
      return list.map((x) => ({ id: String(x.id), name: x.name || x.business_name || x.email || String(x.id) }));
    } catch (e) {
      return [];
    }
  },
};

const CampaignsAdmin = () => {
  const ref = useRef(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    mountAdmin(el, adminApi).catch((e) => {
      el.textContent = 'Campaigns admin could not load: ' + (e && e.message ? e.message : e);
    });
  }, []);
  return html`<div class="rsp" ref=${ref}></div>`;
};

export { CampaignsAdmin };
