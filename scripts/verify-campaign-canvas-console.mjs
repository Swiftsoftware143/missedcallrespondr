#!/usr/bin/env node
// Acceptance instrument for the MissedCall Respondr campaign builder canvas (kanban t_7f87f196).
// Re-runnable:  node scripts/verify-campaign-canvas-console.mjs      (needs chromium)
//
// Serves the PUBLISHED bytes from the served root, answers the API the campaign screens call
// with fixtures (no live data touched), injects a session token the way an operator's login
// would, opens the console's real Campaign Builder screen and drives the canvas in Chromium:
//   1. the builder draws with the fleet-shared block-map module (fc-node / fc-port / fc-edge,
//      host.flow-canvas, shared css loaded → a real box height), quickCheck problems outlined;
//   2. click a box → the same inspector, edit its words → the box lines follow;
//   3. drag a box → save posts the new position;
//   4. drag an output chip onto a box → a new line, saved through the same path;
//   5. palette drop adds a step; ✕ / Delete remove one (Start is not deletable);
//   6. pick a line and press Delete → the line goes;
//   7. Fit to screen works and the console reports no errors.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';

const ROOT = process.env.MCR_SERVED_ROOT || '/opt/swift/nginx/www-app/missedcall';
const failures = [];
const check = (name, ok, detail = '') => {
  console.log((ok ? 'PASS ' : 'FAIL ') + name + (detail ? ' -- ' + detail : ''));
  if (!ok) failures.push(name);
};

