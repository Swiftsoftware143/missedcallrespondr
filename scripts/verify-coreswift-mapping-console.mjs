#!/usr/bin/env node
// Acceptance instrument for the CoreSwift field-mapping editor in the SERVED console (kanban
// t_25b9a7b8). Re-runnable:  node scripts/verify-coreswift-mapping-console.mjs   (needs chromium)
//
// Proves the PUBLISHED missedcallrespondr console renders and operates the CoreSwift field-mapping
// editor (kanban t_25b9a7b8) in real Chromium, against a stub API — no live data touched.
//
// Serves the bytes from the SERVED root (/opt/swift/nginx/www-app/missedcall/), answers the app's
// API calls with fixtures, injects a session token (the equivalent of the operator logging in —
// the SPA keeps it in sessionStorage `mc_token`), drives the real DOM with CDP, and asserts:
//   1. the mapping editor renders with the stored rule ("Employee Count");
//   2. "+ Add field rule" adds a row, and a rule authored through the DOM is sent in the PUT body;
//   3. the row can be removed again.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

const ROOT = process.env.MCR_SERVED_ROOT || '/opt/swift/nginx/www-app/missedcall';
const failures = [];
const check = (name, ok, detail = '') => {
  console.log((ok ? 'PASS ' : 'FAIL ') + name + (detail ? ' -- ' + detail : ''));
  if (!ok) failures.push(name);
};

const LIST_ID = '6ca577a4-640e-4ce4-9099-ff0fcf1add62';
const STATUS = {
  connected: true, base_url: 'https://coreswiftcrm.com', provider: 'coreswift',
  source_app: 'missedcallrespondr',
  sync: { enabled: true, list_id: LIST_ID, tags: [],
          mapping: [{ from: 'field:Company Size', to: 'Employee Count' }] },
};
let lastSyncPut = null;

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  const p = url.pathname;
  const json = (code, body) => {
    res.writeHead(code, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify(body));
  };
  if (p.startsWith('/api/v1/')) {
    let raw = '';
    req.on('data', c => { raw += c; });
    req.on('end', () => {
      const api = p.slice('/api/v1'.length);
      if (api === '/integrations/coreswift/status') return json(200, STATUS);
      if (api === '/integrations/coreswift/lists') return json(200, { lists: [{ id: LIST_ID, name: 'Probe List' }] });
      if (api === '/integrations/coreswift/sync' && req.method === 'PUT') {
        try { lastSyncPut = JSON.parse(raw || '{}'); } catch (e) { lastSyncPut = { parseError: String(e) }; }
        return json(200, { message: 'Lead sync updated', sync: Object.assign({}, STATUS.sync, { mapping: (lastSyncPut.mapping || []) }) });
      }
      if (api === '/contacts/custom-fields') return json(200, [{ id: 'f1', field_name: 'Company Size', field_type: 'text' }]);
      if (api === '/available-providers') return json(200, { providers: [{ key: 'coreswift', name: 'CoreSwift CRM', description: 'Push leads into CoreSwift CRM' }] });
      if (api === '/provider-keys') return json(200, { keys: [{ provider: 'coreswift', api_key: 'csk_…probe', is_active: true }] });
      if (api === '/auth/me') return json(200, { id: 'u1', email: 'probe@swiftsoftware.dev', name: 'Probe Operator', tenant_id: 't1', role: 'account_owner', plan_name: 'Probe' });
      return json(200, {});
    });
    return;
  }
  // static: the SERVED bytes
  let rel = p === '/' ? '/index.html' : p;
  if (rel === '/dashboard') rel = '/dashboard/index.html';
  const file = path.join(ROOT, rel);
  if (!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
    res.writeHead(404); res.end('not found'); return;
  }
  const ext = path.extname(file);
  const type = ext === '.html' ? 'text/html; charset=utf-8' : ext === '.js' ? 'text/javascript'
    : ext === '.css' ? 'text/css' : ext === '.svg' ? 'image/svg+xml' : 'application/octet-stream';
  res.writeHead(200, { 'Content-Type': type });
  res.end(fs.readFileSync(file));
});

