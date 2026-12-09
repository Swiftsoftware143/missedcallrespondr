// onboarding.js — the CUSTOMER wizard (card t_62537e2a).
//
// Every field on this screen comes from GET /api/v1/onboarding/wizard, which serves the version the
// ADMIN published. There is no question hard-coded here: add one in the owner console and it shows
// up on the next load, with no deploy. Conditional questions appear only when their show_if is met,
// and the server re-checks exactly the same rules on submit, so a hidden required question never
// blocks completion.
import { html, API, S, viewState, renderApp } from './core.js';

const isEmpty = (v) => v === null || v === undefined || (typeof v === 'string' && v.trim() === '') || (Array.isArray(v) && v.length === 0);

export const visible = (q, answers) => {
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

const Field = ({ q, value, set }) => {
  const input = 'width:100%;padding:9px;border:1px solid #e5e7eb;border-radius:8px;font-size:14px';
  if (q.type === 'toggle') {
    return html`<label class="flex items-start gap-2" style="font-size:14px">
      <input type="checkbox" class="mt-1" checked=${!!value} onInput=${(e) => set(e.target.checked)} />
      <span>${q.label}${q.required ? html`<span class="text-red-500"> *</span>` : ''}</span></label>`;
  }
  if (q.type === 'select') {
    return html`<select style=${input} value=${value || ''} onInput=${(e) => set(e.target.value)}>
      <option value="">Choose…</option>
      ${(q.options || []).map((o) => html`<option value=${o}>${o}</option>`)}
    </select>`;
  }
  if (q.type === 'multiselect') {
    const arr = Array.isArray(value) ? value : [];
    return html`<div class="flex flex-wrap gap-3">${(q.options || []).map((o) => html`<label class="flex items-center gap-2" style="font-size:14px">
      <input type="checkbox" checked=${arr.indexOf(o) >= 0} onInput=${(e) => {
        const next = arr.filter((x) => x !== o);
        if (e.target.checked) next.push(o);
        set(next);
      }} /><span>${o}</span></label>`)}</div>`;
  }
  const type = q.type === 'number' ? 'number' : q.type === 'email' ? 'email' : q.type === 'url' ? 'url' : q.type === 'phone' ? 'tel' : 'text';
  return html`<input style=${input} type=${type} value=${value == null ? '' : value}
    placeholder=${q.type === 'hours' ? 'Mon-Fri 9am-5pm' : q.type === 'url' ? 'https://…' : ''}
    onInput=${(e) => set(e.target.value)} />`;
};

export const Onboarding = () => {
  const st = viewState('onboarding', {
    loading: true, err: null, wizard: null, answers: null, busy: false, notice: null,
    completed: false, tokens: null,
  });

  const load = async () => {
    st.loading = true;
    try {
      const w = await API.get('/onboarding/wizard');
      st.wizard = w;
      st.answers = Object.assign({}, w.answers || {});
      st.completed = !!w.completed;
      st.err = null;
    } catch (e) {
      st.err = e.body && e.body.error ? e.body.error : e.message;
    }
    st.loading = false;
    renderApp();
  };
  if (!st._loaded) { st._loaded = true; load(); }

  const set = (key, value) => {
    st.answers = Object.assign({}, st.answers, { [key]: value });
    renderApp();
  };

  const save = async (complete) => {
    st.busy = true; st.err = null; st.notice = null; renderApp();
    try {
      const r = await API.post('/onboarding/answers', { answers: st.answers, complete: complete });
      st.completed = !!r.completed;
      st.tokens = r.merge_tokens || null;
      st.notice = complete
        ? 'Thank you — your business profile is complete.'
        : 'Saved. You can come back and finish later.';
    } catch (e) {
      st.err = e.body && e.body.error ? e.body.error : e.message;
    }
    st.busy = false; renderApp();
  };

  if (st.loading) return html`<div><h2 class="text-xl font-bold mb-1">Business setup</h2><p class="text-sm text-gray-500">Loading…</p></div>`;
  if (st.err && !st.wizard) return html`<div><h2 class="text-xl font-bold mb-1">Business setup</h2>
    <div class="bg-red-50 text-red-700 text-sm p-3 rounded-lg">${st.err}</div></div>`;

  const questions = ((st.wizard && st.wizard.questions) || []).filter((q) => q.is_active);
  const answers = st.answers || {};
  const shown = questions.filter((q) => visible(q, answers));

  return html`<div>
    <h2 class="text-xl font-bold mb-1">Business setup</h2>
    <p class="text-sm text-gray-500 mb-4">
      A few details so MissedCall can answer, text back and greet callers correctly. Your admin sets these questions.
      ${st.completed ? html`<span class="text-emerald-700 font-medium"> Setup is complete.</span>` : ''}
    </p>

    ${st.err && html`<div class="bg-red-50 text-red-700 text-sm p-3 rounded-lg mb-3">${st.err}</div>`}
    ${st.notice && html`<div class="bg-emerald-50 text-emerald-800 text-sm p-3 rounded-lg mb-3">${st.notice}</div>`}

    <div class="card max-w-2xl">
      ${shown.length === 0 && html`<p class="text-sm text-gray-500">Nothing to answer right now.</p>`}
      ${shown.map((q, i) => html`<div class="mb-5" key=${q.id}>
        <div class="text-xs text-gray-400 mb-1">Step ${i + 1} of ${shown.length}</div>
        ${q.type === 'toggle' ? html`<${Field} q=${q} value=${answers[q.key]} set=${(v) => set(q.key, v)} />` : html`<div>
          <label class="text-sm font-medium block mb-1">${q.label}${q.required ? html`<span class="text-red-500"> *</span>` : ''}</label>
          <${Field} q=${q} value=${answers[q.key]} set=${(v) => set(q.key, v)} />
        </div>`}
        ${q.help_text && html`<p class="text-xs text-gray-500 mt-1">${q.help_text}</p>`}
      </div>`)}
      <div class="flex gap-2">
        <button type="button" class="btn" onClick=${() => save(false)} disabled=${st.busy}>Save progress</button>
        <button type="button" class="btn" onClick=${() => save(true)} disabled=${st.busy}>Finish setup</button>
      </div>
      <p class="text-xs text-gray-500 mt-2">Fields marked * are the minimum needed to go live. Optional answers can be filled in any time.</p>
    </div>

    ${st.tokens && html`<div class="card max-w-2xl mt-4">
      <h3 class="font-bold mb-2">Your profile feeds these message tokens</h3>
      <table class="text-sm" style="width:100%">
        <tbody>${Object.keys(st.tokens).sort().map((k) => html`<tr key=${k}>
          <td class="py-1 pr-3 text-gray-500">${'{{' + k + '}}'}</td>
          <td class="py-1">${String(st.tokens[k])}</td>
        </tr>`)}</tbody>
      </table>
    </div>`}
  </div>`;
};
