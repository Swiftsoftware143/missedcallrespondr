#!/usr/bin/env node
// Acceptance instrument for the inbound-text keyword filter + placeholder-defaults editor
// (kanban t_87fed105). Re-runnable:  node scripts/verify-campaign-keyword-console.mjs
//
// Serves the PUBLISHED bytes from the served root, answers the API the campaign screens call
// with an inbound-text campaign fixture (no live data touched), opens the console's real
// Campaign Builder screen in Chromium and drives it as a workspace user:
//   1. the keyword chip list and the placeholder-defaults card render for an inbound-text campaign;
//   2. adding keywords (comma list), removing a chip, editing defaults and editing copy;
//   3. Save posts trigger_keywords + vars + flow through the same PUT the console always uses;
//   4. reload reads the saved keywords and defaults straight back from the campaign;
//   5. the console reports no page errors.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

const ROOT = process.env.MCR_SERVED_ROOT || '/opt/swift/nginx/www-app/missedcall';
const SHOT = process.env.MCR_SHOT || '';
const failures = [];
const check = (name, ok, detail = '') => {
  console.log((ok ? 'PASS ' : 'FAIL ') + name + (detail ? ' -- ' + detail : ''));
  if (!ok) failures.push(name);
};

const TID = 't1';
const CAMPAIGN = {
  id: 'c1',
  tenant_id: TID,
  name: 'Keyword campaign',
  status: 'draft',
  vars: {},
  flow: {
    trigger: 'inbound_text',
    trigger_keywords: [],
    nodes: [
      { id: 'start_1', type: 'start', label: 'Someone texts first', x: 40, y: 40 },
      { id: 'send_sms_1', type: 'send_sms', label: 'Answer', x: 40, y: 200, text: 'Thanks for texting {business}! Reply YES or NO.' },
      { id: 'end_1', type: 'end', label: 'Done', x: 360, y: 200 },
    ],
    edges: [
      { from: 'start_1', port: 'next', to: 'send_sms_1' },
      { from: 'send_sms_1', port: 'next', to: 'end_1' },
    ],
  },
};
const TOTALS = { missed_calls: 0, people: 0, calls_answered: 0, texts_sent: 0, texts_held_quiet_hours: 0, texts_blocked: 0, reply_rate: 0, people_replied: 0, yes: 0, no: 0, no_match: 0, no_reply: 0, booked: 0, booking_rate: 0, times_offered: 0, voicemails: 0, menu_presses: 0, menu_no_key: 0, receptionist_minutes: 0, transferred: 0, call_minutes: 0, credits: 0 };
const ANALYTICS = { totals: TOTALS, previous: TOTALS, by_day: [], costs: [], missed_by_hour: Array.from({ length: 7 }, () => Array(24).fill(0)), menu_keys: {}, splits: [], campaigns: [], schedule_slots: [] };
const NODE_TYPES = ['start', 'play_recording', 'menu', 'capture_voicemail', 'transfer', 'receptionist', 'hangup', 'send_sms', 'wait_for_reply', 'offer_times', 'send_booking_link', 'offer_callback', 'notify_owner', 'owner_summary', 'close_lead', 'split_test', 'schedule', 'wait', 'end'];
let lastSave = null;

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  const p = url.pathname;
  const json = (code, body) => {
    res.writeHead(code, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify(body));
  };
  if (p.startsWith('/api/v1/') || p.startsWith('/respondr/app/')) {
    let raw = '';
    req.on('data', (c) => (raw += c));
    req.on('end', () => {
      const api = p.replace(/^\/api\/v1/, '');
      if (api === '/auth/me') return json(200, { id: 'u1', email: 'probe@swiftsoftware.dev', name: 'Probe Operator', tenant_id: TID, account_id: TID, role: 'account_owner', plan_name: 'Probe', business_domain: 'probe.example' });
      if (api === '/voice-text/features') return json(200, { use_enabled: true, capabilities: ['campaign_templates', 'campaign_flows', 'campaign_switching', 'split_testing'].map((key) => ({ key, on: true })) });
      if (api === '/telnyx/numbers') return json(200, { numbers: [{ phone_number: '+130****0100' }] });
      if (api === '/workspaces') return json(200, { workspaces: [{ id: 'w1', name: 'Probe', is_default: true }] });
      const base = `/respondr/app/tenants/${TID}`;
      if (p.startsWith(base)) {
        const rest = p.slice(base.length);
        if (rest === '/node-types') return json(200, { nodes: NODE_TYPES.map((type) => ({ type, name: type, available: true, needs: null, voice: false })) });
        if (rest.startsWith('/analytics')) return json(200, ANALYTICS);
        if (rest === '/campaigns') return json(200, [{ id: 'c1', name: CAMPAIGN.name, status: CAMPAIGN.status }]);
        if (rest === '/campaigns/c1/status' && req.method === 'PUT') return json(200, { status: JSON.parse(raw || '{}').status || 'live' });
        if (rest === '/campaigns/c1' && req.method === 'PUT') {
          lastSave = JSON.parse(raw || '{}');
          if (lastSave.flow) CAMPAIGN.flow = lastSave.flow;
          if (lastSave.name) CAMPAIGN.name = lastSave.name;
          if (lastSave.vars) CAMPAIGN.vars = lastSave.vars;
          return json(200, { campaign: CAMPAIGN, problems: [] });
        }
        if (rest === '/campaigns/c1') return json(200, { campaign: CAMPAIGN, problems: [] });
        if (rest === '/flows/validate' && req.method === 'POST') return json(200, { problems: [] });
        return json(200, {});
      }
      return json(200, {});
    });
    return;
  }
  let rel = p === '/' ? '/index.html' : p;
  if (rel === '/dashboard') rel = '/dashboard/index.html';
  const file = path.join(ROOT, rel);
  if (!file.startsWith(ROOT) || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
    res.writeHead(404);
    res.end('not found');
    return;
  }
  const ext = path.extname(file);
  const type = ext === '.html' ? 'text/html; charset=utf-8' : ext === '.js' ? 'text/javascript' : ext === '.css' ? 'text/css' : ext === '.svg' ? 'image/svg+xml' : 'application/octet-stream';
  res.writeHead(200, { 'Content-Type': type });
  res.end(fs.readFileSync(file));
});

