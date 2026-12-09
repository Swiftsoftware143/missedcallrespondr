// onboarding.js — the ADMIN side of the onboarding questionnaire (card t_62537e2a).
//
// The questions are DATA: this screen is the only place they are authored, and nothing about the
// questionnaire is hard-coded in the app. It can
//   * add a question (key, label, help, type, options, required, merge token, validation,
//     conditional show_if),
//   * edit / delete one,
//   * reorder them (up/down),
//   * and preview the wizard EXACTLY as a customer sees it.
//
// Every mutation is followed by a publish (one button, "Save & publish"), so a new question is in
// the customer wizard the moment it is saved — no deploy, and the publish is still an explicit
// versioned step on the server (POST /onboarding/publish archives the previous version).
import { html, API, viewState, renderApp } from './core.js';

const TYPES = ['text', 'textarea', 'url', 'phone', 'email', 'number', 'select', 'multiselect', 'toggle', 'hours'];
const OPERATORS = ['is_empty', 'is_not_empty', 'equals', 'not_equals', 'contains', 'is_true', 'is_false'];

const label = (q) => q.label || q.key;
const hint = (q) => {
  if (q.help_text) return q.help_text;
  return '';
};

// The one place the wizard's rendering rules live, so the admin preview and the customer wizard
// cannot drift: a conditional question is hidden when its show_if is not met.
const isEmpty = (v) => v === null || v === undefined || (typeof v === 'string' && v.trim() === '') || (Array.isArray(v) && v.length === 0);
const visible = (q, answers) => {
  const c = q.conditional;
  if (!c || !c.question_key) return true;
  const cur = answers[c.question_key];
  const expected = c.value;
  switch (c.operator || 'is_not_empty') {
    case 'is_empty': return isEmpty(cur);
    case 'is_not_empty': return !isEmpty(cur);
    case 'equals': return JSON.stringify(cur) === JSON.stringify(expected);
    case 'not_equals': return JSON.stringify(cur) !== JSON.stringify(expected);
    case 'contains': return Array.isArray(cur) ? cur.indexOf(expected) >= 0 : String(cur || '').indexOf(String(expected || '')) >= 0;
    case 'is_true': return cur === true;
    case 'is_false': return cur !== true;
    default: return true;
  }
};

// The customer-facing control for one question. Used by the preview and (copied verbatim in
// intent) by the customer wizard module.
const QuestionField = ({ q, answers, set, disabled }) => {
  const v = answers[q.key];
  const on = (val) => set(q.key, val);
  const input = 'width:100%;padding:8px;border:1px solid #e5e7eb;border-radius:8px;font-size:14px';
  if (q.type === 'toggle') {
    return html`<label class="flex items-center gap-2" style="font-size:14px">
      <input type="checkbox" checked=${!!v} onInput=${(e) => on(e.target.checked)} disabled=${disabled} />
      <span>${q.label}</span></label>`;
  }
  if (q.type === 'select') {
    return html`<select style=${input} value=${v || ''} onInput=${(e) => on(e.target.value)} disabled=${disabled}>
      <option value="">Choose…</option>
      ${(q.options || []).map((o) => html`<option value=${o}>${o}</option>`)}
    </select>`;
  }
  if (q.type === 'multiselect') {
    const arr = Array.isArray(v) ? v : [];
    return html`<div class="flex flex-wrap gap-3">${(q.options || []).map((o) => html`<label class="flex items-center gap-2" style="font-size:14px">
      <input type="checkbox" checked=${arr.indexOf(o) >= 0} onInput=${(e) => {
        const next = arr.filter((x) => x !== o);
        if (e.target.checked) next.push(o);
        on(next);
      }} disabled=${disabled} /><span>${o}</span></label>`)}</div>`;
  }
  const type = q.type === 'number' ? 'number' : q.type === 'email' ? 'email' : q.type === 'url' ? 'url' : q.type === 'phone' ? 'tel' : 'text';
  return html`<input style=${input} type=${type} value=${v == null ? '' : v}
    placeholder=${q.type === 'hours' ? 'Mon-Fri 9am-5pm' : ''}
    onInput=${(e) => on(e.target.value)} disabled=${disabled} />`;
};

