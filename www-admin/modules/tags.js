// tags.js — the Tags screen of the MissedCall Respondr admin console.
// Added in the console modularity split (kanban t_1ea68aa8) follow-up t_6922ab98: the tags and
// tag-groups CRUD routes (GET/POST /tags, /tag-groups and GET/PUT/DELETE /tags/:id, /tag-groups/:id)
// were tenant-scoped and had NO console caller — tags were only ever used as a free-text field in
// the Leads/Campaigns screens. This screen manages the two collections for the workspace the
// operator is currently working in.
import { html, API, S, viewState, renderApp, utcDate } from './core.js';

const Tags = () => {
  const st = viewState('tags', { groups: [], tags: [], groupForm: false, tagForm: false, busy: null, error: null, notice: null });
  const load = async () => {
    try { const g = await API.get('/tag-groups'); st.groups = Array.isArray(g) ? g : []; } catch (e) { st.groups = []; }
    try { const t = await API.get('/tags'); st.tags = Array.isArray(t) ? t : []; } catch (e) { st.tags = []; }
    renderApp();
  };
  if (!st._loaded) { st._loaded = true; load(); }

  // ── Tag groups ──────────────────────────────────────────────────────────────
  const openGroupForm = async (g) => {
    viewState('group_form', g ? { id: g.id, name: g.name, color: g.color || '#6366f1', sort_order: g.sort_order || 0 } : { id: null, name: '', color: '#6366f1', sort_order: 0 });
    st.groupForm = true; renderApp();
    if (g && g.id) { try { await API.get('/tag-groups/' + g.id); } catch (e) { /* list row already seeds the form */ } }
  };
  const closeGroupForm = () => { st.groupForm = false; renderApp(); };
  const saveGroup = async () => {
    const f = viewState('group_form', {});
    if (!(f.name || '').trim()) { st.error = 'Give the group a name'; renderApp(); return; }
    st.busy = 'group'; st.error = null; renderApp();
    const body = { name: f.name.trim(), color: (f.color || '#6366f1').trim(), sort_order: parseInt(f.sort_order || '0', 10) || 0 };
    try {
      if (f.id) { await API.put('/tag-groups/' + f.id, body); st.notice = body.name + ' updated'; }
      else { await API.post('/tag-groups', body); st.notice = body.name + ' added'; }
      st.groupForm = false;
    } catch (e) { st.error = e.message; }
    st.busy = null; load();
  };
  const delGroup = async (g) => {
    if (!confirm('Delete group "' + g.name + '"? Its tags become ungrouped.')) return;
    st.busy = g.id; st.error = null; renderApp();
    try { await API.del('/tag-groups/' + g.id); st.notice = g.name + ' deleted'; }
    catch (e) { st.error = e.message; }
    st.busy = null; load();
  };

  // ── Tags ────────────────────────────────────────────────────────────────────
  const openTagForm = async (t) => {
    viewState('tag_form', t ? { id: t.id, name: t.name, color: t.color || '#6366f1', group_id: t.group_id || '', sync_to_core: t.sync_to_core !== false } : { id: null, name: '', color: '#6366f1', group_id: '', sync_to_core: true });
    st.tagForm = true; renderApp();
    if (t && t.id) { try { await API.get('/tags/' + t.id); } catch (e) { /* list row already seeds the form */ } }
  };
  const closeTagForm = () => { st.tagForm = false; renderApp(); };
  const saveTag = async () => {
    const f = viewState('tag_form', {});
    if (!(f.name || '').trim()) { st.error = 'Give the tag a name'; renderApp(); return; }
    st.busy = 'tag'; st.error = null; renderApp();
    const gid = (f.group_id || '').trim();
    const body = { name: f.name.trim(), color: (f.color || '#6366f1').trim(), sync_to_core: !!f.sync_to_core, group_id: gid ? gid : null };
    try {
      if (f.id) { await API.put('/tags/' + f.id, body); st.notice = body.name + ' updated'; }
      else { await API.post('/tags', body); st.notice = body.name + ' added'; }
      st.tagForm = false;
    } catch (e) { st.error = e.message; }
    st.busy = null; load();
  };
  const delTag = async (t) => {
    if (!confirm('Delete tag "' + t.name + '"?')) return;
    st.busy = t.id; st.error = null; renderApp();
    try { await API.del('/tags/' + t.id); st.notice = t.name + ' deleted'; }
    catch (e) { st.error = e.message; }
    st.busy = null; load();
  };

  return html`<div>
    <div class="flex items-center justify-between mb-4"><h2 class="text-xl font-bold">Tags</h2><button class="btn btn-sm btn-outline" onClick=${() => load()}>Refresh</button></div>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #059669"><p class="text-sm text-gray-700">${st.notice}</p></div>`}

    <div class="card">
      <div class="flex items-center justify-between mb-2"><h3 class="font-semibold">Tag groups</h3><button class="btn btn-sm btn-green" onClick=${() => openGroupForm(null)}>+ Add group</button></div>
      <p class="text-sm text-gray-500 mb-3">Groups organise tags for your campaigns and lists; a tag can belong to one group.</p>
      <div class="overflow-auto">
        ${st.groups.length === 0 ? html`<p class="text-sm text-gray-400">No tag groups yet.</p>` : html`<table class="table"><thead><tr><th>Name</th><th>Color</th><th>Order</th><th>Tags</th><th></th></tr></thead><tbody>${st.groups.map(g => html`<tr><td class="font-medium"><span style="display:inline-block;width:12px;height:12px;border-radius:3px;background:${g.color || '#6366f1'};margin-right:8px"></span>${g.name}</td><td class="text-gray-500 text-sm">${g.color || ''}</td><td class="text-gray-500">${g.sort_order || 0}</td><td class="text-gray-500">${g.tag_count || 0}</td><td><button class="btn btn-sm btn-outline" disabled=${st.busy === g.id} onClick=${() => openGroupForm(g)}>Edit</button> <button class="btn btn-sm btn-red" disabled=${st.busy === g.id} onClick=${() => delGroup(g)}>Delete</button></td></tr>`)}</tbody></table>`}
      </div>
    </div>

    <div class="card mt-4">
      <div class="flex items-center justify-between mb-2"><h3 class="font-semibold">Tags</h3><button class="btn btn-sm btn-green" onClick=${() => openTagForm(null)}>+ Add tag</button></div>
      <p class="text-sm text-gray-500 mb-3">A tag with <span class="font-medium">sync to CoreSwift</span> on is pushed with every lead that carries it.</p>
      <div class="overflow-auto">
        ${st.tags.length === 0 ? html`<p class="text-sm text-gray-400">No tags yet.</p>` : html`<table class="table"><thead><tr><th>Name</th><th>Color</th><th>Group</th><th>Sync to CoreSwift</th><th></th></tr></thead><tbody>${st.tags.map(t => html`<tr><td class="font-medium"><span style="display:inline-block;width:12px;height:12px;border-radius:3px;background:${t.color || '#6366f1'};margin-right:8px"></span>${t.name}</td><td class="text-gray-500 text-sm">${t.color || ''}</td><td class="text-gray-500">${t.group_name || '—'}</td><td><span class="badge ${t.sync_to_core !== false ? 'badge-green' : 'badge-gray'}">${t.sync_to_core !== false ? 'on' : 'off'}</span></td><td><button class="btn btn-sm btn-outline" disabled=${st.busy === t.id} onClick=${() => openTagForm(t)}>Edit</button> <button class="btn btn-sm btn-red" disabled=${st.busy === t.id} onClick=${() => delTag(t)}>Delete</button></td></tr>`)}</tbody></table>`}
      </div>
    </div>

    ${st.groupForm && (() => { const f = viewState('group_form', {}); return html`<div class="modal" onClick=${e => e.target===e.currentTarget && closeGroupForm()}><div class="modal-content">
      <h3 class="text-lg font-bold mb-4">${f.id ? 'Edit group' : 'Add group'}</h3>
      <div class="space-y-3">
        <div><label class="text-sm font-medium block mb-1">Name</label><input class="input" value=${f.name || ''} onInput=${e => f.name = e.target.value} /></div>
        <div class="flex items-center gap-3"><label class="text-sm font-medium">Color</label><input type="color" value=${f.color || '#6366f1'} onInput=${e => f.color = e.target.value} /><input class="input" style="width:8rem" value=${f.color || '#6366f1'} onInput=${e => f.color = e.target.value} /></div>
        <div><label class="text-sm font-medium block mb-1">Sort order</label><input class="input" type="number" value=${f.sort_order || 0} onInput=${e => f.sort_order = e.target.value} /></div>
        <div class="flex gap-2 justify-end mt-4"><button class="btn btn-outline" onClick=${closeGroupForm}>Cancel</button><button class="btn" disabled=${st.busy === 'group'} onClick=${saveGroup}>${f.id ? 'Save' : 'Add'}</button></div>
      </div>
    </div></div>`; })()}

    ${st.tagForm && (() => { const f = viewState('tag_form', {}); return html`<div class="modal" onClick=${e => e.target===e.currentTarget && closeTagForm()}><div class="modal-content">
      <h3 class="text-lg font-bold mb-4">${f.id ? 'Edit tag' : 'Add tag'}</h3>
      <div class="space-y-3">
        <div><label class="text-sm font-medium block mb-1">Name</label><input class="input" value=${f.name || ''} onInput=${e => f.name = e.target.value} /></div>
        <div class="flex items-center gap-3"><label class="text-sm font-medium">Color</label><input type="color" value=${f.color || '#6366f1'} onInput=${e => f.color = e.target.value} /><input class="input" style="width:8rem" value=${f.color || '#6366f1'} onInput=${e => f.color = e.target.value} /></div>
        <div><label class="text-sm font-medium block mb-1">Group</label><select class="input" value=${f.group_id || ''} onChange=${e => f.group_id = e.target.value}><option value="">— No group —</option>${st.groups.map(g => html`<option value=${g.id}>${g.name}</option>`)}</select></div>
        <label class="flex items-center gap-2 text-sm font-medium"><input type="checkbox" checked=${f.sync_to_core !== false} onChange=${e => f.sync_to_core = e.target.checked} /> Sync this tag to CoreSwift</label>
        <div class="flex gap-2 justify-end mt-4"><button class="btn btn-outline" onClick=${closeTagForm}>Cancel</button><button class="btn" disabled=${st.busy === 'tag'} onClick=${saveTag}>${f.id ? 'Save' : 'Add'}</button></div>
      </div>
    </div></div>`; })()}
  </div>`;
};

export { Tags };
