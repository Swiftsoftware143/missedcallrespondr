// Client dashboard script, served at /portal/app.js on the agency's own domain.
// Reads GET /portal/api/dashboard and draws only the metrics the agency chose to show.
// Colors come from the page's CSS variables (the agency's colors). No product names here.

const app = document.getElementById("app");
const el = (tag, attrs = {}, ...kids) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") n.className = v;
    else if (k === "style") n.setAttribute("style", v);
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  for (const c of kids.flat().filter((x) => x !== null && x !== undefined && x !== false)) n.append(typeof c === "string" || typeof c === "number" ? String(c) : c);
  return n;
};
const svg = (tag, attrs = {}, ...kids) => {
  const n = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
  for (const c of kids.flat().filter(Boolean)) n.append(c);
  return n;
};
const pct = (x) => `${Math.round((x || 0) * 100)}%`;
const fmtDate = (s) => new Date(s + "T12:00:00").toLocaleDateString(undefined, { month: "short", day: "numeric" });

let range = { days: 30 };
const qs = () => (range.from ? `from=${range.from}&to=${range.to}` : `days=${range.days}`);

const STYLE = `
.tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(170px, 1fr)); gap: 12px; }
.tile { background: var(--card); border: 1px solid var(--line); border-radius: 10px; padding: 14px; }
.tile .v { font-size: 28px; font-weight: 650; margin-top: 4px; }
.tile .d { font-size: 13px; color: var(--ink2); }
.bar { display: flex; flex-wrap: wrap; gap: 10px; align-items: center; margin-bottom: 14px; }
.bar .grow { flex: 1; }
table { width: 100%; border-collapse: collapse; font-size: 14px; }
th, td { text-align: left; padding: 7px 8px; border-bottom: 1px solid var(--line); }
th { color: var(--ink2); font-weight: 600; }
td.n, th.n { text-align: right; font-variant-numeric: tabular-nums; }
.legend { display: flex; gap: 16px; font-size: 13px; color: var(--ink2); margin: 4px 0 8px; }
.legend i { display: inline-block; width: 12px; height: 3px; border-radius: 2px; margin-right: 6px; vertical-align: middle; }
.tip { position: absolute; pointer-events: none; background: var(--card); border: 1px solid var(--line); border-radius: 8px; padding: 8px 10px; font-size: 13px; box-shadow: 0 4px 14px rgba(0,0,0,.12); }
.chartbox { position: relative; }
.heat { display: grid; grid-template-columns: 40px repeat(24, 1fr); gap: 2px; font-size: 11px; color: var(--ink2); }
.heat div.c { height: 18px; border-radius: 3px; }
.toggle { font-size: 13px; background: none; border: 0; color: var(--primary); cursor: pointer; padding: 0; }
`;

function tiles(d) {
  return el("div", { class: "tiles" }, d.metrics.map((m) => {
    const diff = m.value - m.previous;
    const word = diff === 0 ? "Same as the period before" : `${diff > 0 ? "Up" : "Down"} ${Math.abs(diff)} from the period before`;
    return el("div", { class: "tile" }, el("div", { class: "d" }, m.label), el("div", { class: "v" }, m.value), m.rate !== null && m.rate !== undefined ? el("div", { class: "d" }, `${pct(m.rate)} of people reached`) : null, el("div", { class: "d" }, word));
  }));
}