const port = await new Promise(r => server.listen(0, '127.0.0.1', () => r(server.address().port)));
console.log(`stub serving served-root bytes on http://127.0.0.1:${port}`);

const dataDir = fs.mkdtempSync('/tmp/mcr-chromium-');
const chrome = spawn('/usr/bin/chromium', [
  '--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage',
  '--remote-debugging-port=0', `--user-data-dir=${dataDir}`, '--window-size=1400,1000', 'about:blank',
], { stdio: 'ignore' });

const devtools = path.join(dataDir, 'DevToolsActivePort');
for (let i = 0; i < 100 && !fs.existsSync(devtools); i++) await sleep(100);
if (!fs.existsSync(devtools)) { console.log('FAIL chromium did not start'); process.exit(1); }
const wsPort = fs.readFileSync(devtools, 'utf8').split('\n')[0].trim();
const targets = await (await fetch(`http://127.0.0.1:${wsPort}/json/list`)).json();
const page = targets.find(t => t.type === 'page');
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

let id = 0;
const pending = new Map();
ws.onmessage = ev => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) { pending.get(msg.id)(msg); pending.delete(msg.id); }
};
const send = (method, params = {}) => new Promise(res => {
  const mid = ++id;
  pending.set(mid, res);
  ws.send(JSON.stringify({ id: mid, method, params }));
});
const evaluate = async expr => {
  const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
  if (r.result && r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails).slice(0, 400));
  return r.result && r.result.result ? r.result.result.value : undefined;
};

await send('Page.enable');
await send('Runtime.enable');
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: "try { sessionStorage.setItem('mc_token','probe-token'); } catch (e) {}",
});
await send('Page.navigate', { url: `http://127.0.0.1:${port}/dashboard/index.html` });
await sleep(4000);

// 1. navigate to Integrations (real nav click)
const clicked = await evaluate(`(() => {
  const b = Array.from(document.querySelectorAll('nav button')).find(x => (x.textContent||'').includes('Integrations'));
  if (!b) return false; b.click(); return true;
})()`);
check('Integrations nav item clicked', clicked === true);
await sleep(2500);

const rendered = await evaluate(`(() => {
  const t = document.body.innerText || '';
  const rows = Array.from(document.querySelectorAll('[aria-label^="Rule "]')).map(e => e.value);
  const selects = Array.from(document.querySelectorAll('select[aria-label^="Rule "]')).map(e => e.value);
  return {
    hasEditor: t.includes('Field mapping (Zapier-style)'),
    hasStoredRule: selects.includes('field:Company Size') && rows.includes('Employee Count'),
    hasAdd: !!document.getElementById('coreswift-map-add'),
    addDisabled: (document.getElementById('coreswift-map-add')||{}).disabled === true,
    options: Array.from(document.querySelectorAll('select[aria-label="Rule 1 value"] option')).map(o => o.value),
  };
})()`);
check('mapping editor renders on the Integrations page', rendered && rendered.hasEditor === true, JSON.stringify(rendered && { hasEditor: rendered.hasEditor }));
check('stored rule renders (source + CoreSwift field)', !!(rendered && rendered.hasStoredRule));
check('workspace custom fields offered as mapping sources',
  !!(rendered && rendered.options && rendered.options.includes('field:Company Size')),
  JSON.stringify(rendered && rendered.options));
check('"+ Add field rule" available', !!(rendered && rendered.hasAdd && !rendered.addDisabled));

// 2. author a NEW rule through the DOM, then Save
await evaluate(`document.getElementById('coreswift-map-add').click()`);
await sleep(800);
const rowCount = await evaluate(`document.querySelectorAll('select[aria-label^="Rule "]').length`);
check('a rule row was added', rowCount === 2, `rows=${rowCount}`);

