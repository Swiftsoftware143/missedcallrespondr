// demo-line.js — the pre-sales DEMO LINE screen (admin only; the switch ships OFF).
//
// Claude design df365616, David approved 2027-01-01 (Muse seq 12645): ONE shared demo number,
// /demo/plumbers (also handyman, junk), the visitor types the last 4 digits of their phone and the
// page simulates ring -> miss and shows the text-back ON SCREEN — no SMS (pre-10DLC), no purchase.
// Caps: 45 seconds a call, 3 calls a visitor per day, 30-day demo window.
//
// This screen is the ONLY place the switch is turned on. It reads/writes
//   GET  /api/v1/admin/demo-line
//   PUT  /api/v1/admin/demo-line
// (both under /api/v1/admin/, so the platform-admin gate covers them).
import { h, render, html, useState, useEffect, API } from './core.js';

const DemoLine = () => {
  const [data, setData] = useState(null);
  const [err, setErr] = useState(null);
  const [status, setStatus] = useState('');
  const [enabled, setEnabled] = useState(false);
  const [number, setNumber] = useState('');
  const [seconds, setSeconds] = useState(45);
  const [perDay, setPerDay] = useState(3);
  const [windowDays, setWindowDays] = useState(30);
  const [monthly, setMonthly] = useState(149);
  const [setup, setSetup] = useState(299);
  const [mgTexts, setMgTexts] = useState(1500);
  const [mgMinutes, setMgMinutes] = useState(300);
  const [mgNumbers, setMgNumbers] = useState(1);
  const [packEnabled, setPackEnabled] = useState(true);
  const [packTexts, setPackTexts] = useState(1000);
  const [packMinutes, setPackMinutes] = useState(200);
  const [packPrice, setPackPrice] = useState(26);
  const [offerEnabled, setOfferEnabled] = useState(true);
  const [offerAmount, setOfferAmount] = useState(100);
  const [offerFirstN, setOfferFirstN] = useState(5);
  const [offerDays, setOfferDays] = useState(7);

  const fill = (d) => {
    setData(d);
    setEnabled(!!d.enabled);
    setNumber(d.demo_number || '');
    setSeconds((d.caps && d.caps.seconds) || 45);
    setPerDay((d.caps && d.caps.per_day) || 3);
    setWindowDays((d.caps && d.caps.window_days) || 30);
    setMonthly((d.managed && d.managed.monthly) || 0);
    setSetup((d.managed && d.managed.setup) || 0);
    setMgTexts(d.managed && typeof d.managed.texts === 'number' ? d.managed.texts : 1500);
    setMgMinutes(d.managed && typeof d.managed.minutes === 'number' ? d.managed.minutes : 300);
    setMgNumbers(d.managed && typeof d.managed.numbers === 'number' ? d.managed.numbers : 1);
    setPackEnabled(!(d.managed && d.managed.pack) || !!d.managed.pack.enabled);
    setPackTexts((d.managed && d.managed.pack && d.managed.pack.texts) || 1000);
    setPackMinutes((d.managed && d.managed.pack && d.managed.pack.minutes) || 200);
    setPackPrice((d.managed && d.managed.pack && d.managed.pack.price) || 26);
    setOfferEnabled(!!(d.managed && d.managed.offer_enabled));
    setOfferAmount((d.managed && d.managed.offer_amount) || 0);
    setOfferFirstN((d.managed && d.managed.offer_first_n) || 0);
    setOfferDays((d.managed && d.managed.offer_days) || 0);
  };

  useEffect(() => {
    API.get('/admin/demo-line').then(fill).catch(e => setErr(e));
  }, []);

  if (err) return html`<div class="card"><h2 class="text-xl font-bold mb-4">Demo Line</h2><p class="text-red-500">Not available: ${String((err && err.message) || err)}</p></div>`;
  if (!data) return html`<div class="card"><h2 class="text-xl font-bold mb-4">Demo Line</h2><p class="text-gray-500 text-sm">Loading...</p></div>`;

  const num = (v, fallback) => { const n = parseInt(v, 10); return isNaN(n) ? fallback : n; };

  const save = async (nextEnabled) => {
    setStatus('Saving...');
    try {
      const r = await API.put('/admin/demo-line', {
        enabled: nextEnabled === undefined ? enabled : nextEnabled,
        demo_number: number,
        caps: { seconds: num(seconds, 45), per_day: num(perDay, 3), window_days: num(windowDays, 30) },
        managed: { monthly: num(monthly, 0), setup: num(setup, 0), texts: num(mgTexts, 0), minutes: num(mgMinutes, 0), numbers: num(mgNumbers, 0), pack_enabled: packEnabled, pack_texts: num(packTexts, 0), pack_minutes: num(packMinutes, 0), pack_price: num(packPrice, 0), offer_enabled: offerEnabled, offer_amount: num(offerAmount, 0), offer_first_n: num(offerFirstN, 0), offer_days: num(offerDays, 0) }
      });
      fill(r);
      setStatus(r && r.enabled ? 'Saved — the demo page is LIVE at /demo/plumbers' : 'Saved — the demo page is OFF (answers 404)');
    } catch (e) {
      setStatus('Not saved: ' + ((e && e.message) || 'request failed'));
    }
  };

  return html`<div class="card">
    <h2 class="text-xl font-bold mb-2">Demo Line</h2>
    <p class="text-xs text-gray-500 mb-4">The pre-sales demo: one shared demo number, the demo pages below, a simulated ring → miss, the text-back shown ON SCREEN (no text is ever sent — pre-10DLC) and a two-sided price calculator. Nothing is sold on the demo page and no plan, price or customer is changed here.</p>

    <div class="border rounded-lg p-4 mb-4">
      <div class="flex items-center justify-between">
        <div>
          <h3 class="font-semibold">Demo line calls: <span style="color:${enabled ? '#16a34a' : '#dc2626'}">${enabled ? 'ON' : 'OFF'}</span></h3>
          <p class="text-xs text-gray-500">Ships OFF. While OFF the demo pages answer 404 and the demo API refuses every call.</p>
        </div>
        <button class="btn" onClick=${() => save(!enabled)}>${enabled ? 'Switch demo line OFF' : 'Switch demo line ON'}</button>
      </div>
    </div>

    <div class="border rounded-lg p-4 mb-4">
      <h3 class="font-semibold mb-2">The one demo number</h3>
      <p class="text-xs text-gray-400 mb-2">Shown on every demo page. Leave it blank and the page says "Not set yet" — nothing is dialed or texted from here.</p>
      <input class="input" value=${number} onInput=${(e) => setNumber(e.target.value)} placeholder="e.g. (407) 555-0100" />
    </div>

    <div class="border rounded-lg p-4 mb-4">
      <h3 class="font-semibold mb-2">Caps</h3>
      <div class="grid grid-cols-3 gap-3">
        <div><label class="block text-xs text-gray-600 mb-1">Seconds per demo call</label><input class="input" type="number" value=${seconds} onInput=${(e) => setSeconds(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Demo calls per visitor per day</label><input class="input" type="number" value=${perDay} onInput=${(e) => setPerDay(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Demo window (days)</label><input class="input" type="number" value=${windowDays} onInput=${(e) => setWindowDays(e.target.value)} /></div>
      </div>
    </div>

    <div class="border rounded-lg p-4 mb-4">
      <h3 class="font-semibold mb-2">Calculator — managed side (SwiftImpact Solutions)</h3>
      <p class="text-xs text-gray-400 mb-2">The SaaS "do it yourself" column is blank until the visitor picks a real plan and always reads "no setup fee"; the managed column (SwiftImpact Solutions) shows these numbers, setup and monthly kept separate. Setup fee and the setup offer live on the managed side ONLY — never on the SaaS side.</p>
      <div class="grid grid-cols-2 gap-3">
        <div><label class="block text-xs text-gray-600 mb-1">Managed monthly ($)</label><input class="input" type="number" value=${monthly} onInput=${(e) => setMonthly(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Managed setup ($, one-time)</label><input class="input" type="number" value=${setup} onInput=${(e) => setSetup(e.target.value)} /></div>
      </div>
      <h3 class="font-semibold mt-4 mb-2">Managed default plan inclusions</h3>
      <p class="text-xs text-gray-400 mb-2">The managed default: 1,500 texts, 300 call minutes and 1 phone number a month. Shown inside the managed column only — no plan, add-on or customer row is changed.</p>
      <div class="grid grid-cols-3 gap-3">
        <div><label class="block text-xs text-gray-600 mb-1">Texts a month</label><input class="input" type="number" value=${mgTexts} onInput=${(e) => setMgTexts(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Call minutes a month</label><input class="input" type="number" value=${mgMinutes} onInput=${(e) => setMgMinutes(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Phone numbers</label><input class="input" type="number" value=${mgNumbers} onInput=${(e) => setMgNumbers(e.target.value)} /></div>
      </div>
      <h3 class="font-semibold mt-4 mb-2">Managed add-on pack</h3>
      <p class="text-xs text-gray-400 mb-2">1,000 texts + 200 minutes a month for $26 — managed side only. Untick or zero any term and the pack line disappears. The SaaS credit packs are a different product and are not changed here.</p>
      <label class="inline-flex items-center gap-2 text-sm mb-3"><input type="checkbox" checked=${packEnabled} onChange=${(e) => setPackEnabled(e.target.checked)} /> Pack is ON</label>
      <div class="grid grid-cols-3 gap-3">
        <div><label class="block text-xs text-gray-600 mb-1">Pack texts</label><input class="input" type="number" value=${packTexts} onInput=${(e) => setPackTexts(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Pack minutes</label><input class="input" type="number" value=${packMinutes} onInput=${(e) => setPackMinutes(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Pack price ($/month)</label><input class="input" type="number" value=${packPrice} onInput=${(e) => setPackPrice(e.target.value)} /></div>
      </div>
      <h3 class="font-semibold mt-4 mb-2">Managed-side setup offer</h3>
      <p class="text-xs text-gray-400 mb-2">Shown on the managed column only. Switch it off (or zero any term) and the badge disappears — the SaaS side never has a setup fee to discount.</p>
      <label class="inline-flex items-center gap-2 text-sm mb-3"><input type="checkbox" checked=${offerEnabled} onChange=${(e) => setOfferEnabled(e.target.checked)} /> Offer is ON</label>
      <div class="grid grid-cols-3 gap-3">
        <div><label class="block text-xs text-gray-600 mb-1">$ off setup</label><input class="input" type="number" value=${offerAmount} onInput=${(e) => setOfferAmount(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">First N clients</label><input class="input" type="number" value=${offerFirstN} onInput=${(e) => setOfferFirstN(e.target.value)} /></div>
        <div><label class="block text-xs text-gray-600 mb-1">Window (days)</label><input class="input" type="number" value=${offerDays} onInput=${(e) => setOfferDays(e.target.value)} /></div>
      </div>
    </div>

    <button class="btn" onClick=${() => save()}>Save Demo Line settings</button>
    <span class="text-sm ml-3">${status}</span>

    <div class="border rounded-lg p-4 mt-4">
      <h3 class="font-semibold mb-2">Demo pages</h3>
      <p class="text-xs text-gray-500 mb-2">${data.page_paths.join(' · ')}</p>
      <p class="text-xs text-gray-500">Demo calls recorded: ${data.calls_total} total · ${data.calls_today} in the last day · texts actually sent: ${data.sms_sent_total === 0 ? '0 (on-screen only)' : data.sms_sent_total}</p>
    </div>
  </div>`;
};

export { DemoLine };
