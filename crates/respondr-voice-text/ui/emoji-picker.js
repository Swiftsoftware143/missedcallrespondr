// emoji-picker.js — one shared emoji picker for every message-writing field (spec 2026-12-31).
// Plain DOM module (no preact) so the preact console screens and the campaign builder (plain h())
// both mount the same component. Emoji are plain UTF-8 text: no server route, no DB change,
// nothing about the picker is stored on the message.
//
// Mount beside a field:
//   const btn = emojiButton('msg-body');   // target = element id or element
//   container.appendChild(btn);
//   container.appendChild(smsCounterFor('msg-body'));  // encoding-aware SMS counter (optional)
// In a preact html template: ${emojiButton('msg-body')}${smsCounterFor('msg-body')}
import { EMOJI, EMOJI_CATEGORIES } from './emoji-data.js';

const RECENT_KEY = 'mc_emoji_recent_v1';
const TONE_KEY = 'mc_emoji_tone_v1';
const MAX_RECENT = 24;
const BATCH = 96; // grid cells mounted per batch (lazy)
const CAT_LABEL = ['Smileys & emotion', 'People & body', 'Animals & nature', 'Food & drink', 'Activity', 'Travel & places', 'Objects', 'Symbols', 'Flags'];
const CAT_ICON = ['😀', '🧑', '🐶', '🍕', '⚽', '✈️', '💡', '✅', '🏁'];

// ---------------------------------------------------------------------------------------------
// SMS encoding — GSM-7 (160 / 153 per segment) vs UCS-2 (70 / 67 per segment).
// One emoji or other non-GSM character moves the whole message to UCS-2, so the segment count is
// recomputed with every change. Pure helpers, exported for tests and the composer counters.
const GSM7_BASIC = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
const GSM7 = new Set([...GSM7_BASIC]);
const GSM7_EXT = new Set(['\f', '^', '{', '}', '\\', '[', '~', ']', '|', '€']); // each costs 2

export function smsInfo(text) {
  const s = String(text ?? '');
  if (!s.length) return { encoding: 'GSM-7', kind: 'gsm', units: 0, segments: 0, perSegment: 160, chars: 0 };
  let units = 0;
  let gsm = true;
  for (const ch of s) {
    if (GSM7.has(ch)) units += 1;
    else if (GSM7_EXT.has(ch)) units += 2;
    else { gsm = false; break; }
  }
  if (gsm) {
    const single = units <= 160;
    return { encoding: 'GSM-7', kind: 'gsm', units, chars: [...s].length, segments: single ? 1 : Math.ceil(units / 153), perSegment: single ? 160 : 153 };
  }
  // UCS-2 counts UTF-16 code units (an emoji is 2; a flag is 4).
  const u = s.length;
  const single = u <= 70;
  return { encoding: 'UCS-2', kind: 'ucs2', units: u, chars: [...s].length, segments: single ? 1 : Math.ceil(u / 67), perSegment: single ? 70 : 67 };
}

export function smsLabel(text) {
  const i = smsInfo(text);
  if (!i.chars) return '0 characters · GSM-7 · 1 SMS segment max 160';
  if (i.kind === 'ucs2') {
    return `${i.units} characters (UCS-2, emoji = 2) · ${i.segments} SMS segment${i.segments === 1 ? '' : 's'} · ${i.perSegment} per segment`;
  }
  return `${i.units} character${i.units === 1 ? '' : 's'} · ${i.segments} SMS segment${i.segments === 1 ? '' : 's'} · GSM-7 (${i.perSegment} per segment)`;
}

// Live SMS counter element for one textarea/input. One input listener per field (WeakMap) so
// re-renders that recreate the span never stack listeners. Updates on every input event, so the
// moment an emoji is typed or picked the encoding and segment count change on screen.
const countSets = new WeakMap();
const seenFields = new WeakSet();
function bindCounter(field, upd) {
  if (!field) return () => {};
  let set = countSets.get(field);
  if (!set) { set = new Set(); countSets.set(field, set); }
  set.add(upd);
  if (!seenFields.has(field)) {
    seenFields.add(field);
    field.addEventListener('input', () => { const s = countSets.get(field); if (s) s.forEach((f) => f()); });
  }
  return upd;
}
export function smsCounterFor(target, existing) {
  const field = resolve(target);
  const el = existing || document.createElement('span');
  if (!existing) {
    el.className = 'mc-sms-count';
    el.setAttribute('role', 'status');
    el.setAttribute('aria-live', 'polite');
  }
  const upd = () => {
    const i = smsInfo(field ? field.value : '');
    el.textContent = smsLabel(field ? field.value : '');
    const warn = i.segments > 1;
    el.classList.toggle('mc-sms-warn', warn);
    el.title = warn && i.kind === 'ucs2'
      ? 'An emoji switches this text to UCS-2 (70 characters per segment instead of 160), so it needs more SMS segments.'
      : '';
  };
  bindCounter(field, upd);
  upd();
  return el;
}