const authored = await evaluate(`(() => {
  const sel = document.querySelector('select[aria-label="Rule 2 value"]');
  if (!sel) return 'no select';
  sel.value = 'field:Company Size';
  sel.dispatchEvent(new Event('change', { bubbles: true }));
  return 'ok';
})()`);
await sleep(600);
const typed = await evaluate(`(() => {
  const inp = document.querySelector('input[aria-label="Rule 2 CoreSwift field"]');
  if (!inp) return 'no input';
  inp.value = 'Size (band)';
  inp.dispatchEvent(new Event('input', { bubbles: true }));
  return 'ok';
})()`);
check('authoring a rule in the DOM works', authored === 'ok' && typed === 'ok', `${authored}/${typed}`);

await evaluate(`document.getElementById('coreswift-sync-save').click()`);
await sleep(2000);
const sent = lastSyncPut || {};
const sentRules = Array.isArray(sent.mapping) ? sent.mapping : [];
check('Save sent the workspace mapping in the PUT body',
  sentRules.some(r => r.from === 'field:Company Size' && r.to === 'Employee Count')
  && sentRules.some(r => r.from === 'field:Company Size' && r.to === 'Size (band)'),
  JSON.stringify(sentRules));
check('Save carried the switch + list (no field dropped)',
  sent.enabled === true && sent.list_id === LIST_ID, JSON.stringify({ enabled: sent.enabled, list_id: sent.list_id }));

const confirmText = await evaluate(`(document.body.innerText||'').match(/Lead sync is [^\\n]*/)?.[0] || ''`);
check('screen confirms the saved rules', /field rule/.test(confirmText), confirmText);

// 3. remove a rule through the DOM
await evaluate(`(() => { const b = document.querySelector('button[aria-label="Remove rule 2"]'); if (b) b.click(); return true; })()`);
await sleep(600);
const afterRemove = await evaluate(`document.querySelectorAll('select[aria-label^="Rule "]').length`);
check('a rule row can be removed', afterRemove === 1, `rows=${afterRemove}`);

// 4. "No list" — the picker's own option must be accepted by the write door (kanban t_5bd8a3ab).
// The real app used to answer 400 to `list_id: ""`, which made EVERY Save from this editor fail
// unless a list was chosen. Here the served console must send exactly "" and read a success back;
// the door's acceptance of "" is proved against the real binary by verify-coreswift-mapping.py.
STATUS.sync.list_id = null;
STATUS.sync.mapping = [{ from: 'field:Company Size', to: 'Employee Count' }];
lastSyncPut = null;
await send('Page.navigate', { url: `http://127.0.0.1:${port}/dashboard/index.html` });
await sleep(3500);
await evaluate(`(() => {
  const b = Array.from(document.querySelectorAll('nav button')).find(x => (x.textContent||'').includes('Integrations'));
  if (b) b.click(); return !!b;
})()`);
await sleep(2500);
const picker = await evaluate(`(() => {
  const sels = Array.from(document.querySelectorAll('select'));
  const listSel = sels.find(s => Array.from(s.options).some(o => (o.textContent||'').includes('No list')));
  return listSel ? { value: listSel.value, hasNoList: true } : { hasNoList: false };
})()`);
check('"No list" renders as the selected list when none is stored',
  picker && picker.hasNoList === true && picker.value === '', JSON.stringify(picker));

await evaluate(`document.getElementById('coreswift-sync-save').click()`);
await sleep(2000);
const noListSent = lastSyncPut || {};
check('Save with "No list" sends list_id exactly ""',
  noListSent.list_id === '', JSON.stringify({ list_id: noListSent.list_id }));
const noListText = await evaluate(`(document.body.innerText||'').match(/Lead sync is [^\\n]*/)?.[0] || ''`);
check('Save with "No list" reads a success back (not a refusal)',
  /Lead sync is/.test(noListText) && /field rule/.test(noListText), noListText);

const errors = await evaluate(`(window.__errs||[]).length`);
console.log('page JS errors captured:', errors === undefined ? 'n/a' : errors);

ws.close();
chrome.kill('SIGKILL');
server.close();
console.log('');
if (failures.length) { console.log(`RESULT: FAIL (${failures.length}): ${failures.join(', ')}`); process.exit(1); }
console.log('RESULT: PASS — the served console renders and operates the CoreSwift field-mapping editor');
