// export-templates.js — the Export Templates screen of the MissedCall Respondr customer console.
//
// LIBRARY sub-tab (kanban t_7869cb8e, CEO approval bus seq 6140): the per-account
// `export_templates` store (`name`, `entity`, `format`, `columns`) was reachable only by API
// (/api/v1/export-templates) with no console screen. This tab gives every account the console
// half of the same store — list, add, edit, delete — so a saved export definition is Library
// material beside Legal and Message Templates.
import { html, API, viewState, renderApp } from './core.js';

const ExportTemplates = () => {
  const st = viewState('export-templates', { list: [], showModal: false, editItem: null });

  const load = async () => {
    try {
      const d = await API.get('/export-templates');
      st.list = Array.isArray(d) ? d : [];
      renderApp();
    } catch (e) {
      st.error = 'Could not load export templates: ' + e.message;
      renderApp();
    }
  };
  if (!st._loaded) { st._loaded = true; load(); }

  const show = (i) => { st.editItem = i; st.formSeeded = false; st.showModal = true; renderApp(); };
  const hide = () => { st.showModal = false; renderApp(); };

  const colsToText = (c) => Array.isArray(c) ? c.join(', ') : (typeof c === 'string' ? c : '');
  const textToCols = (s) => (s || '').split(',').map(x => x.trim()).filter(Boolean);

  const save = async (data) => {
    try {
      if (st.editItem) await API.put('/export-templates/' + st.editItem.id, data);
      else await API.post('/export-templates', data);
      st.showModal = false;
      load();
    } catch (e) {
      alert(e.message);
    }
  };
  const remove = async (id) => {
    if (!confirm('Delete this export template?')) return;
    try { await API.del('/export-templates/' + id); load(); } catch (e) { alert(e.message); }
  };

  return html`<div id="export-templates-screen">
    <div class="flex items-center justify-between mb-4">
      <h2 class="text-xl font-bold">Export Templates</h2>
      <button class="btn btn-sm btn-green" id="export-templates-add" onClick=${() => show(null)}>+ Add Export Template</button>
    </div>
    <p class="text-xs text-gray-500 mb-3">Saved export definitions for this account: which record type to export, the file format and the columns to include.</p>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700">${st.error}</p></div>`}
    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Name</th><th>Entity</th><th>Format</th><th>Columns</th><th>Actions</th></tr></thead>
        <tbody>
          ${st.list.map(t => html`<tr id=${'export-template-row-' + t.id}>
            <td class="font-medium">${t.name || '-'}</td>
            <td>${t.entity || '-'}</td>
            <td>${t.format || '-'}</td>
            <td>${colsToText(t.columns) || '-'}</td>
            <td>
              <button class="btn btn-sm btn-outline" onClick=${() => show(t)}>Edit</button>
              <button class="btn btn-sm btn-red" onClick=${() => remove(t.id)}>Delete</button>
            </td>
          </tr>`)}
          ${st.list.length === 0 && html`<tr><td colspan="5" class="text-center text-gray-400 py-8">No export templates yet.</td></tr>`}
        </tbody>
      </table>
    </div>
    ${st.showModal && html`<div class="modal" onClick=${e => e.target === e.currentTarget && hide()}>
      <div class="modal-content">
        <h3 class="text-lg font-bold mb-4">${st.editItem ? 'Edit' : 'Add'} Export Template</h3>
        ${(() => {
          // Draft lives in the shared view object (seeded on open), so a re-render never wipes typing.
          const f = viewState('export-templates_form', { name: '', entity: 'contacts', format: 'csv', columns: '' });
          if (!st.formSeeded) {
            f.name = st.editItem?.name || '';
            f.entity = st.editItem?.entity || 'contacts';
            f.format = st.editItem?.format || 'csv';
            f.columns = colsToText(st.editItem?.columns);
            st.formSeeded = true;
          }
          return html`<div class="space-y-3">
            <div><label class="text-sm font-medium block mb-1" for="export-template-name">Name</label>
              <input aria-label="Name" id="export-template-name" class="input" value=${f.name} onInput=${e => { f.name = e.target.value; }} /></div>
            <div><label class="text-sm font-medium block mb-1" for="export-template-entity">Entity</label>
              <input aria-label="Entity" id="export-template-entity" class="input" placeholder="contacts" value=${f.entity} onInput=${e => { f.entity = e.target.value; }} /></div>
            <div><label class="text-sm font-medium block mb-1" for="export-template-format">Format</label>
              <input aria-label="Format" id="export-template-format" class="input" placeholder="csv" value=${f.format} onInput=${e => { f.format = e.target.value; }} /></div>
            <div><label class="text-sm font-medium block mb-1" for="export-template-columns">Columns (comma-separated)</label>
              <input aria-label="Columns" id="export-template-columns" class="input" placeholder="name, phone, email" value=${f.columns} onInput=${e => { f.columns = e.target.value; }} /></div>
            <div class="flex gap-2 justify-end mt-4">
              <button class="btn btn-outline" onClick=${() => hide()}>Cancel</button>
              <button class="btn" id="export-template-save" onClick=${() => save({ name: f.name, entity: f.entity, format: f.format, columns: textToCols(f.columns) })}>${st.editItem ? 'Save' : 'Add'}</button>
            </div>
          </div>`;
        })()}
      </div>
    </div>`}
  </div>`;
};

export { ExportTemplates };