// ---------------------------------------------------------------------------------------------
// Panel (one singleton, created on demand).

let P = null; // {panel, anchor, target, sel, q, cat, tone, recents, list, shown, grid, scroll, ...}

function resolve(t) { return typeof t === 'string' ? document.getElementById(t) : t; }

function readRecents() {
  try { const a = JSON.parse(localStorage.getItem(RECENT_KEY) || '[]'); return Array.isArray(a) ? a.filter((x) => typeof x === 'string').slice(0, MAX_RECENT) : []; }
  catch (e) { return []; }
}
function writeRecents(list) { try { localStorage.setItem(RECENT_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked: the picker still works */ } }
function readTone() { try { const n = parseInt(localStorage.getItem(TONE_KEY) || '0', 10); return n >= 0 && n <= 5 ? n : 0; } catch (e) { return 0; } }
function writeTone(n) { try { localStorage.setItem(TONE_KEY, String(n)); } catch (e) { /* ignore */ } }

let DATA = null;
let BY_CHAR = null;
function data() {
  if (!DATA) {
    DATA = EMOJI.map((r) => ({ c: r[0], n: r[1], k: (r[1] + ' ' + r[2]).toLowerCase(), cat: r[3], s: r[4] || null }));
    BY_CHAR = new Map(DATA.map((r) => [r.c, r]));
  }
  return DATA;
}

function applyTone(rec, tone) {
  if (tone > 0 && rec.s && rec.s[tone - 1]) return rec.s[tone - 1];
  return rec.c;
}

function ensureStyles() {
  if (document.getElementById('mc-emoji-style')) return;
  const st = document.createElement('style');
  st.id = 'mc-emoji-style';
  st.textContent = `
.mc-emoji-panel{position:fixed;z-index:9999;width:320px;max-width:calc(100vw - 16px);background:#fff;border:1px solid #d1d5db;border-radius:12px;box-shadow:0 12px 32px rgba(0,0,0,.18);padding:8px;font:14px/1.3 system-ui,sans-serif;color:#111827;box-sizing:border-box}
.mc-emoji-panel *{box-sizing:border-box}
.mc-emoji-head{display:flex;gap:6px;align-items:center;margin-bottom:6px}
.mc-emoji-search{flex:1;min-width:0;padding:6px 8px;border:1px solid #d1d5db;border-radius:8px;font:inherit;outline:0;background:#fff;color:#111827}
.mc-emoji-search:focus{border-color:#6366f1;box-shadow:0 0 0 3px rgba(99,102,241,.15)}
.mc-emoji-cats{display:flex;gap:2px;flex-wrap:wrap;margin-bottom:6px}
.mc-emoji-cat{border:1px solid transparent;background:#f3f4f6;border-radius:8px;padding:3px 6px;font-size:16px;line-height:1.1;cursor:pointer}
.mc-emoji-cat[aria-pressed="true"]{background:#e0e7ff;border-color:#6366f1}
.mc-emoji-tonebar{display:flex;gap:4px;margin-bottom:6px;flex-wrap:wrap}
.mc-emoji-tonebar[hidden]{display:none}
.mc-emoji-tone{border:1px solid #e5e7eb;background:#fff;border-radius:8px;padding:3px 7px;font-size:16px;cursor:pointer}
.mc-emoji-tone[aria-pressed="true"]{border-color:#6366f1;background:#e0e7ff}
.mc-emoji-scroll{max-height:250px;overflow-y:auto;overscroll-behavior:contain}
.mc-emoji-grid{display:grid;grid-template-columns:repeat(8,1fr);gap:2px}
.mc-emoji-cell{border:0;background:transparent;font-size:22px;line-height:1.2;padding:5px 0;border-radius:8px;cursor:pointer;min-height:36px}
.mc-emoji-cell:hover,.mc-emoji-cell:focus-visible{background:#eef2ff;outline:none}
.mc-emoji-cell:focus-visible{box-shadow:0 0 0 2px #6366f1}
.mc-emoji-sub{font-size:11px;font-weight:600;text-transform:uppercase;letter-spacing:.04em;color:#6b7280;margin:4px 2px}
.mc-emoji-row{display:grid;grid-template-columns:repeat(8,1fr);gap:2px;margin-bottom:6px}
.mc-emoji-empty{font-size:12px;color:#6b7280;padding:8px 2px 12px}
.mc-sms-count{font-size:12px;color:#6b7280}
.mc-sms-count.mc-sms-warn{color:#b45309;font-weight:600}`;
  document.head.appendChild(st);
}

function cellFor(rec, tone) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 'mc-emoji-cell';
  b.textContent = applyTone(rec, tone);
  b.setAttribute('aria-label', rec.n);
  b.title = rec.n;
  b.dataset.e = rec.c;
  b.addEventListener('mousedown', (e) => e.preventDefault()); // focus stays in the field
  b.addEventListener('click', () => pick(rec));
  return b;
}

