// MissedCall Respondr analytics dashboard. Draws the JSON from
// GET /respondr/app/tenants/{id}/analytics (client) or GET /respondr/admin/analytics (admin).
// Plain ES module, SVG charts, hover tooltips, a table view for the trend chart.
// Colors: series slots 1 to 3 of the validated default palette; the heatmap uses the one-hue
// blue ramp. Text is always in the text colors, never the series color.

const NS = "http://www.w3.org/2000/svg";
const h = (tag, attrs = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  for (const k of kids.flat()) if (k != null) e.append(k.nodeType ? k : String(k));
  return e;
};
const s = (tag, attrs = {}, parent) => {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  if (parent) parent.appendChild(e);
  return e;
};
const fmt = (n) => (n ?? 0).toLocaleString();
const pct = (r) => `${Math.round((r || 0) * 100)}%`;
const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

let tip;
function tooltip(html, ev) {
  if (!tip) {
    tip = h("div", { class: "tip" });
    (document.querySelector(".rsp") || document.body).appendChild(tip);
  }
  if (!html) return void (tip.style.display = "none");
  tip.innerHTML = html;
  tip.style.display = "block";
  const x = Math.min(ev.clientX + 14, window.innerWidth - tip.offsetWidth - 8);
  tip.style.left = `${x}px`;
  tip.style.top = `${ev.clientY + 14}px`;
}
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

export function renderDashboard(root, d, { admin = false } = {}) {
  const t = d.totals, p = d.previous;
  const delta = (a, b) => (b ? `${a >= b ? "Up" : "Down"} ${Math.abs(Math.round(((a - b) / b) * 100))}% on the period before` : "No earlier data");
  const kpi = (label, value, sub) => h("div", { class: "card kpi" }, h("div", { class: "l" }, label), h("div", { class: "v" }, value), sub ? h("div", { class: "d" }, sub) : null);
  const tiles = [
    kpi("Missed calls caught", fmt(t.missed_calls), delta(t.missed_calls, p.missed_calls)),
    kpi("People in campaigns", fmt(t.people), `${fmt(t.calls_answered)} calls answered by a call menu`),
    kpi("Texts sent", fmt(t.texts_sent), `${fmt(t.texts_held_quiet_hours)} held for quiet hours, ${fmt(t.texts_blocked)} not sent`),
    kpi("Replied", pct(t.reply_rate), `${fmt(t.people_replied)} people texted back`),
    kpi("YES / NO replies", `${fmt(t.yes)} / ${fmt(t.no)}`, `${fmt(t.no_match)} other replies, ${fmt(t.no_reply)} no reply`),
    kpi("Bookings", fmt(t.booked), `${pct(t.booking_rate)} of people, ${fmt(t.times_offered)} time offers`),
    kpi("Voicemails", fmt(t.voicemails), `${fmt(t.menu_presses)} menu presses, ${fmt(t.menu_no_key)} no key`),
    kpi("Receptionist minutes", fmt(t.receptionist_minutes), `${fmt(t.transferred)} transfers, ${fmt(t.call_minutes)} call menu minutes`),
  ];
  if (d.plan) {
    const used = d.plan.used_credits, inc = d.plan.included_credits || 1;
    tiles.push(h("div", { class: "card kpi" }, h("div", { class: "l" }, `Credits used, ${esc(d.plan.plan_name)}`), h("div", { class: "v" }, `${fmt(used)} of ${fmt(d.plan.included_credits)}`), h("div", { class: "meter", role: "img", "aria-label": `${pct(used / inc)} of plan credits used` }, h("i", { style: `width:${Math.min(100, (used / inc) * 100)}%` })), h("div", { class: "d" }, `${pct(used / inc)} used, balance ${fmt(d.plan.balance)}`)));
  } else {
    tiles.push(kpi("Credits used", fmt(t.credits), "this period"));
  }
  root.replaceChildren(...[
    h("div", { class: "kpis" }, ...tiles),
    h("div", { class: "grid", style: "grid-template-columns: 2fr 1fr; margin-top:12px" }, trendCard(d.by_day), costCard(d.costs, t.credits)),
    h("div", { class: "grid", style: "grid-template-columns: 1fr 1fr; margin-top:12px" }, heatCard(d.missed_by_hour), menuCard(d.menu_keys)),
    d.splits.length ? h("div", { class: "grid", style: "grid-template-columns: repeat(auto-fill,minmax(360px,1fr)); margin-top:12px" }, ...d.splits.map(splitCard)) : null,
    tableCard("By campaign", d.campaigns, ["people", "replied", "yes", "booked", "voicemails", "credits"], true),
    tableCard("By schedule (which time slot was running)", d.schedule_slots, ["people", "missed_calls", "replied", "booked", "credits"], true),
    admin ? tableCard("By client", d.clients, ["missed_calls", "texts_sent", "people", "replied", "booked", "credits"], true) : null,
  ].filter(Boolean));
}