const port = await new Promise((r) => server.listen(0, '127.0.0.1', () => r(server.address().port)));
console.log(`stub serving served-root bytes on http://127.0.0.1:${port}`);

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mcr-kw-chromium-'));
const chrome = spawn('/usr/bin/chromium', ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--hide-scrollbars', '--remote-debugging-port=0', `--user-data-dir=${dataDir}`, '--window-size=1500,1400', 'about:blank'], { stdio: 'ignore' });
const devtools = path.join(dataDir, 'DevToolsActivePort');
for (let i = 0; i < 100 && !fs.existsSync(devtools); i++) await sleep(100);
if (!fs.existsSync(devtools)) {
  console.log('FAIL chromium did not start');
  process.exit(1);
}
const wsPort = fs.readFileSync(devtools, 'utf8').split('\n')[0].trim();
const targets = await (await fetch(`http://127.0.0.1:${wsPort}/json/list`)).json();
const page = targets.find((t) => t.type === 'page');
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((res, rej) => {
  ws.onopen = res;
  ws.onerror = rej;
});
let id = 0;
const pending = new Map();
const consoleErrors = [];
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
    return;
  }
  if (msg.method === 'Runtime.exceptionThrown') consoleErrors.push('exception: ' + (msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text || '').slice(0, 240));
  if (msg.method === 'Runtime.consoleAPICalled' && msg.params.type === 'error') consoleErrors.push('console.error: ' + msg.params.args.map((a) => a.value ?? a.description ?? '').join(' ').slice(0, 240));
};
const send = (method, params = {}) =>
  new Promise((res) => {
    const mid = ++id;
    pending.set(mid, res);
    ws.send(JSON.stringify({ id: mid, method, params }));
  });
const evaluate = async (expr) => {
  const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true });
  if (r.result && r.result.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails).slice(0, 500));
  return r.result && r.result.result ? r.result.result.value : undefined;
};
const openBuilder = async () => {
  await send('Page.navigate', { url: `http://127.0.0.1:${port}/dashboard/index.html` });
  await sleep(4000);
  const nav = await evaluate(`(() => { const b = Array.from(document.querySelectorAll('button.nav-item')).find((x) => (x.textContent || '').includes('Campaign Builder')); if (!b) return false; b.click(); return true; })()`);
  await sleep(3000);
  return nav;
};
await send('Page.enable');
await send('Runtime.enable');
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: `try { sessionStorage.setItem('mc_token','probe-token'); sessionStorage.setItem('mc_user', JSON.stringify({ account_id: '${TID}', tenant_id: '${TID}', id: 'u1', name: 'Probe Operator', email: 'probe@swiftsoftware.dev' })); } catch (e) {}`,
});

check('Campaign Builder opens', (await openBuilder()) === true);
const view0 = await evaluate(`(() => ({
  keywordsShown: !!document.querySelector('#vt-keyword-filter'),
  chips: Array.from(document.querySelectorAll('#vt-keyword-chips .chip')).map((e) => e.textContent.replace(/\\s*×\\s*$/, '').trim()),
  defaults: Array.from(document.querySelectorAll('#vt-placeholder-defaults input')).map((i) => i.value),
  defaultsCount: document.querySelectorAll('#vt-placeholder-defaults input').length,
  buttons: Array.from(document.querySelectorAll('#vt-keyword-chips button')).map((b) => b.textContent.trim()),
}))()`);
check('inbound-text campaign shows the keyword filter card', view0.keywordsShown === true && view0.chips.length === 0, JSON.stringify(view0));
check('placeholder-defaults card has one box per placeholder (9)', view0.defaultsCount === 9, JSON.stringify(view0.defaults));
check('Add keyword control is present', view0.buttons.includes('Add keyword'), JSON.stringify(view0.buttons));

