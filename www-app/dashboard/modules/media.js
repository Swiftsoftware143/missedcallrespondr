// media.js — the MEDIA screen of the MissedCall Respondr customer console.
//
// LIBRARY sub-tab (kanban t_b143bd0c, David 2026-12-16): the per-account Media Library. Images an
// account shows beside a text response (the logo, an email image, any other picture) are stored
// ONCE per account, with the bytes in Cloudflare R2 (`r2_key` on the row, prefix
// `missedcallrespondr/<account_id>/`). Every surface references the asset's id and a short-lived
// signed link is minted from its key on each view; nothing copies the bytes per item and nothing
// is written to local disk.
import { html, API, viewState, renderApp } from './core.js';

const PURPOSES = [
  { id: 'general', label: 'General' },
  { id: 'logo', label: 'Logo' },
  { id: 'email_image', label: 'Email image' },
  { id: 'avatar', label: 'Avatar' }
];

const purposeLabel = (p) => {
  const hit = PURPOSES.find(x => x.id === p);
  return hit ? hit.label : (p || 'General');
};

const bytesLabel = (n) => {
  const v = Number(n) || 0;
  if (v >= 1024 * 1024) return (v / (1024 * 1024)).toFixed(1) + ' MB';
  if (v >= 1024) return Math.round(v / 1024) + ' KB';
  return v + ' B';
};