const TID = 't1';
const FLOW = {
  trigger: 'missed_call',
  nodes: [
    { id: 'start_1', type: 'start', label: 'When a call is missed', x: 40, y: 40 },
    { id: 'send_sms_1', type: 'send_sms', label: 'Text them back', x: 40, y: 200, text: 'Hi {business}, sorry we missed you. Can we help?' },
    { id: 'wait_for_reply_1', type: 'wait_for_reply', label: 'Wait for YES / NO', x: 360, y: 380, yes_words: ['yes'], no_words: ['no'], wait_hours: 48 },
    { id: 'close_lead_1', type: 'close_lead', label: 'Close as not interested', x: 40, y: 560, reason: 'said no' },
    { id: 'end_1', type: 'end', label: 'Done', x: 360, y: 560 },
  ],
  edges: [
    { from: 'start_1', port: 'next', to: 'send_sms_1' },
    { from: 'send_sms_1', port: 'next', to: 'wait_for_reply_1' },
    { from: 'wait_for_reply_1', port: 'yes', to: 'end_1' },
    { from: 'wait_for_reply_1', port: 'no', to: 'close_lead_1' },
  ],
};
const PROBLEMS = [{ node: 'wait_for_reply_1', message: "output no_match isn't connected", error: true }];
// The console lands on Campaign Analytics before the builder is opened; give it an empty
// dashboard so the analytics screen paints cleanly (no zeros claimed, no live data).
const TOTALS = { missed_calls: 0, people: 0, calls_answered: 0, texts_sent: 0, texts_held_quiet_hours: 0, texts_blocked: 0, reply_rate: 0, people_replied: 0, yes: 0, no: 0, no_match: 0, no_reply: 0, booked: 0, booking_rate: 0, times_offered: 0, voicemails: 0, menu_presses: 0, menu_no_key: 0, receptionist_minutes: 0, transferred: 0, call_minutes: 0, credits: 0 };
const ANALYTICS = { totals: TOTALS, previous: TOTALS, by_day: [], costs: [], missed_by_hour: Array.from({ length: 7 }, () => Array(24).fill(0)), menu_keys: {}, splits: [], campaigns: [], schedule_slots: [] };
const NODE_TYPES = ['start', 'play_recording', 'menu', 'capture_voicemail', 'transfer', 'receptionist', 'hangup', 'send_sms', 'wait_for_reply', 'offer_times', 'send_booking_link', 'offer_callback', 'notify_owner', 'owner_summary', 'close_lead', 'split_test', 'schedule', 'wait', 'end'];
let lastSave = null;
let validates = 0;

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
      if (api === '/voice-text/features') {
        return json(200, {
          use_enabled: true,
          capabilities: ['campaign_templates', 'campaign_flows', 'campaign_switching', 'split_testing'].map((key) => ({ key, on: true })),
        });
      }
      if (api === '/telnyx/numbers') return json(200, { numbers: [{ phone_number: '+13055550100' }] });
      if (api === '/workspaces') return json(200, { workspaces: [{ id: 'w1', name: 'Probe', is_default: true }] });
      const base = `/respondr/app/tenants/${TID}`;
      if (p.startsWith(base)) {
        const rest = p.slice(base.length);
        if (rest === '/node-types') return json(200, { nodes: NODE_TYPES.map((type) => ({ type, name: type, available: true, needs: null, voice: false })) });
        if (rest.startsWith('/analytics')) return json(200, ANALYTICS);
        if (rest === '/campaigns') return json(200, [{ id: 'c1', name: 'Probe campaign', status: 'draft' }]);
        if (rest === '/campaigns/c1/status' && req.method === 'PUT') return json(200, { status: JSON.parse(raw || '{}').status || 'live' });
        if (rest === '/campaigns/c1' && req.method === 'PUT') {
          try {
            lastSave = JSON.parse(raw || '{}');
          } catch (e) {
            lastSave = { parseError: String(e) };
          }
          return json(200, { campaign: { id: 'c1', name: 'Probe campaign', status: 'draft', flow: lastSave.flow }, problems: [] });
        }
        if (rest === '/campaigns/c1') return json(200, { campaign: { id: 'c1', name: 'Probe campaign', status: 'draft', flow: FLOW }, problems: PROBLEMS });
        if (rest === '/flows/validate' && req.method === 'POST') {
          validates++;
          return json(200, { problems: [] });
        }
        return json(200, {});
      }
      return json(200, {});
    });
    return;
  }
  // static: the PUBLISHED bytes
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

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mcr-canvas-chromium-'));
const chrome = spawn('/usr/bin/chromium', ['--headless=new', '--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage', '--hide-scrollbars', '--remote-debugging-port=0', `--user-data-dir=${dataDir}`, '--window-size=1500,1100', 'about:blank'], { stdio: 'ignore' });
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
const httpErrors = [];
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
    return;
  }
  if (msg.method === 'Runtime.exceptionThrown') consoleErrors.push('exception: ' + (msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text || '').slice(0, 240));
  if (msg.method === 'Runtime.consoleAPICalled' && msg.params.type === 'error') consoleErrors.push('console.error: ' + msg.params.args.map((a) => a.value ?? a.description ?? '').join(' ').slice(0, 240));
  if (msg.method === 'Log.entryAdded' && msg.params.entry.level === 'error') consoleErrors.push('log: ' + (msg.params.entry.text || '').slice(0, 240));
  if (msg.method === 'Network.responseReceived' && msg.params.response.status >= 400) httpErrors.push(`${msg.params.response.status} ${msg.params.response.url}`);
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
const mouse = async (type, x, y, buttons) => send('Input.dispatchMouseEvent', { type, x, y, button: type === 'mouseMoved' ? 'none' : 'left', buttons: buttons ?? 0, clickCount: type === 'mouseMoved' ? 0 : 1 });
const clickAt = async (x, y) => {
  await mouse('mouseMoved', x, y, 0);
  await mouse('mousePressed', x, y, 1);
  await mouse('mouseReleased', x, y, 0);
  await sleep(250);
};
const dragTo = async (from, to) => {
  await mouse('mouseMoved', from.x, from.y, 0);
  await mouse('mousePressed', from.x, from.y, 1);
  for (let i = 1; i <= 8; i++) {
    await mouse('mouseMoved', from.x + ((to.x - from.x) * i) / 8, from.y + ((to.y - from.y) * i) / 8, 1);
    await sleep(40);
  }
  await mouse('mouseReleased', to.x, to.y, 0);
  await sleep(300);
};
const centerOf = async (sel) =>
  evaluate(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) return null; const r = e.getBoundingClientRect(); if (!r.width && !r.height) return null; return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
