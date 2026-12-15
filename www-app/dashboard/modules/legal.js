// legal.js — the Legal Library screen of the MissedCall Respondr customer console.
//
// Fleet standard 2026-12-15 (kanban t_229ffb56; CEO approval bus seq 6140, kanban t_7869cb8e): the
// ACCOUNT stores its legal text ONCE here — campaign rules, privacy policy, SMS & voice terms,
// affiliate disclosure, GDPR notice and cookie/consent settings, each with the acknowledgement
// line shown beside a consent control. Every campaign inherits these defaults (nothing is
// copy-pasted), and editing a default updates every campaign that still points at it. A
// per-campaign override is edited on the campaign itself (admin console → Campaigns → Edit →
// Legal text).
//
// `cookie_settings` carries structured SETTINGS as well as the prose: banner text, consent
// categories, retention wording, erasure wording and the DPO/privacy contact (`meta` on the row).
//
// Presentation: admin and portfolio accounts get a plain LINK to the ONE shared legal page per
// document kind (`/legal/<doc_key>?account=<slug>`); every other account reads the same text in a
// POP-UP at the point of use. The server decides which, and this screen just renders it.
import { html, API, viewState, renderApp } from './core.js';

// Structured settings for `cookie_settings` (CEO approval bus seq 6140). Stored in `meta` on the
// document row; the prose body stays the full notice text shown on the shared page / pop-up.
const COOKIE_FIELDS = [
  { k: 'banner_text', label: 'Banner text', rows: 3 },
  { k: 'categories', label: 'Consent categories (e.g. Essential; Analytics; Marketing)', rows: 2 },
  { k: 'retention_wording', label: 'Retention wording', rows: 2 },
  { k: 'erasure_wording', label: 'Erasure wording', rows: 2 },
  { k: 'dpo_contact', label: 'DPO / privacy contact', rows: 1 },
];