function trend(d) {
  const rows = d.by_day;
  if (!rows.length) return null;
  const series = [
    { key: "missed_calls", label: "Missed calls", color: "var(--primary)" },
    { key: "replied", label: "Replied", color: "var(--accent)" },
    { key: "booked", label: "Booked", color: "var(--gray)" },
  ];
  const W = 1000, H = 260, L = 36, R = 12, T = 12, B = 28;
  const max = Math.max(1, ...rows.flatMap((r) => series.map((s) => r[s.key])));
  const x = (i) => L + (rows.length === 1 ? (W - L - R) / 2 : (i * (W - L - R)) / (rows.length - 1));
  const y = (v) => T + (H - T - B) * (1 - v / max);
  const g = svg("svg", { viewBox: `0 0 ${W} ${H}`, width: "100%", role: "img", "aria-label": "Missed calls, replies and bookings by day" });
  for (const t of [0, 0.5, 1]) {
    const v = Math.round(max * t);
    g.append(svg("line", { x1: L, x2: W - R, y1: y(v), y2: y(v), stroke: "var(--line)", "stroke-width": 1 }));
    const lab = svg("text", { x: L - 6, y: y(v) + 4, "text-anchor": "end", "font-size": 11, fill: "var(--ink2)" }); lab.textContent = v; g.append(lab);
  }
  const step = Math.max(1, Math.ceil(rows.length / 8));
  rows.forEach((r, i) => { if (i % step === 0) { const t = svg("text", { x: x(i), y: H - 8, "text-anchor": "middle", "font-size": 11, fill: "var(--ink2)" }); t.textContent = fmtDate(r.date); g.append(t); } });
  for (const s of series) {
    g.append(svg("path", { d: rows.map((r, i) => `${i ? "L" : "M"}${x(i)},${y(r[s.key])}`).join(" "), fill: "none", stroke: s.color, "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }));
  }
  const cross = svg("line", { y1: T, y2: H - B, stroke: "var(--ink2)", "stroke-width": 1, "stroke-dasharray": "3 3", visibility: "hidden" });
  g.append(cross);
  const box = el("div", { class: "chartbox" });
  const tip = el("div", { class: "tip", style: "display:none" });
  const hit = svg("rect", { x: L, y: T, width: W - L - R, height: H - T - B, fill: "transparent" });
  hit.addEventListener("mousemove", (ev) => {
    const r = g.getBoundingClientRect();
    const px = ((ev.clientX - r.left) / r.width) * W;
    const i = Math.max(0, Math.min(rows.length - 1, Math.round(((px - L) / (W - L - R)) * (rows.length - 1))));
    cross.setAttribute("x1", x(i)); cross.setAttribute("x2", x(i)); cross.setAttribute("visibility", "visible");
    tip.replaceChildren(el("strong", {}, fmtDate(rows[i].date)), ...series.map((s) => el("div", {}, `${s.label}: ${rows[i][s.key]}`)));
    tip.style.display = "block";
    tip.style.left = `${Math.min(r.width - 150, (x(i) / W) * r.width + 10)}px`;
    tip.style.top = "10px";
  });
  hit.addEventListener("mouseleave", () => { cross.setAttribute("visibility", "hidden"); tip.style.display = "none"; });
  g.append(hit);
  box.append(g, tip);
  const legend = el("div", { class: "legend" }, series.map((s) => el("span", {}, el("i", { style: `background:${s.color}` }), s.label)));
  const table = el("table", { style: "display:none" }, el("thead", {}, el("tr", {}, el("th", {}, "Date"), el("th", { class: "n" }, "Missed calls"), el("th", { class: "n" }, "Texts sent"), el("th", { class: "n" }, "Replied"), el("th", { class: "n" }, "Booked"), el("th", { class: "n" }, "Voicemails"))),
    el("tbody", {}, rows.map((r) => el("tr", {}, el("td", {}, fmtDate(r.date)), el("td", { class: "n" }, r.missed_calls), el("td", { class: "n" }, r.texts_sent), el("td", { class: "n" }, r.replied), el("td", { class: "n" }, r.booked), el("td", { class: "n" }, r.voicemails)))));
  const btn = el("button", { class: "toggle", onclick: () => { const t = table.style.display === "none"; table.style.display = t ? "" : "none"; box.style.display = t ? "none" : ""; legend.style.display = t ? "none" : ""; btn.textContent = t ? "Show chart" : "Show as table"; } }, "Show as table");
  return el("div", { class: "card" }, el("div", { class: "bar" }, el("strong", { class: "grow" }, "Day by day"), btn), legend, box, table);
}

function heat(d) {
  const m = d.missed_by_hour;
  if (!m || !m.length) return null;
  const max = Math.max(1, ...m.flat());
  const days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
  const grid = el("div", { class: "heat" }, el("div", {}), Array.from({ length: 24 }, (_, h) => el("div", { style: "text-align:center" }, h % 3 === 0 ? `${(h % 12) || 12}${h < 12 ? "a" : "p"}` : "")));
  m.forEach((row, di) => {
    grid.append(el("div", {}, days[di]));
    row.forEach((v, h) => grid.append(el("div", { class: "c", title: `${days[di]} ${(h % 12) || 12}${h < 12 ? " AM" : " PM"}: ${v} missed`, style: `background: color-mix(in srgb, var(--primary) ${v ? 12 + Math.round((v / max) * 88) : 0}%, var(--line))` })));
  });
  return el("div", { class: "card" }, el("strong", {}, "When calls are missed"), el("p", { class: "muted", style: "margin:4px 0 10px;font-size:13px" }, "Darker squares are hours with more missed calls."), grid);
}

function campaigns(d) {
  if (!d.campaigns.length) return null;
  return el("div", { class: "card" }, el("strong", {}, "By campaign"),
    el("table", {}, el("thead", {}, el("tr", {}, el("th", {}, "Campaign"), el("th", { class: "n" }, "People"), el("th", { class: "n" }, "Replied"), el("th", { class: "n" }, "Booked"), el("th", { class: "n" }, "Booking rate"))),
      el("tbody", {}, d.campaigns.map((c) => el("tr", {}, el("td", {}, c.name), el("td", { class: "n" }, c.people), el("td", { class: "n" }, c.replied), el("td", { class: "n" }, c.booked), el("td", { class: "n" }, pct(c.booking_rate)))))));
}

function controls() {
  const sel = el("select", { "aria-label": "Date range", onchange: (e) => { const v = e.target.value; if (v === "custom") { custom.style.display = ""; return; } custom.style.display = "none"; range = { days: Number(v) }; load(); } },
    [["7", "Last 7 days"], ["30", "Last 30 days"], ["90", "Last 90 days"], ["365", "Last 12 months"], ["custom", "Pick dates"]].map(([v, t]) => { const o = el("option", { value: v }, t); if (!range.from && String(range.days) === v) o.selected = true; if (range.from && v === "custom") o.selected = true; return o; }));
  const from = el("input", { type: "date", "aria-label": "From", value: range.from || "" });
  const to = el("input", { type: "date", "aria-label": "To", value: range.to || "" });
  const custom = el("span", { style: range.from ? "" : "display:none" }, from, " to ", to, " ", el("button", { class: "btn ghost", onclick: () => { if (from.value && to.value) { range = { from: from.value, to: to.value }; load(); } } }, "Show"));
  return el("div", { class: "bar" }, sel, custom, el("span", { class: "grow" }),
    el("a", { class: "btn ghost", href: `/portal/download.csv?${qs()}` }, "Download CSV"),
    el("a", { class: "btn", href: `/portal/download.pdf?${qs()}` }, "Download PDF"));
}

async function load() {
  let d;
  try {
    const r = await fetch(`/portal/api/dashboard?${qs()}`, { credentials: "same-origin" });
    if (r.status === 401) { location.href = "/portal"; return; }
    d = await r.json();
    if (!r.ok) throw new Error(d.error || "error");
  } catch (e) {
    app.replaceChildren(el("div", { class: "card" }, "Your dashboard couldn't load just now. Please try again in a minute."));
    return;
  }
  app.replaceChildren(
    el("style", {}, STYLE),
    el("h2", { style: "margin:4px 0 14px" }, d.business_name),
    controls(),
    d.metrics.length ? tiles(d) : null,
    el("div", { style: "height:16px" }),
    trend(d), campaigns(d), heat(d),
  );
}

if (app) load();
export { load };