const counts = async () =>
  evaluate(`({
    nodes: document.querySelectorAll('.fc-node').length,
    ports: document.querySelectorAll('.fc-port').length,
    edges: document.querySelectorAll('.fc-edge').length,
    bad: Array.from(document.querySelectorAll('.fc-node-bad')).map((e) => e.dataset.id),
    sel: Array.from(document.querySelectorAll('.fc-node-sel')).map((e) => e.dataset.id),
    status: Array.from(document.querySelectorAll('.page .row .chip')).map((e) => e.textContent).filter(Boolean),
  })`);

await send('Page.enable');
await send('Runtime.enable');
await send('Log.enable');
await send('Network.enable');
await send('Page.addScriptToEvaluateOnNewDocument', {
  source: `try { sessionStorage.setItem('mc_token','probe-token'); sessionStorage.setItem('mc_user', JSON.stringify({ account_id: '${TID}', tenant_id: '${TID}', id: 'u1', name: 'Probe Operator', email: 'probe@swiftsoftware.dev' })); } catch (e) {}`,
});
await send('Page.navigate', { url: `http://127.0.0.1:${port}/dashboard/index.html` });
await sleep(4500);
const shot0 = await send('Page.captureScreenshot', { format: 'png' });
if (shot0.result && shot0.result.data && process.env.MCR_SHOT_ANALYTICS) fs.writeFileSync(process.env.MCR_SHOT_ANALYTICS, Buffer.from(shot0.result.data, 'base64'));

const navClicked = await evaluate(`(() => {
  const b = Array.from(document.querySelectorAll('button.nav-item')).find((x) => (x.textContent || '').includes('Campaign Builder'));
  if (!b) return { ok: false, items: Array.from(document.querySelectorAll('button.nav-item')).map((x) => (x.textContent || '').trim()).slice(0, 40) };
  b.click();
  return { ok: true };
})()`);
check('Campaign Builder nav item clicked', navClicked && navClicked.ok === true, JSON.stringify(navClicked && navClicked.items || ''));
await sleep(3500);

// 1. the shared block-map canvas is what draws the campaign flow
const shared = await evaluate(`(async () => {
  const host = document.querySelector('.canvas-wrap');
  const svg = host && host.querySelector('svg');
  const mod = await import('/dashboard/modules/campaigns/shared/flow-canvas.js');
  const cs = host ? getComputedStyle(host) : null;
  const svgcs = svg ? getComputedStyle(svg) : null;
  return {
    hostClass: host ? host.className : '',
    hasSvg: !!svg,
    version: mod.FLOW_CANVAS_VERSION,
    height: host ? Math.round(host.getBoundingClientRect().height) : 0,
    width: host ? Math.round(host.getBoundingClientRect().width) : 0,
    position: cs ? cs.position : '',
    bg: cs ? cs.backgroundImage : '',
    builderDisplay: document.querySelector('.rsp .builder') ? getComputedStyle(document.querySelector('.rsp .builder')).display : '',
    emptyShown: document.querySelector('.fc-empty') ? document.querySelector('.fc-empty').style.display : 'missing',
    svgFont: svgcs ? svgcs.display : '',
    titleTexts: Array.from(document.querySelectorAll('.fc-title')).map((t) => t.textContent),
    subTexts: Array.from(document.querySelectorAll('.fc-sub')).map((t) => t.textContent),
  };
})()`);
const c0 = await counts();
check('shared module draws the campaign flow (fc-node boxes)', c0.nodes === 5 && c0.ports === 7 && c0.edges === 4, JSON.stringify(c0));
check('FLOW_CANVAS_VERSION 1.0.0 served in the app copy', shared.version === '1.0.0', String(shared.version));
check('canvas host is the shared .flow-canvas with a real box', /flow-canvas/.test(shared.hostClass) && shared.height > 300 && shared.width > 400, JSON.stringify({ h: shared.height, w: shared.width }));
check('shared canvas css is loaded (cream dot canvas, relative host)', shared.position === 'relative' && /radial-gradient/.test(shared.bg) && shared.svgFont === 'block', JSON.stringify({ position: shared.position, bg: shared.bg }));
check('respondr-ui.css is linked in the console (builder grid + .rsp styles)', shared.builderDisplay === 'grid', String(shared.builderDisplay));
check('box titles/subtitles come from the campaign vocabulary', shared.titleTexts.includes('Text them back') && shared.subTexts.some((t) => t.includes('Send text') && t.includes('send_sms_1')), JSON.stringify(shared.titleTexts));
check('quickCheck problems are outlined on the canvas', c0.bad.length === 1 && c0.bad[0] === 'wait_for_reply_1', JSON.stringify(c0.bad));