function trendCard(days) {
  const series = [["missed_calls", "Missed calls", "--series-1"], ["replied", "Replied", "--series-2"], ["booked", "Booked", "--series-3"]];
  const card = h("div", { class: "card" });
  const W = 640, H = 240, L = 36, R = 90, T = 12, B = 26;
  const max = Math.max(1, ...days.flatMap((d) => series.map(([k]) => d[k])));
  const nice = Math.ceil(max / 5) * 5 || 5;
  const x = (i) => L + (days.length <= 1 ? 0 : (i / (days.length - 1)) * (W - L - R));
  const y = (v) => T + (1 - v / nice) * (H - T - B);
  const svg = s("svg", { viewBox: `0 0 ${W} ${H}`, width: "100%", role: "img", "aria-label": "Missed calls, replies and bookings by day" });
  const ax = s("g", { class: "axis" }, svg);
  for (let i = 0; i <= 5; i++) {
    const v = (nice / 5) * i;
    s("line", { class: "gridline", x1: L, x2: W - R, y1: y(v), y2: y(v) }, ax);
    s("text", { x: L - 6, y: y(v) + 4, "text-anchor": "end" }, ax).textContent = fmt(v);
  }
  const step = Math.max(1, Math.ceil(days.length / 6));
  days.forEach((d, i) => { if (i % step === 0) s("text", { x: x(i), y: H - 6, "text-anchor": "middle" }, ax).textContent = d.date.slice(5); });
  const ends = [];
  for (const [k, name, v] of series) {
    const pts = days.map((d, i) => `${x(i)},${y(d[k])}`).join(" ");
    s("polyline", { points: pts, fill: "none", stroke: `var(${v})`, "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }, svg);
    if (days.length) ends.push({ y: y(days[days.length - 1][k]), name, v, val: days[days.length - 1][k] });
  }
  // Direct labels at the line ends, nudged apart so they never collide.
  ends.sort((a, b) => a.y - b.y).forEach((e, i, arr) => { if (i && e.y - arr[i - 1].y < 14) e.y = arr[i - 1].y + 14; });
  for (const e of ends) {
    s("circle", { cx: x(days.length - 1), cy: e.y, r: 0 }, svg);
    const tx = s("text", { x: W - R + 8, y: e.y + 4, fill: "var(--text-secondary)", "font-size": 11 }, svg);
    tx.textContent = `${e.name} ${fmt(e.val)}`;
  }
  const cross = s("line", { x1: 0, x2: 0, y1: T, y2: H - B, stroke: "var(--text-muted)", "stroke-width": 1, opacity: 0 }, svg);
  const hit = s("rect", { x: L, y: T, width: W - L - R, height: H - T - B, fill: "transparent" }, svg);
  hit.addEventListener("pointermove", (ev) => {
    const r = svg.getBoundingClientRect();
    const px = ((ev.clientX - r.left) / r.width) * W;
    const i = Math.max(0, Math.min(days.length - 1, Math.round(((px - L) / (W - L - R)) * (days.length - 1))));
    cross.setAttribute("x1", x(i)); cross.setAttribute("x2", x(i)); cross.setAttribute("opacity", 0.6);
    const d = days[i];
    tooltip(`<strong>${esc(d.date)}</strong><br>${series.map(([k, n, v]) => `<span style="display:inline-block;width:8px;height:8px;border-radius:2px;background:var(${v});margin-right:6px"></span>${n}: ${fmt(d[k])}`).join("<br>")}<br>Voicemails: ${fmt(d.voicemails)}<br>Credits: ${fmt(d.credits)}`, ev);
  });
  hit.addEventListener("pointerleave", () => { cross.setAttribute("opacity", 0); tooltip(null); });
  const table = h("table", { style: "display:none" }, h("tr", {}, h("th", {}, "Day"), ...series.map(([, n]) => h("th", { class: "n" }, n)), h("th", { class: "n" }, "Voicemails"), h("th", { class: "n" }, "Credits")), ...days.map((d) => h("tr", {}, h("td", {}, d.date), ...series.map(([k]) => h("td", { class: "n" }, fmt(d[k]))), h("td", { class: "n" }, fmt(d.voicemails)), h("td", { class: "n" }, fmt(d.credits)))));
  const btn = h("button", { class: "small", onclick: () => { const showT = table.style.display === "none"; table.style.display = showT ? "" : "none"; svg.style.display = showT ? "none" : ""; btn.textContent = showT ? "Show chart" : "Show table"; } }, "Show table");
  card.append(h("div", { class: "row", style: "justify-content:space-between" }, h("strong", {}, "By day"), h("div", { class: "row" }, h("div", { class: "legend" }, ...series.map(([, n, v]) => h("span", {}, h("i", { style: `background:var(${v})` }), n))), btn)), svg, table);
  return card;
}

function costCard(costs, total) {
  const card = h("div", { class: "card" }, h("strong", {}, "Credits by action"), h("div", { class: "small muted" }, `${fmt(total)} credits this period`));
  const max = Math.max(1, ...costs.map((c) => c.credits));
  if (!costs.length) card.append(h("p", { class: "small muted" }, "Nothing used yet."));
  for (const c of costs) {
    const bar = h("div", { style: `height:10px;border-radius:0 4px 4px 0;background:var(--series-1);width:${(c.credits / max) * 100}%;min-width:3px` });
    const row = h("div", { style: "margin:10px 0" }, h("div", { class: "row small", style: "justify-content:space-between" }, h("span", {}, c.label), h("span", { class: "muted" }, `${fmt(c.credits)} credits`)), bar);
    row.addEventListener("pointermove", (ev) => tooltip(`<strong>${esc(c.label)}</strong><br>${fmt(c.units)} units, ${fmt(c.credits)} credits (${pct(c.credits / (total || 1))})`, ev));
    row.addEventListener("pointerleave", () => tooltip(null));
    card.append(row);
  }
  card.append(h("p", { class: "small muted" }, "Calls are counted by started minute and texts by segment, the way Telnyx bills."));
  return card;
}

function heatCard(grid) {
  const card = h("div", { class: "card" }, h("strong", {}, "When calls are missed"), h("div", { class: "small muted" }, "Missed calls by day and hour, business time"));
  const max = Math.max(1, ...grid.flat());
  const cell = 18, L = 34, T = 18;
  const svg = s("svg", { viewBox: `0 0 ${L + 24 * cell} ${T + 7 * cell + 4}`, width: "100%", role: "img", "aria-label": "Missed calls by weekday and hour" });
  for (let hr = 0; hr < 24; hr += 3) s("text", { x: L + hr * cell + cell / 2, y: 12, "text-anchor": "middle", fill: "var(--text-secondary)", "font-size": 9 }, svg).textContent = `${hr}h`;
  grid.forEach((row, di) => {
    s("text", { x: 0, y: T + di * cell + 13, fill: "var(--text-secondary)", "font-size": 10 }, svg).textContent = DAYS[di];
    row.forEach((v, hr) => {
      const stepI = v === 0 ? 0 : Math.min(6, 1 + Math.floor((v / max) * 5.999));
      const r = s("rect", { x: L + hr * cell + 1, y: T + di * cell + 1, width: cell - 2, height: cell - 2, rx: 3, fill: `var(--seq-${stepI})` }, svg);
      r.addEventListener("pointermove", (ev) => tooltip(`<strong>${DAYS[di]} ${hr}:00 to ${hr + 1}:00</strong><br>${fmt(v)} missed calls`, ev));
      r.addEventListener("pointerleave", () => tooltip(null));
    });
  });
  card.append(svg, h("div", { class: "legend", style: "margin-top:6px" }, h("span", {}, "Fewer"), ...[1, 2, 3, 4, 5, 6].map((i) => h("i", { style: `background:var(--seq-${i})` })), h("span", {}, "More")));
  return card;
}

function menuCard(keys) {
  const entries = Object.entries(keys || {});
  const total = entries.reduce((a, [, v]) => a + v, 0);
  return h("div", { class: "card" }, h("strong", {}, "Call menu choices"),
    entries.length ? h("table", {}, h("tr", {}, h("th", {}, "Choice"), h("th", { class: "n" }, "Callers"), h("th", { class: "n" }, "Share")), ...entries.map(([k, v]) => h("tr", {}, h("td", {}, k), h("td", { class: "n" }, fmt(v)), h("td", { class: "n" }, pct(v / (total || 1)))))) : h("p", { class: "small muted" }, "No call menu calls yet."));
}

function splitCard(r) {
  const colors = ["--series-1", "--series-2", "--series-3"];
  const max = Math.max(0.01, ...r.arms.map((a) => a.rate));
  return h("div", { class: "card" },
    h("strong", {}, r.name), h("div", { class: "small muted" }, `Goal: ${r.goal === "booked" ? "bookings" : r.goal === "yes" ? "YES replies" : "replies"}. At least ${fmt(r.min_sample)} people per side before a winner is called.`),
    ...r.arms.map((a, i) => {
      const row = h("div", { style: "margin:10px 0" },
        h("div", { class: "row small", style: "justify-content:space-between" }, h("span", {}, h("strong", {}, a.key.toUpperCase()), r.winner === a.key ? "  Winner" : ""), h("span", { class: "muted" }, `${pct(a.rate)} (${fmt(a.conversions)} of ${fmt(a.people)} people)`)),
        h("div", { style: `height:10px;border-radius:0 4px 4px 0;background:var(${colors[i % 3]});width:${(a.rate / max) * 100}%;min-width:3px` }));
      row.addEventListener("pointermove", (ev) => tooltip(`<strong>${a.key.toUpperCase()}</strong><br>${fmt(a.people)} people<br>${fmt(a.replied)} replied, ${fmt(a.yes)} YES, ${fmt(a.booked)} booked<br>${fmt(a.credits)} credits`, ev));
      row.addEventListener("pointerleave", () => tooltip(null));
      return row;
    }),
    h("p", { class: "small" }, r.verdict),
  );
}

function tableCard(title, rows, cols, rates) {
  const names = { people: "People", replied: "Replied", yes: "YES", booked: "Booked", voicemails: "Voicemails", credits: "Credits", missed_calls: "Missed calls", texts_sent: "Texts sent" };
  let sortKey = cols[0], asc = false;
  const table = h("table");
  const draw = () => {
    const sorted = [...rows].sort((a, b) => (asc ? 1 : -1) * ((a[sortKey] ?? 0) - (b[sortKey] ?? 0)));
    table.replaceChildren(
      h("tr", {}, h("th", {}, "Name"), ...cols.map((c) => h("th", { class: "n", style: "cursor:pointer", onclick: () => { asc = sortKey === c ? !asc : false; sortKey = c; draw(); } }, names[c] + (sortKey === c ? (asc ? " ▲" : " ▼") : ""))), rates ? h("th", { class: "n" }, "Reply rate") : null, rates ? h("th", { class: "n" }, "Booking rate") : null),
      ...sorted.map((r) => h("tr", {}, h("td", {}, r.name), ...cols.map((c) => h("td", { class: "n" }, fmt(r[c]))), rates ? h("td", { class: "n" }, pct(r.reply_rate)) : null, rates ? h("td", { class: "n" }, pct(r.booking_rate)) : null)),
    );
  };
  draw();
  return h("div", { class: "card", style: "margin-top:12px" }, h("strong", {}, title), rows.length ? table : h("p", { class: "small muted" }, "Nothing yet."));
}