function searchData(q) {
  const tokens = q.toLowerCase().split(/\s+/).filter(Boolean);
  if (!tokens.length) return [];
  const out = [];
  for (const r of data()) {
    let ok = true;
    for (const t of tokens) { if (r.k.indexOf(t) < 0) { ok = false; break; } }
    if (!ok) continue;
    // relevance: exact name first, then name starts with the query / exact keyword word, then the rest
    const nameLower = r.n.toLowerCase();
    const kwWords = r.k.split(' ');
    let score = 3;
    if (nameLower === tokens.join(' ')) score = 0;
    else if (nameLower.startsWith(tokens[0]) || kwWords.includes(tokens[0])) score = 1;
    else if (kwWords.some((w) => w.startsWith(tokens[0]))) score = 2;
    out.push([score, r]);
  }
  out.sort((a, b) => a[0] - b[0]);
  return out.map((x) => x[1]);
}

function currentList() {
  if (P.q) return searchData(P.q);
  return data().filter((r) => r.cat === P.cat);
}

function renderRecents() {
  const box = P.recentsEl;
  if (!box) return;
  box.innerHTML = '';
  if (P.q || !P.recents.length) return;
  const sub = document.createElement('div');
  sub.className = 'mc-emoji-sub';
  sub.textContent = 'Recently used';
  box.appendChild(sub);
  const row = document.createElement('div');
  row.className = 'mc-emoji-row';
  for (const ch of P.recents) {
    const rec = BY_CHAR.get(ch);
    if (rec) row.appendChild(cellFor(rec, P.tone));
  }
  box.appendChild(row);
}

function appendBatch() {
  const list = P.list;
  if (P.shown >= list.length) return;
  const end = Math.min(list.length, P.shown + BATCH);
  const frag = document.createDocumentFragment();
  for (let i = P.shown; i < end; i++) frag.appendChild(cellFor(list[i], P.tone));
  P.grid.appendChild(frag);
  P.shown = end;
}

function renderGrid(reset) {
  if (reset) { P.list = currentList(); P.shown = 0; P.grid.innerHTML = ''; P.scroll.scrollTop = 0; }
  appendBatch();
  if (!P.list.length) {
    if (!P.emptyEl) { P.emptyEl = document.createElement('div'); P.emptyEl.className = 'mc-emoji-empty'; P.scroll.appendChild(P.emptyEl); }
    P.emptyEl.textContent = P.q ? `No emoji match “${P.q}”. Try: smile, happy, dog, fire, heart.` : '';
    P.emptyEl.hidden = !P.q;
  } else if (P.emptyEl) { P.emptyEl.hidden = true; }
  renderRecents();
}

function pick(rec) {
  const ch = applyTone(rec, P.tone);
  const t = P.target;
  insertText(t, ch, P.sel);
  // remember the base character (tone is applied again on show, so a tone change recolours history)
  const next = [rec.c, ...P.recents.filter((x) => x !== rec.c)].slice(0, MAX_RECENT);
  P.recents = next;
  writeRecents(next);
  closePanel(true);
}

function insertText(el, text, sel) {
  if (!el) return;
  const v = el.value || '';
  const start = sel && typeof sel.start === 'number' ? Math.min(sel.start, v.length) : (typeof el.selectionStart === 'number' ? el.selectionStart : v.length);
  const end = sel && typeof sel.end === 'number' ? Math.min(sel.end, v.length) : (typeof el.selectionEnd === 'number' ? el.selectionEnd : start);
  el.value = v.slice(0, start) + text + v.slice(end);
  el.dispatchEvent(new Event('input', { bubbles: true })); // preact onInput / canvas oninput see it
  el.focus();
  const pos = start + text.length;
  try { el.setSelectionRange(pos, pos); } catch (e) { /* not a text control */ }
}

export function insertEmojiInto(target, emoji) { insertText(resolve(target), emoji, null); }