// 2. select a box → the existing inspector; edit words → box lines follow
const smsBox = await centerOf('.fc-node[data-id="send_sms_1"] .fc-title');
await clickAt(smsBox.x, smsBox.y);
await sleep(500);
const insp = await evaluate(`(() => {
  const ins = document.querySelector('.inspector');
  const ta = ins ? ins.querySelector('textarea') : null;
  const tools = Array.from(document.querySelectorAll('.fc-tool')).map((t) => t.dataset.tool + ':' + t.dataset.node);
  return { h3: ins ? (ins.querySelector('h3') || {}).textContent : '', ta: ta ? ta.value : null, tools, sel: Array.from(document.querySelectorAll('.fc-node-sel')).map((e) => e.dataset.id) };
})()`);
check('clicking a box selects it and opens the inspector', insp.sel.join() === 'send_sms_1' && insp.h3 === 'Send text' && typeof insp.ta === 'string' && insp.ta.includes('sorry we missed you'), JSON.stringify(insp));
check('the delete toolbar shows on a selected box (✕)', insp.tools.includes('delete:send_sms_1'), JSON.stringify(insp.tools));
const edited = await evaluate(`(() => {
  const ta = document.querySelector('.inspector textarea');
  ta.value = 'Edited from the inspector';
  ta.dispatchEvent(new Event('input', { bubbles: true }));
  return true;
})()`);
await sleep(500);
const lineTexts = await evaluate(`Array.from(document.querySelectorAll('.fc-node[data-id="send_sms_1"] .fc-line')).map((t) => t.textContent)`);
check('editing in the inspector redraws the box', edited === true && lineTexts.includes('Edited from the inspector'), JSON.stringify(lineTexts));

// 3. drag a box → save posts the new position
const before = await evaluate(`(() => { const t = document.querySelector('.fc-node[data-id="send_sms_1"]'); const m = t.getAttribute('transform').match(/translate\\(([-0-9.]+),([-0-9.]+)\\)/); return { x: Number(m[1]), y: Number(m[2]) }; })()`);
const smsHead = await centerOf('.fc-node[data-id="send_sms_1"] .fc-title');
await dragTo(smsHead, { x: smsHead.x + 70, y: smsHead.y + 50 });
const after = await evaluate(`(() => { const t = document.querySelector('.fc-node[data-id="send_sms_1"]'); const m = t.getAttribute('transform').match(/translate\\(([-0-9.]+),([-0-9.]+)\\)/); return { x: Number(m[1]), y: Number(m[2]) }; })()`);
check('dragging a box moves it on the canvas', after.x !== before.x || after.y !== before.y, JSON.stringify({ before, after }));
const saveBtn = await centerOf('.page button.primary');
await clickAt(saveBtn.x, saveBtn.y);
await sleep(1500);
const savedNode = lastSave && lastSave.flow ? lastSave.flow.nodes.find((n) => n.id === 'send_sms_1') : null;
check('Save posts the dropped position and the edited words', !!savedNode && (savedNode.x !== 40 || savedNode.y !== 200) && savedNode.text === 'Edited from the inspector', JSON.stringify(savedNode));