const Media = () => {
  const st = viewState('media', { list: [], storage: null, maxBytes: 2031616, error: null, notice: null, busy: false });

  const load = async () => {
    try {
      const d = await API.get('/media');
      st.list = Array.isArray(d.assets) ? d.assets : [];
      st.storage = d.storage || null;
      st.maxBytes = d.max_bytes || 2031616;
      renderApp();
    } catch (e) {
      st.error = 'Could not load media: ' + e.message;
      renderApp();
    }
  };
  if (!st._loaded) { st._loaded = true; load(); }

  const upload = async () => {
    const f = viewState('media_form', { name: '', purpose: 'general', file: null });
    if (!f.file) { st.error = 'Choose an image file first (PNG, JPEG, GIF or WebP).'; st.notice = null; renderApp(); return; }
    if (f.file.size > st.maxBytes) {
      st.error = 'That file is too large to upload. The maximum size is 2 MB - please choose a smaller image and try again.';
      st.notice = null; renderApp(); return;
    }
    st.busy = true; st.error = null; st.notice = null; renderApp();
    try {
      const fd = new FormData();
      fd.append('name', f.name || f.file.name || 'Image');
      fd.append('purpose', f.purpose || 'general');
      fd.append('file', f.file, f.file.name || 'image');
      const r = await fetch(window.location.origin + '/api/v1/media', {
        method: 'POST',
        headers: { 'Authorization': 'Bearer ' + API.token },
        body: fd
      });
      let d = {}; try { d = await r.json(); } catch (e2) { /* non-JSON refusal */ }
      if (!r.ok) throw new Error(d.error || d.message || ('Upload failed (' + r.status + ')'));
      f.name = ''; f.file = null; f.purpose = 'general';
      if (document.getElementById('media-file-input')) document.getElementById('media-file-input').value = '';
      st.notice = 'Uploaded \u2014 stored in Cloudflare R2 at ' + d.r2_key;
      await load();
    } catch (e) {
      st.error = 'Upload failed: ' + e.message;
    }
    st.busy = false; renderApp();
  };

  // Mint a fresh signed link (the list's URLs expire after 300 s) and copy it.
  const copyLink = async (a) => {
    try {
      const d = await API.get('/media/' + a.id + '/url');
      const text = d.url || '';
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
      } else {
        window.prompt('Copy this image link', text);
      }
      st.error = null;
      st.notice = 'Link copied (' + (d.expires_in ? 'signed, valid ' + d.expires_in + ' seconds' : 'public bucket link') + ')';
      renderApp();
    } catch (e) {
      st.error = 'Could not create a link: ' + e.message;
      renderApp();
    }
  };

  const remove = async (a) => {
    if (!confirm('Delete "' + (a.name || 'this image') + '"? It is removed from cloud storage and cannot be shown again.')) return;
    try {
      await API.del('/media/' + a.id);
      st.notice = 'Deleted from cloud storage and from this library.';
      load();
    } catch (e) {
      st.error = 'Delete failed: ' + e.message;
      renderApp();
    }
  };

  const f = viewState('media_form', { name: '', purpose: 'general', file: null });

  return html`<div id="media-screen">
    <div class="flex items-center justify-between mb-4">
      <h2 class="text-xl font-bold">Media</h2>
      <button class="btn btn-sm btn-outline" id="media-reload" onClick=${() => load()}>Reload</button>
    </div>
    <p class="text-xs text-gray-500 mb-3">Account-level images stored ONCE in Cloudflare R2 and referenced by their id \u2014 the logo, email images and pictures shown with your text responses. Nothing is copied per item and nothing is kept on our servers' disk.</p>
    <p class="text-xs text-gray-500 mb-3">Storage: <strong>${st.storage || 'not configured'}</strong> \u00b7 PNG, JPEG, GIF or WebP up to 2 MB \u00b7 links are signed and expire after ${'300'} seconds.</p>
    ${st.error && html`<div class="card" style="border-left:4px solid #dc2626"><p class="text-sm text-red-700">${st.error}</p></div>`}
    ${st.notice && html`<div class="card" style="border-left:4px solid #16a34a"><p class="text-sm text-green-700">${st.notice}</p></div>`}

    <div class="card mb-4">
      <h3 class="text-base font-bold mb-2">Upload an image</h3>
      <div class="flex gap-3 flex-wrap items-end">
        <div>
          <label class="text-xs font-medium block mb-1" for="media-name">Name</label>
          <input id="media-name" aria-label="Name" class="input" maxlength="120" placeholder="Company logo" value=${f.name} onInput=${e => { f.name = e.target.value; }} />
        </div>
        <div>
          <label class="text-xs font-medium block mb-1" for="media-purpose">Purpose</label>
          <select id="media-purpose" aria-label="Purpose" class="input" onChange=${e => { f.purpose = e.target.value; }}>
            ${PURPOSES.map(p => html`<option value=${p.id} selected=${f.purpose === p.id}>${p.label}</option>`)}
          </select>
        </div>
        <div>
          <label class="text-xs font-medium block mb-1" for="media-file-input">Image file</label>
          <input id="media-file-input" type="file" accept="image/png,image/jpeg,image/gif,image/webp" aria-label="Image file" onChange=${e => { f.file = (e.target.files || [])[0] || null; }} />
        </div>
        <button class="btn btn-sm" id="media-upload-btn" disabled=${st.busy} onClick=${() => upload()}>${st.busy ? 'Uploading\u2026' : 'Upload'}</button>
      </div>
    </div>

    <div class="card p-0 overflow-hidden">
      <table class="table">
        <thead><tr><th>Preview</th><th>Name</th><th>Purpose</th><th>Type</th><th>Size</th><th>R2 key</th><th>Actions</th></tr></thead>
        <tbody>
          ${st.list.map(a => html`<tr id=${'media-row-' + a.id}>
            <td>${a.url ? html`<img src=${a.url} alt=${a.name || 'media'} style="max-height:44px;max-width:100px;border-radius:6px" />` : '-'}</td>
            <td class="font-medium">${a.name || '-'}</td>
            <td>${purposeLabel(a.purpose)}</td>
            <td>${a.content_type || '-'}</td>
            <td>${bytesLabel(a.byte_size)}</td>
            <td><code class="text-xs" title=${a.r2_key}>${a.r2_key}</code></td>
            <td>
              <button class="btn btn-sm btn-outline" onClick=${() => copyLink(a)}>Copy link</button>
              <button class="btn btn-sm btn-red" onClick=${() => remove(a)}>Delete</button>
            </td>
          </tr>`)}
          ${st.list.length === 0 && html`<tr><td colspan="7" class="text-center text-gray-400 py-8">No images yet. Upload one above.</td></tr>`}
        </tbody>
      </table>
    </div>
  </div>`;
};

export { Media };