function placePanel() {
  if (!P || !P.panel || !P.anchor) return;
  const r = P.anchor.getBoundingClientRect();
  const w = P.panel.offsetWidth || 320;
  const h = P.panel.offsetHeight || 350;
  let left = Math.min(Math.max(8, r.left), window.innerWidth - w - 8);
  let top = r.bottom + 6;
  if (top + h > window.innerHeight - 8) top = Math.max(8, r.top - h - 6);
  P.panel.style.left = left + 'px';
  P.panel.style.top = top + 'px';
}

function onDocDown(e) {
  if (!P) return;
  if (P.panel && P.panel.contains(e.target)) return;
  if (P.anchor && P.anchor.contains(e.target)) return;
  closePanel(false);
}

function onPanelKey(e) {
  if (!P) return;
  if (e.key === 'Escape') { e.preventDefault(); closePanel(true); return; }
  const active = document.activeElement;
  const cells = Array.from(P.grid.querySelectorAll('.mc-emoji-cell'));
  if (e.key === 'ArrowDown' && active === P.search) {
    if (cells[0]) { e.preventDefault(); cells[0].focus(); }
    return;
  }
  if (e.key === 'Enter' && active === P.search) {
    if (P.list.length) { e.preventDefault(); pick(P.list[0]); }
    return;
  }
  if (!cells.includes(active)) return;
  let i = cells.indexOf(active);
  let n = -1;
  if (e.key === 'ArrowRight') n = i + 1;
  else if (e.key === 'ArrowLeft') n = i - 1;
  else if (e.key === 'ArrowDown') n = i + 8;
  else if (e.key === 'ArrowUp') n = i - 8;
  if (n >= 0) {
    e.preventDefault();
    if (n >= cells.length && P.shown < P.list.length) appendBatch();
    const c2 = P.grid.querySelectorAll('.mc-emoji-cell');
    if (c2[Math.min(n, c2.length - 1)]) c2[Math.min(n, c2.length - 1)].focus();
  }
}

export function closePanel(refocus) {
  if (!P) return;
  const { panel, anchor, target } = P;
  document.removeEventListener('mousedown', onDocDown, true);
  if (panel && panel.parentNode) panel.parentNode.removeChild(panel);
  if (anchor) anchor.setAttribute('aria-expanded', 'false');
  P = null;
  if (refocus && target) { try { target.focus(); } catch (e) { /* ignore */ } }
}

export function isEmojiOpen() { return !!(P && P.panel); }

export function toggleEmojiPanel(anchor, target) {
  if (P && P.anchor === anchor) { closePanel(true); return; }
  openEmojiPanel(anchor, target);
}

