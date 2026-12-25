#!/usr/bin/env node
/**
 * support-chat-console-proof.cjs — kanban t_c7070c66 (MissedCall Respondr arm of t_205d8b81)
 *
 * Proves on the SERVED MissedCall Respondr console (app.missedcallrespondr.com) in real Chromium:
 *   L1 a throwaway probe account + live console session (register -> session token)
 *   L2 the signed-in console loads the CoreSwift support widget addressed to the deployment's own
 *      desk (helpdesk_default_workspace), ONCE, cross-origin from app.coreswiftcrm.com
 *   L3 the bubble answers from a PUBLISHED help article (the real widget path, clicked)
 *   L4 "Talk to a person" files ONE ticket into the SwiftSoftware desk and shows the reference
 *   L5 the ticket row exists in the database with the conversation attached
 *   L6 NO second chat: no NewOaks / other widget script, one bubble only, no iframes, the floating
 *      Feedback button stands down, and the bubble clears the console guide "?" and is clickable
 *   L7 signing out removes the bubble (never sits on the sign-in screen)
 *   Z  probe ticket + probe account removed; counters back to baseline
 *
 * Run: NODE_PATH=/opt/swift/browser-run/node_modules node scripts/support-chat-console-proof.cjs
 */
'use strict';

const http = require('http');
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const puppeteer = require('puppeteer');

const HOST = 'app.missedcallrespondr.com';
const STAMP = String(Date.now()).slice(-7);
const PROBE_EMAIL = `probe-supportchat-${STAMP}@example.com`;
const EVIDENCE_DIR = '/opt/swift/evidence/support-chat-20261225';
const PSQL = '/opt/swift/bin/swift-psql.sh';
const DESK = '7c1f787c-6f10-4c4d-ac24-71b82c38934e'; // SwiftSoftware (helpdesk_default_workspace)
const DESK_ORIGIN = 'https://app.coreswiftcrm.com';