// Add keywords as a comma list, then remove one chip.
const added = await evaluate(`(() => {
  const wrap = document.querySelector('#vt-keyword-chips');
  const input = wrap.querySelector('input');
  input.value = 'GUIDE, price list';
  Array.from(wrap.querySelectorAll('button')).find((b) => b.textContent.trim() === 'Add keyword').click();
  return Array.from(wrap.querySelectorAll('.chip')).map((e) => e.textContent.replace(/\\s*×\\s*$/, '').trim());
})()`);
check('keyword chips added from a comma list', added.length === 2 && added[0] === 'GUIDE' && added[1] === 'price list', JSON.stringify(added));
const removed = await evaluate(`(() => {
  const chip = document.querySelector('#vt-keyword-chips .chip');
  chip.querySelector('button').click();
  return Array.from(document.querySelectorAll('#vt-keyword-chips .chip')).map((e) => e.textContent.replace(/\\s*×\\s*$/, '').trim());
})()`);
check('a chip can be removed', removed.length === 1 && removed[0] === 'price list', JSON.stringify(removed));

// Edit a placeholder default the way a workspace user would type it.
await evaluate(`(() => {
  const box = Array.from(document.querySelectorAll('#vt-placeholder-defaults > div > div')).find((d) => d.querySelector('label') && d.querySelector('label').textContent.includes('{service}'));
  const input = box.querySelector('input');
  input.value = 'water heater repair';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  return true;
})()`);

// Edit the campaign copy (node text) in the inspector.
await evaluate(`(() => {
  const t = document.querySelector('.fc-node[data-id="send_sms_1"] .fc-title');
  const r = t.getBoundingClientRect();
  return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
})()`);
const clickBox = async () => {
  const c = await evaluate(`(() => { const t = document.querySelector('.fc-node[data-id="send_sms_1"] .fc-title'); const r = t.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: c.x, y: c.y, button: 'none', buttons: 0 });
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: c.x, y: c.y, button: 'left', buttons: 1, clickCount: 1 });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: c.x, y: c.y, button: 'left', buttons: 0, clickCount: 1 });
  await sleep(400);
};
await clickBox();
await evaluate(`(() => { const ta = document.querySelector('.inspector textarea'); ta.value = 'Thanks for texting {business}! Want a price on {service}? Reply YES or NO.'; ta.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
await sleep(300);

// Save through the real button.
const saveBtn = await evaluate(`(() => { const b = document.querySelector('.page button.primary'); const r = b.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: saveBtn.x, y: saveBtn.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: saveBtn.x, y: saveBtn.y, button: 'left', buttons: 0, clickCount: 1 });
await sleep(1500);
const savedNode = lastSave && lastSave.flow ? lastSave.flow.nodes.find((n) => n.id === 'send_sms_1') : null;
check('Save posts trigger_keywords', !!lastSave && JSON.stringify(lastSave.flow.trigger_keywords) === JSON.stringify(['price list']), JSON.stringify(lastSave && lastSave.flow && lastSave.flow.trigger_keywords));
check('Save posts the placeholder default', !!lastSave && lastSave.vars && lastSave.vars.service === 'water heater repair', JSON.stringify(lastSave && lastSave.vars));
check('Save posts the edited copy', !!savedNode && savedNode.text.includes('Want a price on {service}?'), JSON.stringify(savedNode && savedNode.text));

// Reload: the saved keywords, defaults and copy read back from the campaign.
await openBuilder();
const view1 = await evaluate(`(() => ({
  chips: Array.from(document.querySelectorAll('#vt-keyword-chips .chip')).map((e) => e.textContent.replace(/\\s*×\\s*$/, '').trim()),
  service: (Array.from(document.querySelectorAll('#vt-placeholder-defaults > div > div')).find((d) => d.querySelector('label') && d.querySelector('label').textContent.includes('{service}')) || { querySelector: () => null }).querySelector('input')?.value ?? null,
  copy: (document.querySelector('.fc-node[data-id="send_sms_1"] .fc-line') || {}).textContent || '',
}))()`);
check('reload reads the keyword back', view1.chips.length === 1 && view1.chips[0] === 'price list', JSON.stringify(view1.chips));
check('reload reads the placeholder default back', view1.service === 'water heater repair', String(view1.service));
check('reload reads the edited copy back on the canvas', view1.copy.startsWith('Thanks for texting {business}! Want a p'), view1.copy);

if (SHOT) {
  const shot = await send('Page.captureScreenshot', { format: 'png' });
  if (shot.result && shot.result.data) fs.writeFileSync(SHOT, Buffer.from(shot.result.data, 'base64'));
  console.log('screenshot ' + SHOT);
}
check('console reported no page errors', consoleErrors.length === 0, JSON.stringify(consoleErrors.slice(0, 5)));
ws.close();
chrome.kill();
server.close();
console.log(failures.length ? `FAILURES: ${failures.join(' | ')}` : 'ALL PASS');
process.exit(failures.length ? 1 : 0);