export function openEmojiPanel(anchor, target) {
  const field = resolve(target);
  if (!anchor || !field) return;
  ensureStyles();
  if (P) closePanel(false);
  data();
  const sel = { start: typeof field.selectionStart === 'number' ? field.selectionStart : null, end: typeof field.selectionEnd === 'number' ? field.selectionEnd : null };

  const panel = document.createElement('div');
  panel.className = 'mc-emoji-panel';
  panel.setAttribute('role', 'dialog');
  panel.setAttribute('aria-label', 'Emoji picker');
  panel.innerHTML = '<div class="mc-emoji-head"><input class="mc-emoji-search" type="search" placeholder="Search emoji (smile, happy, dog, fire…)" aria-label="Search emoji"><button type="button" class="mc-emoji-cat" data-tone-toggle="1" aria-label="Skin tone" title="Skin tone" aria-pressed="false">✋</button></div><div class="mc-emoji-tonebar" hidden></div><div class="mc-emoji-cats" role="group" aria-label="Emoji categories"></div><div class="mc-emoji-scroll"><div class="mc-emoji-recents"></div><div class="mc-emoji-grid" role="group" aria-label="Emoji"></div></div>';
  document.body.appendChild(panel);

  P = {
    panel, anchor, target: field, sel,
    q: '', cat: 0, tone: readTone(), recents: readRecents(),
    list: [], shown: 0,
    search: panel.querySelector('.mc-emoji-search'),
    catsEl: panel.querySelector('.mc-emoji-cats'),
    scroll: panel.querySelector('.mc-emoji-scroll'),
    grid: panel.querySelector('.mc-emoji-grid'),
    recentsEl: panel.querySelector('.mc-emoji-recents'),
    tonebar: panel.querySelector('.mc-emoji-tonebar'),
    toneBtn: panel.querySelector('[data-tone-toggle]'),
    emptyEl: null
  };

  // category buttons
  EMOJI_CATEGORIES.forEach((id, i) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'mc-emoji-cat';
    b.textContent = CAT_ICON[i] || '•';
    b.setAttribute('aria-label', CAT_LABEL[i] || id);
    b.title = CAT_LABEL[i] || id;
    b.setAttribute('aria-pressed', String(i === P.cat));
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.addEventListener('click', () => { P.cat = i; P.q = ''; P.search.value = ''; renderGrid(true); syncCats(); });
    P.catsEl.appendChild(b);
  });
  const syncCats = () => {
    Array.from(P.catsEl.children).forEach((b, i) => b.setAttribute('aria-pressed', String(!P.q && i === P.cat)));
  };

  // skin tone filter (off by default = tone 0). Remembered per person (localStorage).
  const tones = ['✋', '✋🏻', '✋🏼', '✋🏽', '✋🏾', '✋🏿'];
  tones.forEach((t, i) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'mc-emoji-tone';
    b.textContent = t;
    b.setAttribute('aria-label', i === 0 ? 'Default skin tone' : `Skin tone ${i}`);
    b.setAttribute('aria-pressed', String(P.tone === i));
    b.addEventListener('mousedown', (e) => e.preventDefault());
    b.addEventListener('click', () => {
      P.tone = i; writeTone(i);
      Array.from(P.tonebar.children).forEach((x, k) => x.setAttribute('aria-pressed', String(k === i)));
      P.toneBtn.textContent = t;
      // re-render the mounted grid with the new tone (no extra variants are mounted until picked)
      const cells = P.grid.querySelectorAll('.mc-emoji-cell');
      cells.forEach((c) => { const rec = BY_CHAR.get(c.dataset.e); if (rec) { c.textContent = applyTone(rec, P.tone); } });
      renderRecents();
    });
    P.tonebar.appendChild(b);
  });
  P.toneBtn.textContent = tones[P.tone] || '✋';
  P.toneBtn.addEventListener('mousedown', (e) => e.preventDefault());
  P.toneBtn.addEventListener('click', () => {
    const open = P.tonebar.hidden;
    P.tonebar.hidden = !open;
    P.toneBtn.setAttribute('aria-pressed', String(open));
  });

  // search
  P.search.addEventListener('input', () => { P.q = P.search.value.trim(); renderGrid(true); syncCats(); });
  // lazy: more cells when the list is scrolled to the bottom
  P.scroll.addEventListener('scroll', () => {
    if (P.scroll.scrollTop + P.scroll.clientHeight >= P.scroll.scrollHeight - 40) appendBatch();
  });
  panel.addEventListener('keydown', onPanelKey);
  document.addEventListener('mousedown', onDocDown, true);

  anchor.setAttribute('aria-expanded', 'true');
  renderGrid(true);
  syncCats();
  placePanel();
  P.search.focus();
}

// Preact (html``) props for the same button, so a screen can render it inline without creating the
// DOM node itself:  html`<button ...${emojiButtonProps('msg-body')}>😊</button>`
export function emojiButtonProps(targetId, opts = {}) {
  return {
    type: 'button',
    class: 'btn btn-sm btn-outline mc-emoji-btn',
    title: opts.title || 'Insert emoji',
    'aria-label': opts.label || 'Insert emoji',
    'aria-haspopup': 'dialog',
    'aria-expanded': 'false',
    style: 'min-width:36px;padding:4px 8px;line-height:1;font-size:17px;',
    onMouseDown: (e) => e.preventDefault(),
    onClick: (e) => { e.preventDefault(); toggleEmojiPanel(e.currentTarget, document.getElementById(targetId)); }
  };
}

// Warn before sending when an emoji pushed the text into more than one SMS segment (UCS-2).
export function confirmSmsSegments(text) {
  const i = smsInfo(text);
  if (i.kind === 'ucs2' && i.segments > 1) {
    return confirm(`This message has an emoji, so it is sent as ${i.segments} SMS segments instead of 1 (${i.units} UCS-2 characters, ${i.perSegment} per segment). Send it anyway?`);
  }
  return true;
}

// Button that opens the picker beside a field. target = element id or element (or a getter).
export function emojiButton(target, opts = {}) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 'btn btn-sm btn-outline mc-emoji-btn';
  b.textContent = '😊';
  b.title = opts.title || 'Insert emoji';
  b.setAttribute('aria-label', opts.label || 'Insert emoji');
  b.setAttribute('aria-haspopup', 'dialog');
  b.setAttribute('aria-expanded', 'false');
  b.style.cssText = 'min-width:36px;min-height:32px;padding:4px 8px;line-height:1;font-size:17px;';
  b.addEventListener('mousedown', (e) => e.preventDefault()); // keeps the caret in the field
  b.addEventListener('click', (e) => { e.preventDefault(); toggleEmojiPanel(b, typeof target === 'function' ? target() : target); });
  return b;
}