const Preview = ({ questions, answers, set }) => html`<div class="card">
  <h3 class="font-bold mb-1">Preview — exactly what a new customer sees</h3>
  <p class="text-xs text-gray-500 mb-4">Conditional questions appear only when their condition is met. Nothing here is saved.</p>
  ${questions.length === 0 && html`<p class="text-sm text-gray-500">No questions yet — add one on the left.</p>`}
  ${questions.filter((q) => q.is_active).filter((q) => visible(q, answers)).map((q, i) => html`<div class="mb-4" key=${q.id || q.key}>
    <div class="text-xs text-gray-400 mb-1">Step ${i + 1}${q.required ? ' · required' : ''}</div>
    ${q.type === 'toggle' ? html`<${QuestionField} q=${q} answers=${answers} set=${set} />` : html`<div>
      <label class="text-sm font-medium block mb-1">${q.label}${q.required ? html`<span class="text-red-500"> *</span>` : ''}</label>
      <${QuestionField} q=${q} answers=${answers} set=${set} />
    </div>`}
    ${hint(q) && html`<p class="text-xs text-gray-500 mt-1">${hint(q)}</p>`}
  </div>`)}
</div>`;

export const Onboarding = () => {
  const st = viewState('onboarding', {
    loading: true, err: null, data: null, editing: null, busy: false, notice: null,
    previewAnswers: {}, previewVersion: null,
  });

  const load = async () => {
    st.loading = true;
    try {
      st.data = await API.get('/onboarding/form');
      st.err = null;
    } catch (e) {
      st.err = e.body && e.body.error ? e.body.error : e.message;
      st.data = null;
    }
    st.loading = false;
    renderApp();
  };
  if (!st._loaded) { st._loaded = true; load(); }

  const draft = (st.data && st.data.draft) || { questions: [] };
  const questions = draft.questions || [];

  // One publish after every mutation: the admin's edit is live for customers immediately, and the
  // server still records a new explicit version each time.
  const saveAndPublish = async (path, method, body) => {
    st.busy = true; st.err = null; st.notice = null; renderApp();
    try {
      if (method === 'POST') await API.post(path, body);
      else if (method === 'PATCH') await API.patch(path, body);
      else if (method === 'DELETE') await API.del(path);
      const pub = await API.post('/onboarding/publish', {});
      st.notice = 'Published version ' + (pub.published && pub.published.version) + ' — live in the customer wizard.';
      st.editing = null;
      await load();
    } catch (e) {
      st.err = e.body && e.body.error ? e.body.error : e.message;
    }
    st.busy = false; renderApp();
  };

  const move = async (idx, dir) => {
    const ids = questions.map((q) => q.id);
    const j = idx + dir;
    if (j < 0 || j >= ids.length) return;
    const tmp = ids[idx]; ids[idx] = ids[j]; ids[j] = tmp;
    await saveAndPublish('/onboarding/questions/reorder', 'POST', { order: ids });
    // The server answers the new order; reload to render it.
    await load();
  };

  const blank = () => ({
    key: '', label: '', help_text: '', type: 'text', optionsText: '', required: false,
    maps_to: '', min: '', max: '', regex: '', condKey: '', condOp: 'is_empty', condValue: '',
  });
  const editDraft = (q) => {
    if (!q) return blank();
    const v = q.validation || {};
    const c = q.conditional || {};
    return {
      id: q.id, key: q.key, label: q.label, help_text: q.help_text || '', type: q.type,
      optionsText: (q.options || []).join(', '), required: !!q.required, maps_to: q.maps_to || '',
      min: v.min == null ? '' : String(v.min), max: v.max == null ? '' : String(v.max), regex: v.regex || '',
      condKey: c.question_key || '', condOp: c.operator || 'is_empty', condValue: c.value == null ? '' : String(c.value),
    };
  };
  const f = st.editing || editDraft(null);

  const patch = (k, v) => { st.editing = Object.assign({}, st.editing || editDraft(null), { [k]: v }); renderApp(); };

  const submit = async () => {
    const e = st.editing || editDraft(null);
    if (!e.key.trim() || !e.label.trim()) { st.err = 'A question needs a key and a label.'; renderApp(); return; }
    const validation = {};
    if (e.min !== '') validation.min = Number(e.min);
    if (e.max !== '') validation.max = Number(e.max);
    if (e.regex.trim()) validation.regex = e.regex.trim();
    const body = {
      key: e.key.trim(), label: e.label.trim(), help_text: e.help_text || null, type: e.type,
      options: e.optionsText.split(',').map((s) => s.trim()).filter(Boolean),
      required: !!e.required, maps_to: e.maps_to.trim() || null,
      validation: Object.keys(validation).length ? validation : null,
      conditional: e.condKey.trim() ? {
        question_key: e.condKey.trim(), operator: e.condOp,
        value: e.condOp === 'equals' || e.condOp === 'not_equals' || e.condOp === 'contains'
          ? (e.condValue === 'true' ? true : e.condValue === 'false' ? false : e.condValue) : null,
      } : null,
    };
    if (e.id) await saveAndPublish('/onboarding/questions/' + e.id, 'PATCH', body);
    else await saveAndPublish('/onboarding/questions', 'POST', body);
  };

  const remove = async (q) => {
    if (!confirm('Delete "' + label(q) + '" from the questionnaire? Customers stop being asked it on the next publish.')) return;
    await saveAndPublish('/onboarding/questions/' + q.id, 'DELETE', {});
  };

  const setPreview = (key, value) => {
    st.previewAnswers = Object.assign({}, st.previewAnswers, { [key]: value });
    renderApp();
  };

  const published = st.data && st.data.published;
  const input = 'width:100%;padding:7px;border:1px solid #e5e7eb;border-radius:8px;font-size:13px';

  return html`<div>
    <h2 class="text-xl font-bold mb-1">Onboarding questionnaire</h2>
    <p class="text-sm text-gray-500 mb-4">Everything a new customer is asked is defined here — nothing is hard-coded. Adding, editing, reordering or deleting a question publishes a new version immediately; an account that already answered keeps its own answers on the version it answered.</p>

    ${st.err && html`<div class="bg-red-50 text-red-700 text-sm p-3 rounded-lg mb-3">${st.err}</div>`}
    ${st.notice && html`<div class="bg-emerald-50 text-emerald-800 text-sm p-3 rounded-lg mb-3">${st.notice}</div>`}
    ${st.loading && html`<p class="text-sm text-gray-500">Loading…</p>`}

    ${st.data && html`<div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
      <div>
        <div class="card mb-4">
          <div class="flex items-center justify-between mb-2">
            <h3 class="font-bold">Questions (${questions.length})</h3>
            <span class="text-xs text-gray-500">
              ${published ? 'Live: version ' + published.version : 'Live: platform default (nothing published yet)'}
              · ${st.data.answers_count || 0} answer set(s)
            </span>
          </div>
          ${questions.length === 0 && html`<p class="text-sm text-gray-500 mb-2">No questions yet.</p>`}
          ${questions.map((q, i) => html`<div class="flex items-center gap-2 border-t py-2" key=${q.id}>
            <div class="flex-1">
              <div class="text-sm font-medium">${label(q)} ${q.required ? html`<span class="text-xs text-red-500">required</span>` : ''} ${!q.is_active ? html`<span class="text-xs text-gray-400">inactive</span>` : ''}</div>
              <div class="text-xs text-gray-500">${q.key} · ${q.type}${q.maps_to ? ' → ' + q.maps_to : ''}${q.conditional ? ' · shows if ' + q.conditional.question_key + ' ' + q.conditional.operator : ''}</div>
            </div>
            <button type="button" class="btn text-xs" title="Move up" onClick=${() => move(i, -1)} disabled=${i === 0 || st.busy}>↑</button>
            <button type="button" class="btn text-xs" title="Move down" onClick=${() => move(i, 1)} disabled=${i === questions.length - 1 || st.busy}>↓</button>
            <button type="button" class="btn text-xs" onClick=${() => { st.editing = editDraft(q); renderApp(); }}>Edit</button>
            <button type="button" class="btn text-xs text-red-600" onClick=${() => remove(q)} disabled=${st.busy}>Delete</button>
          </div>`)}
          <button type="button" class="btn mt-3" onClick=${() => { st.editing = editDraft(null); renderApp(); }}>+ Add question</button>
        </div>

        <div class="card">
          <h3 class="font-bold mb-2">${(st.editing && st.editing.id) ? 'Edit question' : 'New question'}</h3>
          <div class="grid grid-cols-2 gap-2">
            <div><label class="text-xs text-gray-500">Key (machine name)</label>
              <input style=${input} value=${f.key} placeholder="business_name" onInput=${(e) => patch('key', e.target.value)} /></div>
            <div><label class="text-xs text-gray-500">Type</label>
              <select style=${input} value=${f.type} onInput=${(e) => patch('type', e.target.value)}>
                ${TYPES.map((t) => html`<option value=${t}>${t}</option>`)}
              </select></div>
            <div class="col-span-2"><label class="text-xs text-gray-500">Question the customer reads</label>
              <input style=${input} value=${f.label} placeholder="What is your business name?" onInput=${(e) => patch('label', e.target.value)} /></div>
            <div class="col-span-2"><label class="text-xs text-gray-500">Help text (optional)</label>
              <input style=${input} value=${f.help_text} onInput=${(e) => patch('help_text', e.target.value)} /></div>
            <div class="col-span-2"><label class="text-xs text-gray-500">Options for select / multiselect (comma separated)</label>
              <input style=${input} value=${f.optionsText} placeholder="small, medium, large" onInput=${(e) => patch('optionsText', e.target.value)} /></div>
            <div><label class="text-xs text-gray-500">Fills merge token</label>
              <input style=${input} value=${f.maps_to} placeholder="business.booking_link" onInput=${(e) => patch('maps_to', e.target.value)} /></div>
            <div class="flex items-end gap-2 pb-1">
              <label class="flex items-center gap-2 text-sm"><input type="checkbox" checked=${!!f.required} onInput=${(e) => patch('required', e.target.checked)} /> Required to finish</label>
            </div>
            <div><label class="text-xs text-gray-500">Min length</label>
              <input style=${input} type="number" value=${f.min} onInput=${(e) => patch('min', e.target.value)} /></div>
            <div><label class="text-xs text-gray-500">Max length</label>
              <input style=${input} type="number" value=${f.max} onInput=${(e) => patch('max', e.target.value)} /></div>
            <div class="col-span-2"><label class="text-xs text-gray-500">Validation regex (optional)</label>
              <input style=${input} value=${f.regex} placeholder="^https?://" onInput=${(e) => patch('regex', e.target.value)} /></div>
            <div><label class="text-xs text-gray-500">Show only if question…</label>
              <input style=${input} value=${f.condKey} placeholder="booking_link (blank = always)" onInput=${(e) => patch('condKey', e.target.value)} /></div>
            <div><label class="text-xs text-gray-500">…matches</label>
              <select style=${input} value=${f.condOp} onInput=${(e) => patch('condOp', e.target.value)}>
                ${OPERATORS.map((o) => html`<option value=${o}>${o}</option>`)}
              </select></div>
            <div class="col-span-2"><label class="text-xs text-gray-500">…value (for equals / not_equals / contains)</label>
              <input style=${input} value=${f.condValue} onInput=${(e) => patch('condValue', e.target.value)} /></div>
          </div>
          <div class="flex gap-2 mt-3">
            <button type="button" class="btn" onClick=${submit} disabled=${st.busy}>${(st.editing && st.editing.id) ? 'Save & publish' : 'Add & publish'}</button>
            <button type="button" class="btn" onClick=${() => { st.editing = null; renderApp(); }} disabled=${st.busy}>Clear</button>
            ${published && html`<button type="button" class="btn" onClick=${async () => {
              st.busy = true;
              try { const r = await API.post('/onboarding/publish', {}); st.notice = 'Published version ' + (r.published && r.published.version) + '.'; await load(); }
              catch (e) { st.err = e.message; }
              st.busy = false; renderApp();
            }}>Publish draft</button>`}
          </div>
        </div>
      </div>

      <div>
        <${Preview} questions=${questions} answers=${st.previewAnswers} set=${setPreview} />
      </div>
    </div>`}
  </div>`;
};