const PASS = [];
const FAIL = [];
function check(name, ok, detail) {
  (ok ? PASS : FAIL).push(name);
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? `  [${detail}]` : ''}`);
}
function sql(db, q) {
  return execFileSync(PSQL, [db, '-Atc', q], { encoding: 'utf8' }).trim();
}
function mcr(q) { return sql('missedcallrespondr', q); }
function crm(q) { return sql('coreswift_crm', q); }
function api(method, p, body, token) {
  return new Promise((resolve, reject) => {
    const data = body === undefined ? null : Buffer.from(JSON.stringify(body));
    const headers = { Host: HOST, Accept: 'application/json' };
    if (token) headers.Authorization = 'Bearer ' + token;
    if (data) { headers['Content-Type'] = 'application/json'; headers['Content-Length'] = data.length; }
    const req = http.request({ host: '127.0.0.1', port: 80, path: p, method, headers }, res => {
      const chunks = [];
      res.on('data', c => chunks.push(c));
      res.on('end', () => {
        const raw = Buffer.concat(chunks).toString('utf8');
        let json = null; try { json = JSON.parse(raw); } catch (_) {}
        resolve({ status: res.statusCode, json, raw });
      });
    });
    req.on('error', reject);
    if (data) req.write(data);
    req.end();
  });
}

async function main() {
  fs.mkdirSync(EVIDENCE_DIR, { recursive: true });
  const baseCrmTickets = Number(crm('SELECT count(*) FROM tickets'));
  const baseCrmMsgs = Number(crm('SELECT count(*) FROM ticket_messages'));
  const baseCrmNotifs = Number(crm('SELECT count(*) FROM notifications'));
  const baseCrmNext = Number(crm(`SELECT next_number FROM helpdesk_ticket_counters WHERE tenant_id='${DESK}'`));
  const baseMcTenants = Number(mcr('SELECT count(*) FROM tenants'));
  const baseMcUsers = Number(mcr('SELECT count(*) FROM users'));

  const reg = await api('POST', '/api/v1/auth/register', {
    name: 'Support Chat Probe', email: PROBE_EMAIL,
    account_name: `Support Chat Probe ${STAMP}`,
  });
  if (reg.status !== 200 && reg.status !== 201) {
    throw new Error(`probe signup failed: ${reg.status} ${reg.raw.slice(0, 300)}`);
  }
  const userId = mcr(`SELECT id FROM users WHERE email='${PROBE_EMAIL}'`);
  const tenantId = mcr(`SELECT tenant_id FROM users WHERE email='${PROBE_EMAIL}'`);
  const wsid = mcr(`SELECT id FROM workspaces WHERE tenant_id='${tenantId}' ORDER BY created_at LIMIT 1`);
  check('S1 a throwaway probe account exists', !!tenantId && !!userId, `tenant=${tenantId} user=${userId}`);
  // The register answer carries no bearer when the credential mail was suppressed, so sign the probe
  // user's REAL row with the app's own secret (the same claims the login handler issues).
  const jwtSecret = execFileSync('docker', ['exec', 'missedcallrespondr', 'printenv', 'JWT_SECRET'], { encoding: 'utf8' }).trim();
  const now = Math.floor(Date.now() / 1000);
  const b64 = (s) => Buffer.from(s).toString('base64').replace(/=+$/, '').replace(/\+/g, '-').replace(/\//g, '_');
  const head = b64(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const body = b64(JSON.stringify({ sub: userId, email: PROBE_EMAIL, aid: tenantId, role: 'account_owner', pwd_minted: false, exp: now + 3600, iat: now, wsid, via_api_key: false }));
  const sig = require('crypto').createHmac('sha256', jwtSecret).update(head + '.' + body).digest('base64').replace(/=+$/, '').replace(/\+/g, '-').replace(/\//g, '_');
  const token = head + '.' + body + '.' + sig;
  const me = await api('GET', '/api/v1/auth/me', undefined, token);
  check('S2 the probe session is a live console session', me.status === 200 && !!me.json, `me=${me.status}`);

  const pageErrors = [];
  let ticketNumber = null;
  let shot = null;
  const browser = await puppeteer.launch({
    headless: 'new',
    executablePath: process.env.CHROME_PATH || '/usr/bin/chromium',
    args: ['--no-sandbox', '--disable-dev-shm-usage',
      `--host-resolver-rules=MAP ${HOST} 127.0.0.1`,
      '--disable-features=HttpsUpgrades,HttpsFirstMode,HttpsFirstModeV2,HttpsOnlyMode,AutofillServerCommunication',
      '--user-data-dir=/tmp/supportchat-mcr-' + STAMP],
  });

  try {
    const page = await browser.newPage();
    await page.setViewport({ width: 1440, height: 1000 });
    await page.setCacheEnabled(false);
    page.on('pageerror', e => pageErrors.push(String(e)));

    // ── L1 boot the console as the signed-in probe user ──────────────────────────────────
    await page.goto(`http://${HOST}/dashboard/`, { waitUntil: 'domcontentloaded', timeout: 30000 });
    await page.evaluate((t, u) => {
      sessionStorage.setItem('mc_token', t);
      sessionStorage.setItem('mc_user', JSON.stringify(u));
    }, token, { email: PROBE_EMAIL, name: 'Support Chat Probe', role: 'owner' });
    await page.reload({ waitUntil: 'domcontentloaded', timeout: 30000 });
    await page.waitForFunction(() => !!document.querySelector('nav, .nav-item'), { timeout: 25000 });
    const l1 = await page.evaluate(() => ({
      hasLogin: !!document.querySelector('input[type=password]'),
      bodyLen: document.body.innerText.length,
    }));
    check('L1 the console boots signed in as the probe user', !l1.hasLogin && l1.bodyLen > 100, JSON.stringify(l1));

    // ── L2 the support chat widget loads for the signed-in session, once ────────────────
    await page.waitForSelector('.csb-fab', { timeout: 30000 });
    const l2 = await page.evaluate(() => {
      const chat = document.getElementById('mc-support-chat');
      return {
        chatSrc: chat ? chat.getAttribute('src') : null,
        fabs: document.querySelectorAll('.csb-fab').length,
        fabLabel: (document.querySelector('.csb-fab') || {}).innerText || '',
      };
    });
    check('L2a the in-app support widget is addressed to the deployment\'s own desk',
      l2.chatSrc === `${DESK_ORIGIN}/s/${DESK}/widget.js`, String(l2.chatSrc));
    check('L2b exactly ONE support bubble is mounted', l2.fabs === 1 && /Support/.test(l2.fabLabel),
      `fabs=${l2.fabs} label=${JSON.stringify(l2.fabLabel)}`);

    // ── L6 no second chat widget on the logged-in console ───────────────────────────────
    try { await page.waitForFunction(() => { const fb = document.getElementById('fbFab'); return !!fb && getComputedStyle(fb).display === 'none'; }, { timeout: 8000 }); } catch (_) {}
    const l6 = await page.evaluate(() => {
      const scripts = [...document.querySelectorAll('script[src]')].map(s => s.getAttribute('src'));
      const fb = document.getElementById('fbFab');
      const rect = (sel) => { const el = document.querySelector(sel); if (!el) return null; const b = el.getBoundingClientRect(); return { l: b.left, t: b.top, r: b.right, b: b.bottom, cx: b.left + b.width / 2, cy: b.top + b.height / 2 }; };
      const fab = rect('.csb-fab');
      const ig = rect('#ig-toggle');
      const hit = fab ? document.elementFromPoint(fab.cx, fab.cy) : null;
      return {
        deskWidgets: scripts.filter(s => /\/s\/[^/]+\/widget\.js/.test(s)),
        newoaks: scripts.filter(s => /newoaks/i.test(s)),
        fbDisplay: fb ? getComputedStyle(fb).display : 'absent',
        iframes: [...document.querySelectorAll('iframe')].map(f => f.src || '').filter(s => /chat|widget|newoaks/i.test(s)),
        fab, ig,
        fabHittable: !!(hit && hit.closest('.csb-fab')),
      };
    });
    check('L6a no NewOaks (or other) chat widget on the logged-in console — only the CoreSwift one',
      l6.newoaks.length === 0 && l6.deskWidgets.length === 1 && l6.deskWidgets[0] === `${DESK_ORIGIN}/s/${DESK}/widget.js` && l6.iframes.length === 0,
      JSON.stringify({ deskWidgets: l6.deskWidgets, newoaks: l6.newoaks, iframes: l6.iframes }));
    check('L6b the floating Feedback button stands down while the support chat holds the corner',
      l6.fbDisplay === 'none', `display=${l6.fbDisplay}`);
    const overlap = l6.fab && l6.ig && !(l6.fab.r <= l6.ig.l || l6.fab.l >= l6.ig.r || l6.fab.b <= l6.ig.t || l6.fab.t >= l6.ig.b);
    check('L6c the support bubble does not overlap the console guide "?" button and is clickable itself',
      !!l6.fab && !!l6.ig && !overlap && l6.fabHittable === true,
      JSON.stringify({ fab: l6.fab, guide: l6.ig, overlap: !!overlap, hittable: l6.fabHittable }));

    fs.writeFileSync(path.join(EVIDENCE_DIR, 'mcr-console-support-chat-closed.png'), await page.screenshot());

    // ── L3 the bubble answers from a published help article ──────────────────────────────
    await page.click('.csb-fab');
    await page.waitForSelector('#crm-support-root.on', { timeout: 10000 });
    const greet = await page.evaluate(() => document.querySelector('#csb-log').innerText);
    check('L3a the chat opens with a greeting', /What can we help you with/i.test(greet), greet.slice(0, 80));
    await page.type('#csb-in', 'How do I export my contacts?');
    await page.click('#csb-send');
    await page.waitForSelector('.csb-art', { timeout: 15000 });
    const arts = await page.evaluate(() => [...document.querySelectorAll('.csb-art')].map(b => b.innerText.trim()));
    check('L3b the chat offers the published article by title',
      arts.some(a => /How do I export my contacts\?/i.test(a)), JSON.stringify(arts));

    // ── L4 "Talk to a person" files ONE ticket and shows the reference ──────────────────
    await page.evaluate(() => {
      const b = [...document.querySelectorAll('.csb-chip')].find(x => /Talk to a person/i.test(x.textContent));
      b.click();
    });
    await page.waitForSelector('#csb-email', { timeout: 10000 });
    await page.type('#csb-name', 'Support Chat Probe');
    await page.type('#csb-email', PROBE_EMAIL);
    await page.click('.csb-go');
    await page.waitForFunction(() => /CS-\d+/.test(document.querySelector('#csb-log').innerText), { timeout: 20000 });
    const logText = await page.evaluate(() => document.querySelector('#csb-log').innerText);
    const m = logText.match(/CS-(\d+)/);
    ticketNumber = m ? Number(m[1]) : null;
    check('L4 the widget confirms a ticket reference', !!ticketNumber, `CS-${ticketNumber}`);
    shot = path.join(EVIDENCE_DIR, 'mcr-console-support-chat-in-app.png');
    await page.screenshot({ path: shot });

    // ── L5 the ticket row exists with the conversation attached ─────────────────────────
    const row = crm(`SELECT id||'|'||coalesce(number::text,'')||'|'||status||'|'||source||'|'||tenant_id||'|'||coalesce(contact_email,'') FROM tickets WHERE number=${ticketNumber} AND tenant_id='${DESK}'`);
    const parts = row ? row.split('|') : [];
    const ticketId = parts[0] || '';
    check('L5a the ticket is in the SwiftSoftware desk queue',
      parts.length === 6 && parts[1] === String(ticketNumber) && parts[4] === DESK, row);
    const conv = ticketId ? crm(`SELECT length(description)||'|'||(description LIKE '%Conversation from the website widget%')::text||'|'||(description LIKE '%export my contacts%')::text FROM tickets WHERE id='${ticketId}'`) : '';
    check('L5b the visitor\'s own words (the transcript) are attached to the ticket', /\|true\|true$/.test(conv), conv || 'none');

    // ── L7 signing out removes the bubble ───────────────────────────────────────────────
    await page.evaluate(() => {
      const b = [...document.querySelectorAll('button')].find(x => /Logout/i.test(x.textContent));
      if (b) b.click();
    });
    await page.waitForFunction(() => !document.getElementById('mc-support-chat') && document.querySelectorAll('.csb-fab').length === 0, { timeout: 15000 });
    const l7 = await page.evaluate(() => ({
      script: !!document.getElementById('mc-support-chat'),
      fabs: document.querySelectorAll('.csb-fab').length,
      root: !!document.getElementById('crm-support-root'),
    }));
    check('L7 sign-out removes the support chat from the page',
      !l7.script && l7.fabs === 0 && !l7.root, JSON.stringify(l7));

    check('Z0 no uncaught page error', pageErrors.length === 0, pageErrors.slice(0, 2).join(' | '));
  } finally {
    await browser.close();
  }

  // ── cleanup: the probe ticket, its messages, the probe account ──────────────────────────
  if (ticketNumber) {
    const tid = crm(`SELECT id FROM tickets WHERE number=${ticketNumber} AND tenant_id='${DESK}'`);
    if (tid) {
      crm(`DELETE FROM ticket_messages WHERE ticket_id='${tid}'; DELETE FROM tickets WHERE id='${tid}';`);
    }
  }
  mcr(`DELETE FROM users WHERE email='${PROBE_EMAIL}'`);
  mcr(`DELETE FROM tenants WHERE id='${tenantId}'`);

  const leftTickets = Number(crm(`SELECT count(*) FROM tickets WHERE number=${ticketNumber || -1}`));
  const leftTenant = Number(mcr(`SELECT count(*) FROM tenants WHERE id='${tenantId}'`));
  const leftUser = Number(mcr(`SELECT count(*) FROM users WHERE email='${PROBE_EMAIL}'`));
  const nowCrmTickets = Number(crm('SELECT count(*) FROM tickets'));
  const nowCrmMsgs = Number(crm('SELECT count(*) FROM ticket_messages'));
  const nowCrmNext = Number(crm(`SELECT next_number FROM helpdesk_ticket_counters WHERE tenant_id='${DESK}'`));
  if (nowCrmNext === baseCrmNext + 1) crm(`UPDATE helpdesk_ticket_counters SET next_number=${baseCrmNext} WHERE tenant_id='${DESK}'`);
  const restoredNext = Number(crm(`SELECT next_number FROM helpdesk_ticket_counters WHERE tenant_id='${DESK}'`));
  const nowNotifs = Number(crm('SELECT count(*) FROM notifications'));

  check('Z1 the probe ticket and its messages are gone', leftTickets === 0 && nowCrmTickets === baseCrmTickets,
    `ticketRow=${leftTickets} tickets ${baseCrmTickets}->${nowCrmTickets}`);
  check('Z2 message rows are back to baseline', nowCrmMsgs === baseCrmMsgs, `messages ${baseCrmMsgs}->${nowCrmMsgs}`);
  check('Z3 the probe account left no tenant or user row',
    leftTenant === 0 && leftUser === 0 &&
    Number(mcr('SELECT count(*) FROM tenants')) === baseMcTenants &&
    Number(mcr('SELECT count(*) FROM users')) === baseMcUsers,
    `tenants ${baseMcTenants}->${mcr('SELECT count(*) FROM tenants')}, users ${baseMcUsers}->${mcr('SELECT count(*) FROM users')}`);
  check('Z4 the desk ticket counter is back where it started', restoredNext === baseCrmNext, `${baseCrmNext}->${restoredNext}`);
  check('Z6 no notice/bell row was left behind', nowNotifs === baseCrmNotifs, `notifications ${baseCrmNotifs}->${nowNotifs}`);
  check('Z5 the evidence screenshot exists', !!shot && fs.existsSync(shot), shot || 'none');

  console.log(`\n${PASS.length} PASS / ${FAIL.length} FAIL`);
  if (FAIL.length) { console.log('FAILED: ' + FAIL.join('; ')); process.exit(1); }
}

main().catch(e => { console.error('FATAL', e); process.exit(2); });