const Legal = () => {
  const st = viewState('legal', {
    loaded: false, busy: false, error: null, notice: null,
    account: null, presentation: 'popup', docs: [], drafts: {}, open: null,
  });

  const seed = (docs) => {
    docs.forEach(d => {
      st.drafts[d.doc_key] = {
        title: d.title || '',
        body: d.body || '',
        ack_line: d.ack_line || '',
        meta: (d.meta && typeof d.meta === 'object' && !Array.isArray(d.meta)) ? Object.assign({}, d.meta) : {},
        faqs: Array.isArray(d.faqs) ? d.faqs.map(x => ({ q: (x && x.q) || '', a: (x && x.a) || '' })) : [],
      };
    });
  };

  const load = async () => {
    try {
      const d = await API.get('/legal-library');
      st.account = d.account || null;
      st.presentation = d.presentation || 'popup';
      st.docs = Array.isArray(d.docs) ? d.docs : [];
      st.drafts = {};
      seed(st.docs);
      st.error = null;
    } catch (e) {
      st.error = 'Could not load the legal library: ' + e.message;
    }
    st.loaded = true;
    renderApp();
  };
  if (!st.loaded) { st.loaded = true; load(); }

  const draftOf = (d) => st.drafts[d.doc_key] || (st.drafts[d.doc_key] = {
    title: d.title || '', body: d.body || '', ack_line: d.ack_line || '',
    meta: Object.assign({}, d.meta || {}),
    faqs: Array.isArray(d.faqs) ? d.faqs.map(x => ({ q: (x && x.q) || '', a: (x && x.a) || '' })) : [],
  });

  // The FAQ Q&A list lives INSIDE a campaign type's 'Terms & Rules' banner (fleet standard
  // 2026-12-15, bus seq 6177) — one banner per type, never one per campaign, never loose rows.
  const addFaq = (d) => { const f = draftOf(d); if (!Array.isArray(f.faqs)) f.faqs = []; f.faqs.push({ q: '', a: '' }); renderApp(); };
  const removeFaq = (d, i) => { const f = draftOf(d); if (Array.isArray(f.faqs)) f.faqs.splice(i, 1); renderApp(); };

  const save = async (d) => {
    const f = draftOf(d);
    st.busy = true; st.error = null; st.notice = null; renderApp();
    try {
      const payload = {
        title: (f.title || '').trim(),
        body: f.body || '',
        ack_line: (f.ack_line || '').trim(),
      };
      // Structured cookie-consent settings ride in `meta`; other documents stay prose-only.
      if (d.doc_key === 'cookie_settings') {
        payload.meta = {};
        COOKIE_FIELDS.forEach(x => { payload.meta[x.k] = (f.meta && f.meta[x.k]) || ''; });
      }
      // The FAQ list lives INSIDE a campaign type's 'Terms & Rules' banner. Blank rows are dropped;
      // the server refuses a half-filled row, so only complete Q/A pairs are sent.
      if (d.is_banner) {
        payload.faqs = (Array.isArray(f.faqs) ? f.faqs : [])
          .map(x => ({ q: ((x && x.q) || '').trim(), a: ((x && x.a) || '').trim() }))
          .filter(x => x.q && x.a);
      }
      await API.put('/legal-library/' + encodeURIComponent(d.doc_key), payload);
      st.notice = d.label + ' saved — every campaign that still uses the account default shows this text now.';
      await load();
    } catch (e) {
      st.error = 'Could not save ' + d.label + ': ' + e.message;
    }
    st.busy = false; renderApp();
  };

  const openPopup = (d) => { st.open = d; renderApp(); };
  const closePopup = () => { st.open = null; renderApp(); };

  const viewing = st.open ? (st.docs.find(x => x.doc_key === st.open.doc_key) || st.open) : null;

  return html`<div id="legal-screen">
    <h2 class="text-xl font-bold mb-1">Legal</h2>
    <p class="text-xs text-gray-500 mb-3">Your account's legal text, stored once. Each campaign type (Manual, Drip, Blast) has ONE <strong>Terms &amp; Rules</strong> banner holding both the terms text and its FAQ. Campaigns and messages store the token <code>{{terms}}</code> or <code>{{legal}}</code> — never a pasted copy — and the server swaps in this banner at render time. Editing a default here updates every surface on the next render, with no redeploy.</p>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p id="legal-error" class="text-sm text-red-700">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p id="legal-notice" class="text-sm text-gray-700">${st.notice}</p></div>`}
    ${st.account && html`<div class="card" id="legal-account" style="border-left:4px solid #2563eb">
      <p class="text-xs text-gray-500 mb-1">Account</p>
      <p class="text-sm font-medium">${st.account.name} <span class="text-gray-500">(${st.account.slug})</span></p>
      <p class="text-xs text-gray-500 mt-1">${st.presentation === 'link'
        ? 'This is an admin/portfolio account: each document is a plain link to the one shared legal page for that document kind.'
        : 'This account reads each document in a pop-up at the point of use.'}</p>
    </div>`}
    ${st.docs.map(d => {
      const f = draftOf(d);
      return html`<div class="card" id=${'legal-doc-' + d.doc_key} key=${d.doc_key}>
        <div class="flex items-center justify-between mb-2">
          <div>
            <h3 class="font-semibold">${d.label}</h3>
            <p class="text-xs text-gray-500">${d.has_default ? ('Default saved · v' + (d.version || 1)) : 'No default saved yet — campaigns show nothing until you save one.'}</p>
          </div>
          <div class="flex items-center gap-2">
            ${st.presentation === 'link' && d.link
              ? html`<a id=${'legal-link-' + d.doc_key} class="btn btn-sm btn-outline" href=${d.link} target="_blank" rel="noopener">Open the shared legal page</a>`
              : html`<button type="button" class="btn btn-sm btn-outline" id=${'legal-view-' + d.doc_key} onClick=${() => openPopup(d)}>View</button>`}
          </div>
        </div>
        <div class="grid grid-cols-1 gap-2">
          <div><label class="text-xs font-medium block mb-1" for=${'legal-title-' + d.doc_key}>Title</label>
            <input class="input" id=${'legal-title-' + d.doc_key} value=${f.title || ''} placeholder=${d.label} onInput=${e => { f.title = e.target.value; }} /></div>
          ${d.doc_key === 'cookie_settings' && html`<div id="legal-meta-cookie_settings" class="grid grid-cols-1 gap-2">
            <p class="text-xs text-gray-500">Cookie-consent settings — banner text, consent categories, retention/erasure wording and the DPO/privacy contact.</p>
            ${COOKIE_FIELDS.map(cf => html`<div>
              <label class="text-xs font-medium block mb-1" for=${'legal-meta-' + cf.k}>${cf.label}</label>
              <textarea class="input" id=${'legal-meta-' + cf.k} rows=${cf.rows} value=${(f.meta && f.meta[cf.k]) || ''} onInput=${e => { if (!f.meta) f.meta = {}; f.meta[cf.k] = e.target.value; }}></textarea>
            </div>`)}
          </div>`}
          <div><label class="text-xs font-medium block mb-1" for=${'legal-body-' + d.doc_key}>${d.doc_key === 'cookie_settings' ? 'Full consent notice text (shown on the shared page / pop-up)' : 'Legal text'}</label>
            <textarea class="input" id=${'legal-body-' + d.doc_key} rows="5" value=${f.body || ''} placeholder="Paste your ${d.label} text here — stored once for the whole account." onInput=${e => { f.body = e.target.value; }}></textarea></div>
          ${d.is_banner && html`<div id=${'legal-faqs-' + d.doc_key} class="card" style="background:#f8fafc">
            <p class="text-xs font-medium mb-1">FAQ — inside this Terms &amp; Rules banner (${d.label})</p>
            <p class="text-xs text-gray-500 mb-2">One banner per campaign type — every campaign of this type shares it. A message may carry <code>{{terms}}</code> (the terms text) or <code>{{legal}}</code> (the terms text plus this FAQ); the server fills it in when the message is rendered.</p>
            ${(Array.isArray(f.faqs) ? f.faqs : []).map((x, i) => html`<div class="grid grid-cols-1 gap-1 mb-2" key=${'faq-' + d.doc_key + '-' + i}>
              <input class="input" id=${'legal-faq-q-' + d.doc_key + '-' + i} placeholder="Question" value=${(x && x.q) || ''} onInput=${e => { x.q = e.target.value; }} />
              <textarea class="input" id=${'legal-faq-a-' + d.doc_key + '-' + i} rows="2" placeholder="Answer" value=${(x && x.a) || ''} onInput=${e => { x.a = e.target.value; }}></textarea>
              <div><button type="button" class="btn btn-sm btn-outline" id=${'legal-faq-remove-' + d.doc_key + '-' + i} onClick=${() => removeFaq(d, i)}>Remove question</button></div>
            </div>`)}
            <button type="button" class="btn btn-sm btn-outline" id=${'legal-faq-add-' + d.doc_key} onClick=${() => addFaq(d)}>Add a question</button>
          </div>`}
          <div><label class="text-xs font-medium block mb-1" for=${'legal-ack-' + d.doc_key}>Acknowledgement line (shown beside the opt-in consent)</label>
            <input class="input" id=${'legal-ack-' + d.doc_key} value=${f.ack_line || ''} placeholder="e.g. By checking this box you agree to receive texts about your enquiry. Reply STOP to opt out." maxlength="500" onInput=${e => { f.ack_line = e.target.value; }} /></div>
        </div>
        <div class="flex justify-end mt-3">
          <button type="button" class="btn btn-sm btn-green" id=${'legal-save-' + d.doc_key} disabled=${st.busy} onClick=${() => save(d)}>Save ${d.label}</button>
        </div>
      </div>`;
    })}
    ${viewing && html`<div class="modal" id="legal-modal" role="dialog" aria-modal="true" onClick=${e => e.target === e.currentTarget && closePopup()}>
      <div class="modal-content" style="max-width:760px">
        <h3 class="text-lg font-bold mb-1" id="legal-modal-title">${viewing.label}</h3>
        <p class="text-xs text-gray-500 mb-3">${st.account ? st.account.name : ''} — this is the text a campaign inherits from the account default.</p>
        <div id="legal-modal-body" style="white-space:pre-wrap;max-height:52vh;overflow:auto" class="text-sm">${viewing.body || 'No text saved yet.'}</div>
        ${Array.isArray(viewing.faqs) && viewing.faqs.length > 0 && html`<div id="legal-modal-faq" class="mt-3" style="max-height:30vh;overflow:auto">
          <p class="text-xs font-medium mb-1">FAQ</p>
          ${viewing.faqs.map(x => html`<p class="text-sm mb-2"><strong>${x.q}</strong><br/>${x.a}</p>`)}
        </div>`}
        ${viewing.ack_line && html`<p id="legal-modal-ack" class="text-sm mt-3" style="border-left:3px solid #2563eb;padding-left:10px">${viewing.ack_line}</p>`}
        <div class="flex justify-end mt-4">
          <button type="button" class="btn btn-sm btn-outline" id="legal-modal-close" onClick=${closePopup}>Close</button>
        </div>
      </div>
    </div>`}
  </div>`;
};

export { Legal };