// 4. drag an output chip onto a box → a new line
const portNoMatch = await centerOf('.fc-node[data-id="wait_for_reply_1"] .fc-port[data-port="no_match"] .fc-port-hit');
const endBox = await centerOf('.fc-node[data-id="end_1"] .fc-box');
await dragTo(portNoMatch, { x: endBox.x, y: endBox.y - 10 });
await sleep(500);
const connected = await evaluate(`(() => {
  const p = document.querySelector('.fc-edge[data-from="wait_for_reply_1"][data-port="no_match"]');
  return { ok: !!p, to: p ? p.dataset.to : null, edges: document.querySelectorAll('.fc-edge').length, status: Array.from(document.querySelectorAll('.page .row .chip')).map((e) => e.textContent) };
})()`);
check('dragging an output chip onto a box connects that output', connected.ok && connected.to === 'end_1', JSON.stringify(connected));
check('a canvas edit marks the campaign unsaved', connected.status.includes('Unsaved changes'), JSON.stringify(connected.status));

// 5. palette drop adds a step
const added = await evaluate(`(() => {
  const host = document.querySelector('.canvas-wrap');
  const r = host.getBoundingClientRect();
  const dt = new DataTransfer();
  dt.setData('text/respondr-node', 'wait');
  const x = r.x + 250, y = r.y + 120;
  host.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, clientX: x, clientY: y, dataTransfer: dt }));
  host.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, clientX: x, clientY: y, dataTransfer: dt }));
  return true;
})()`);
await sleep(600);
const c1 = await counts();
const addedNode = await evaluate(`(() => { const g = document.querySelector('.fc-node[data-id="wait_1"]'); return g ? { title: g.querySelector('.fc-title').textContent, ports: Array.from(g.querySelectorAll('.fc-port')).map((p) => p.dataset.port), sel: document.querySelectorAll('.fc-node-sel').length, h3: (document.querySelector('.inspector h3') || {}).textContent } : null; })()`);
check('a step dropped from the palette lands on the canvas and opens in the inspector', added === true && c1.nodes === 6 && !!addedNode && addedNode.sel === 1 && addedNode.h3 === 'Wait', JSON.stringify({ nodes: c1.nodes, addedNode }));

// 6. delete a box with Delete / with the ✕ toolbar; Start is not deletable
const startBox = await centerOf('.fc-node[data-id="start_1"] .fc-title');
await clickAt(startBox.x, startBox.y);
await sleep(400);
const startTools = await evaluate(`({ tools: Array.from(document.querySelectorAll('.fc-tool')).map((t) => t.dataset.tool), removeBtn: Array.from(document.querySelectorAll('.inspector button')).map((b) => b.textContent) })`);
check('Start is not deletable (no ✕ toolbar, no Remove this step)', startTools.tools.length === 0 && !startTools.removeBtn.some((t) => /Remove this step/.test(t)), JSON.stringify(startTools));

const waitBox = await centerOf('.fc-node[data-id="wait_1"] .fc-title');
await clickAt(waitBox.x, waitBox.y);
await sleep(400);
const delTool = await centerOf('.fc-node[data-id="wait_1"] .fc-tool[data-tool="delete"]');
if (delTool) await clickAt(delTool.x, delTool.y);
await sleep(500);
const c2 = await counts();
check('the ✕ toolbar on the selected box deletes it', c1.nodes === 6 && c2.nodes === 5 && !(await evaluate(`!!document.querySelector('.fc-node[data-id="wait_1"]')`)), JSON.stringify({ before: c1.nodes, after: c2.nodes }));

const closeBox = await centerOf('.fc-node[data-id="close_lead_1"] .fc-title');
await clickAt(closeBox.x, closeBox.y);
await sleep(400);
const beforeC = await counts();
await evaluate(`(() => { const svg = document.querySelector('.canvas-wrap svg'); svg.focus(); svg.dispatchEvent(new KeyboardEvent('keydown', { key: 'Delete', bubbles: true })); return true; })()`);
await sleep(600);
const c3 = await counts();
check('Delete key removes the selected box and its lines', c3.nodes === beforeC.nodes - 1 && c3.edges === beforeC.edges - 1, JSON.stringify({ before: beforeC, after: c3 }));

// 7. pick a line and press Delete
const beforeEdge = await evaluate(`document.querySelectorAll('.fc-edge').length`);
await evaluate(`(() => {
  const p = document.querySelector('.fc-edge[data-from="send_sms_1"][data-port="next"]');
  const r = p.getBoundingClientRect();
  const o = { bubbles: true, cancelable: true, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, pointerId: 7, button: 0 };
  p.dispatchEvent(new PointerEvent('pointerdown', o));
  window.dispatchEvent(new PointerEvent('pointerup', o));
  return true;
})()`);
await sleep(300);
const picked = await evaluate(`Array.from(document.querySelectorAll('.fc-edge-on')).map((p) => p.dataset.from + '|' + p.dataset.port + '|' + p.dataset.to)`);
await evaluate(`(() => { const svg = document.querySelector('.canvas-wrap svg'); svg.focus(); svg.dispatchEvent(new KeyboardEvent('keydown', { key: 'Delete', bubbles: true })); return true; })()`);
await sleep(500);
const afterEdge = await evaluate(`({ edges: document.querySelectorAll('.fc-edge').length, gone: !document.querySelector('.fc-edge[data-from="send_sms_1"][data-port="next"]') })`);
check('a line can be picked and removed with Delete, as before', picked.includes('send_sms_1|next|wait_for_reply_1') && afterEdge.edges === beforeEdge - 1 && afterEdge.gone, JSON.stringify({ picked, beforeEdge, afterEdge }));

// 8. Fit to screen + key 0
const fitBtn = await evaluate(`(() => { const b = Array.from(document.querySelectorAll('.page button')).find((x) => x.textContent === 'Fit to screen'); if (!b) return null; b.click(); return true; })()`);
await sleep(400);
const fitState = await evaluate(`(() => { const g = document.querySelector('.canvas-wrap svg > g'); return g ? g.getAttribute('transform') : ''; })()`);
await evaluate(`(() => { const svg = document.querySelector('.canvas-wrap svg'); svg.dispatchEvent(new KeyboardEvent('keydown', { key: '0', bubbles: true })); return true; })()`);
await sleep(400);
const zeroState = await evaluate(`(() => { const g = document.querySelector('.canvas-wrap svg > g'); return g ? g.getAttribute('transform') : ''; })()`);
check('Fit to screen (and key 0) re-fits the whole flow', fitBtn === true && fitState.includes('scale(') && zeroState.includes('scale('), JSON.stringify({ fitState, zeroState }));
const visible = await evaluate(`(() => { const host = document.querySelector('.canvas-wrap').getBoundingClientRect(); const nodes = Array.from(document.querySelectorAll('.fc-node')).map((g) => g.getBoundingClientRect()); return { inside: nodes.filter((r) => r.left >= host.left - 3 && r.right <= host.right + 3 && r.top >= host.top - 3 && r.bottom <= host.bottom + 3).length, total: nodes.length, host: { w: Math.round(host.width), h: Math.round(host.height) } }; })()`);
check('after Fit every box sits inside the canvas', visible.total > 0 && visible.inside === visible.total, JSON.stringify(visible));

// 9. the Check button still runs the server check with the canvas flow
const checkBtn = await evaluate(`(() => { const b = Array.from(document.querySelectorAll('.page button')).find((x) => x.textContent === 'Check'); if (!b) return false; b.click(); return true; })()`);
await sleep(900);
check('Check posts the canvas flow for validation', checkBtn === true && validates === 1, 'validates=' + validates);

// 10. no console errors, no failed requests
const shot = await send('Page.captureScreenshot', { format: 'png' });
if (shot.result && shot.result.data) fs.writeFileSync(process.env.MCR_SHOT || '/tmp/mcr-canvas-proof.png', Buffer.from(shot.result.data, 'base64'));
check('no console errors', consoleErrors.length === 0, JSON.stringify(consoleErrors.slice(0, 6)));
check('no failed requests', httpErrors.length === 0, JSON.stringify(httpErrors.slice(0, 6)));

console.log(failures.length ? `FAILED ${failures.length}: ${failures.join('; ')}` : 'ALL PASS');
try {
  chrome.kill('SIGKILL');
} catch (e) {}
server.close();
process.exit(failures.length ? 1 : 0);
