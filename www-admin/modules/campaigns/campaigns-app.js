// MissedCall Respondr campaign screens: Library, Builder, Number schedule and split tests, Analytics.
// Plain ES module. Mount with: mountCampaigns(element, api, { tenantId, number, admin })
// `api` wraps the routes in src/campaigns/routes.rs (see makeApi below); preview.html passes a mock.

import { FlowCanvas, NODE_TYPES, GROUP_NAMES, quickCheck } from "./flow-canvas.js";
import { renderDashboard } from "./analytics.js";
import { emojiButton, smsCounterFor } from "./emoji-picker.js";

export function makeApi(base, tenantId, headers = {}) {
  const t = `${base}/respondr/app/tenants/${encodeURIComponent(tenantId)}`;
  const j = async (method, url, body) => {
    const r = await fetch(url, { method, headers: { "content-type": "application/json", ...headers }, body: body ? JSON.stringify(body) : undefined, credentials: "same-origin" });
    const v = await r.json().catch(() => ({}));
    if (!r.ok) throw Object.assign(new Error(v.error || r.statusText), { problems: v.problems || [] });
    return v;
  };
  return {
    nodeTypes: () => j("GET", `${t}/node-types`),
    library: () => j("GET", `${t}/library`),
    downloadUrl: (tid, fmt) => `${t}/library/${tid}/download?format=${fmt}`,
    validate: (flow) => j("POST", `${t}/flows/validate`, flow),
    campaigns: () => j("GET", `${t}/campaigns`),
    fromTemplate: (template_id, name) => j("POST", `${t}/campaigns`, { template_id, name }),
    campaign: (id) => j("GET", `${t}/campaigns/${id}`),
    saveCampaign: (id, body) => j("PUT", `${t}/campaigns/${id}`, body),
    setStatus: (id, status) => j("PUT", `${t}/campaigns/${id}/status`, { status }),
    plan: (n) => j("GET", `${t}/numbers/${encodeURIComponent(n)}/plan`),
    savePlan: (n, body) => j("PUT", `${t}/numbers/${encodeURIComponent(n)}/plan`, body),
    toggle: (n, target, hours) => j("PUT", `${t}/numbers/${encodeURIComponent(n)}/toggle`, { target, hours }),
    untoggle: (n) => j("DELETE", `${t}/numbers/${encodeURIComponent(n)}/toggle`),
    splits: () => j("GET", `${t}/split-tests`),
    newSplit: (body) => j("POST", `${t}/split-tests`, body),
    stopSplit: (id) => j("PUT", `${t}/split-tests/${id}/stop`),
    analytics: (days) => j("GET", `${t}/analytics?days=${days}`),
    // USE vs AVAILABILITY (Duet 01MAY9WHXG): every screen here works while use is off — building,
    // saving and scheduling — but nothing runs until RESPONDR_USE_ENABLED=1.
    useState: () => j("GET", "/api/v1/voice-text/features"),
  };
}

const h = (tag, attrs = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else if (v !== false && v != null) e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k != null) e.append(k.nodeType ? k : String(k));
  return e;
};
const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const hm = (m) => `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
const toMin = (s) => { const [a, b] = s.split(":").map(Number); return (a || 0) * 60 + (b || 0); };

export async function mountCampaigns(root, api, ctx) {
  root.classList.add("rsp");
  // Analytics is always on and is the first screen after sign-in (David, Dec 28).
  const tabs = [["analytics", "Analytics"], ["library", "Template library"], ["builder", "Campaign builder"], ["schedule", "Number schedule and split tests"]];
  let current = "analytics";
  let editing = null;
  const nav = h("div", { class: "tabs" });
  const page = h("div", { class: "page" });
  // The use gate's note (Duet 01MAY9WHXG): campaigns can be built, saved and scheduled either way;
  // this says plainly that running them is off until the owner turns sending on.
  const useNote = h("div", {
    id: "vt-use-off-campaigns",
    style: "border-left:4px solid #d97706;padding:8px 12px;margin-bottom:8px;display:none",
  });
  root.replaceChildren(nav, useNote, page);
  if (api.useState) {
    api.useState().then((f) => {
      if (f && f.use_enabled === false) {
        useNote.textContent = "Campaigns can be built, saved and scheduled here. Running them is switched off until the owner turns sending on (RESPONDR_USE_ENABLED).";
        useNote.style.display = "block";
      }
    }).catch(() => {});
  }
  const go = async (tab, arg) => {
    current = tab;
    if (arg !== undefined) editing = arg;
    nav.replaceChildren(...tabs.map(([k, name]) => h("button", { class: k === current ? "on" : "", onclick: () => go(k) }, name)));
    page.replaceChildren(h("p", { class: "muted" }, "Loading…"));
    try {
      if (tab === "library") await libraryScreen(page, api, go);
      if (tab === "builder") await builderScreen(page, api, editing, go);
      if (tab === "schedule") await scheduleScreen(page, api, ctx);
      if (tab === "analytics") await analyticsScreen(page, api);
    } catch (e) {
      page.replaceChildren(h("p", { class: "problem" }, e.message));
    }
  };
  go(ctx.start || "analytics");
}

// ------------------------------------------------------------------ Library

async function libraryScreen(page, api, go) {
  const items = await api.library();
  const groups = [["Core", (i) => i.template.category !== "add_on"], ["Voice receptionist", (i) => i.template.add_on === "Voice receptionist"], ["Smart texting", (i) => i.template.add_on === "Smart texting"]];
  const filters = { q: "", temp: "", strategy: "", goodFor: "" };
  const strategies = [...new Set(items.map((i) => i.template.labels.strategy))];
  const goodFor = [...new Set(items.flatMap((i) => i.template.labels.good_for))].sort();
  const list = h("div");
  const draw = () => {
    const keep = (i) => {
      const t = i.template, q = filters.q.toLowerCase();
      return (!q || (t.name + t.summary).toLowerCase().includes(q)) && (!filters.temp || t.labels.temperature === filters.temp) && (!filters.strategy || t.labels.strategy === filters.strategy) && (!filters.goodFor || t.labels.good_for.includes(filters.goodFor));
    };
    list.replaceChildren(
      ...groups.map(([name, test]) => {
        const g = items.filter(test).filter(keep);
        if (!g.length) return null;
        return h("section", {}, h("h3", {}, name), h("div", { class: "grid", style: "grid-template-columns:repeat(auto-fill,minmax(300px,1fr))" }, ...g.map((i) => card(i, api, go))));
      }).filter(Boolean),
    );
  };
  const sel = (key, label, opts) => h("select", { onchange: (e) => { filters[key] = e.target.value; draw(); } }, h("option", { value: "" }, label), ...opts.map((o) => h("option", { value: o[0] }, o[1])));
  page.replaceChildren(
    h("div", { class: "row", style: "margin-bottom:12px" },
      h("input", { placeholder: "Search templates", style: "max-width:260px", oninput: (e) => { filters.q = e.target.value; draw(); } }),
      h("div", { style: "width:170px" }, sel("strategy", "Any strategy", strategies.map((s) => [s, s]))),
      h("div", { style: "width:140px" }, sel("temp", "Cold, warm or hot", [["cold", "Cold"], ["warm", "Warm"], ["hot", "Hot"]])),
      h("div", { style: "width:190px" }, sel("goodFor", "Good for any business", goodFor.map((s) => [s, s])))),
    list,
  );
  draw();
}

function card(item, api, go) {
  const t = item.template;
  const dl = (fmt, label) => h("a", { href: api.downloadUrl(t.id, fmt), download: `${t.id}.${fmt}`, class: "small", style: "margin-right:10px" }, label);
  return h("div", { class: "card" },
    h("div", { class: "row", style: "justify-content:space-between" }, h("strong", {}, t.name), item.new_this_month ? h("span", { class: "chip" }, "New this month") : item.assigned || item.delivered ? h("span", { class: "chip" }, "Added for you") : null),
    h("p", { class: "muted small" }, t.summary),
    h("div", {}, h("span", { class: "chip" }, t.labels.strategy), h("span", { class: "chip" }, cap(t.labels.temperature)), t.flow ? h("span", { class: "chip" }, "Flow") : h("span", { class: "chip" }, "Script"), item.locked ? h("span", { class: "chip lock" }, item.lock_reason) : null),
    h("p", { class: "small muted" }, "Good for: ", t.labels.good_for.slice(0, 5).join(", "), t.labels.good_for.length > 5 ? ` and ${t.labels.good_for.length - 5} more` : ""),
    t.labels.we_use_it_for.length ? h("p", { class: "small muted" }, "We use it for: ", t.labels.we_use_it_for.join(", ")) : null,
    t.to_confirm?.length ? h("p", { class: "warn" }, "Waiting on a decision: YES and NO actions") : null,
    h("div", { class: "row", style: "justify-content:space-between;margin-top:8px" },
      h("div", {}, dl("docx", "Word"), dl("txt", "Text"), dl("json", "JSON")),
      t.flow ? h("button", { class: "primary", disabled: item.locked, onclick: async () => { const c = await api.fromTemplate(t.id); go("builder", c.id); } }, "Use this template") : h("span", { class: "small muted" }, "Wording for the add-on")),
  );
}
const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1);

// ------------------------------------------------------------------ Builder

async function builderScreen(page, api, campaignId, go) {
  const campaigns = await api.campaigns();
  if (!campaignId && campaigns.length) campaignId = campaigns[0].id;
  if (!campaignId) {
    page.replaceChildren(h("div", { class: "card" }, h("p", {}, "No campaigns yet. Pick a template in the library to start one."), h("button", { class: "primary", onclick: () => go("library") }, "Open the library")));
    return;
  }
  const { campaign, problems } = await api.campaign(campaignId);
  const types = await api.nodeTypes();
  const available = Object.fromEntries(types.nodes.map((n) => [n.type, n.available]));
  const status = h("span", { class: "chip" });
  const probBox = h("div");
  const inspector = h("div", { class: "inspector" });
  const wrap = h("div", { class: "canvas-wrap" });
  let dirty = false;
  const showProblems = (p) => {
    probBox.replaceChildren(...(p.length ? p.map((x) => h("div", { class: x.error ? "problem" : "warn" }, (x.error ? "Fix: " : "Note: ") + x.message)) : [h("div", { class: "small muted" }, "No problems found.")]));
    canvas.setProblems(p);
  };
  const canvas = new FlowCanvas(wrap, campaign.flow, {
    available,
    onSelect: (n) => drawInspector(inspector, n, canvas),
    onChange: () => { dirty = true; status.textContent = "Unsaved changes"; showProblems(quickCheck(canvas.getFlow())); },
  });
  const palette = h("div", { class: "palette" }, h("div", { class: "small muted" }, "Drag a step onto the canvas."));
  const byGroup = {};
  for (const n of types.nodes) (byGroup[NODE_TYPES[n.type]?.group || "flow"] ||= []).push(n);
  for (const [g, list] of Object.entries(byGroup)) {
    palette.append(h("h4", {}, GROUP_NAMES[g] || g));
    for (const n of list) {
      const voiceOnly = n.voice && campaign.flow.trigger !== "inbound_call";
      const off = !n.available || voiceOnly;
      const item = h("div", { class: "pal" + (off ? " off" : ""), draggable: !off, title: !n.available ? `Needs ${n.needs.replace(/_/g, " ")}` : voiceOnly ? "Needs a live call: only for campaigns that answer calls" : n.name },
        h("span", { class: "dot", style: `background:var(--node-${NODE_TYPES[n.type]?.group || "flow"})` }, NODE_TYPES[n.type]?.icon || "?"), n.name);
      if (!off) item.addEventListener("dragstart", (e) => e.dataTransfer.setData("text/respondr-node", n.type));
      palette.append(item);
    }
  }
  const save = async () => {
    try {
      const r = await api.saveCampaign(campaign.id, { flow: canvas.getFlow(), name: nameInput.value, vars: saveVars() });
      dirty = false;
      status.textContent = "Saved";
      showProblems(r.problems);
      if (r.campaign) campaign.vars = r.campaign.vars || {};
    } catch (e) {
      status.textContent = "Not saved";
      showProblems(e.problems.length ? e.problems : [{ message: e.message, error: true }]);
    }
  };
  const nameInput = h("input", { value: campaign.name, style: "max-width:320px;font-weight:600", oninput: () => { dirty = true; status.textContent = "Unsaved changes"; } });
  // Placeholder defaults for THIS campaign ({business}, {service}, {booking_link} ...). Empty =
  // the account's own value from Workspace & Brand / knowledge.
  const VAR_FIELDS = [
    ["business", "Business name"], ["owner_name", "Owner name"], ["service", "Main service"],
    ["booking_link", "Booking link"], ["caller_first_name", "Caller first name"], ["hours", "Hours"],
    ["website", "Website"], ["next_open_date", "Next open date"], ["next_open_time", "Next open time"],
  ];
  const vars = { ...(campaign.vars || {}) };
  const saveVars = () => {
    const out = {};
    for (const [k] of VAR_FIELDS) {
      const v = (vars[k] || "").trim();
      if (v) out[k] = v;
    }
    return out;
  };
  const defaultsBlock = h("div", { id: "vt-placeholder-defaults" },
    h("strong", {}, "Placeholder defaults"),
    h("p", { class: "small muted" }, "These fill the words in curly brackets in this campaign's texts. Leave one empty to use the account's own value."),
    h("div", { class: "grid", style: "grid-template-columns:repeat(3,minmax(180px,1fr))" },
      ...VAR_FIELDS.map(([k, label]) => h("div", {},
        h("label", {}, `${label} {${k}}`),
        h("input", { value: vars[k] || "", oninput: (e) => { vars[k] = e.target.value; dirty = true; status.textContent = "Unsaved changes"; } })))));
  // Keyword filter (inbound-text campaigns only): the whole first message must match one of
  // these. Empty = any first text starts the campaign.
  let keywordsBlock = null;
  if (campaign.flow.trigger === "inbound_text") {
    let keywords = [...(campaign.flow.trigger_keywords || [])];
    const kwWrap = h("div", { class: "row", id: "vt-keyword-chips", style: "flex-wrap:wrap;gap:6px" });
    const applyKeywords = () => {
      const f = canvas.getFlow();
      f.trigger_keywords = keywords;
      canvas.setFlow(f);
      drawInspector(inspector, null, canvas);
      dirty = true;
      status.textContent = "Unsaved changes";
    };
    const addKeywords = (raw) => {
      let added = false;
      for (const part of String(raw).split(",")) {
        const k = part.trim();
        if (k && !keywords.some((x) => x.toLowerCase() === k.toLowerCase())) { keywords.push(k); added = true; }
      }
      if (added) { drawKeywords(); applyKeywords(); }
    };
    const kwInput = h("input", { placeholder: "Add a keyword (for example GUIDE)", style: "max-width:220px", onkeydown: (e) => { if (e.key === "Enter") { addKeywords(e.target.value); e.target.value = ""; } } });
    const drawKeywords = () => {
      kwWrap.replaceChildren(
        ...keywords.map((k, i) => h("span", { class: "chip" }, k, " ", h("button", { title: "Remove keyword", style: "margin-left:4px;padding:0 5px", onclick: () => { keywords.splice(i, 1); drawKeywords(); applyKeywords(); } }, "×"))),
        kwInput,
        h("button", { onclick: () => { addKeywords(kwInput.value); kwInput.value = ""; } }, "Add keyword"),
      );
    };
    drawKeywords();
    keywordsBlock = h("div", { id: "vt-keyword-filter", style: "margin-bottom:12px" },
      h("strong", {}, "Starts on these keywords"),
      h("p", { class: "small muted" }, "A first text starts this campaign only when the whole message matches one of these words or phrases (capitals and punctuation are ignored). Leave the list empty to start on any first text. STOP, START and HELP always go to consent first."),
      kwWrap);
  }
  const pick = h("select", { style: "max-width:260px", onchange: (e) => go("builder", e.target.value) }, ...campaigns.map((c) => h("option", { value: c.id, selected: c.id === campaign.id }, `${c.name} (${c.status})`)));
  page.replaceChildren(
    h("div", { class: "row", style: "margin-bottom:10px" }, pick, nameInput, status,
      h("span", { class: "chip" }, { inbound_call: "Starts: someone calls", missed_call: "Starts: a missed call", inbound_text: "Starts: someone texts first" }[campaign.flow.trigger]),
      h("button", { onclick: () => canvas.fit() }, "Fit to screen"),
      h("button", { onclick: async () => showProblems((await api.validate(canvas.getFlow())).problems) }, "Check"),
      h("button", { class: "primary", onclick: save }, "Save"),
      h("button", { onclick: async () => {
        if (dirty) await save();
        try { const c = await api.setStatus(campaign.id, campaign.status === "live" ? "paused" : "live"); campaign.status = c.status; status.textContent = c.status === "live" ? "Live" : "Paused"; }
        catch (e) { showProblems(e.problems.length ? e.problems : [{ message: e.message, error: true }]); }
      } }, campaign.status === "live" ? "Pause" : "Go live")),
    h("div", { class: "builder" }, palette, wrap, inspector),
    h("div", { class: "card", style: "margin-top:10px" }, keywordsBlock, defaultsBlock),
    h("div", { class: "card", style: "margin-top:10px" }, h("strong", {}, "Checks"), probBox),
  );
  status.textContent = campaign.status === "live" ? "Live" : cap(campaign.status);
  drawInspector(inspector, null, canvas);
  requestAnimationFrame(() => canvas.fit());
  showProblems(problems);
}

function drawInspector(box, node, canvas) {
  if (!node) {
    box.replaceChildren(h("h3", {}, "Campaign flow"), h("p", { class: "small muted" }, "Select a step to edit it. Drag from an output chip under a step onto another step to connect them. Select a line or step and press Delete to remove it."), h("p", { class: "small muted" }, "Texts can use {business}, {owner_name}, {service}, {booking_link}, {caller_first_name}, {hours}, {website}, {next_open_date}, {next_open_time}. Change their values in Placeholder defaults below."));
    return;
  }
  const t = NODE_TYPES[node.type];
  const set = (patch) => canvas.updateNode(node.id, patch);
  const text = (key, label, rows) => [h("label", {}, label), h(rows ? "textarea" : "input", { oninput: (e) => set({ [key]: e.target.value }), ...(rows ? {} : { value: node[key] ?? "" }) }, rows ? node[key] ?? "" : null)];
  const num = (key, label, min, max) => [h("label", {}, label), h("input", { type: "number", min, max, value: node[key] ?? "", oninput: (e) => set({ [key]: Number(e.target.value) }) })];
  const list = (key, label) => [h("label", {}, label + " (comma separated)"), h("input", { value: (node[key] || []).join(", "), onchange: (e) => set({ [key]: e.target.value.split(",").map((s) => s.trim()).filter(Boolean) }) })];
  const fields = [];
  switch (node.type) {
    case "play_recording": fields.push(...text("text", "Words to read aloud", true), h("label", {}, "Or a recording (https link to an mp3)"), h("input", { value: node.audio_url || "", oninput: (e) => set({ audio_url: e.target.value || null }) })); break;
    case "menu": fields.push(...text("prompt", "What the caller hears", true), ...list("digits", "Keys"), ...num("timeout_secs", "Seconds to wait for a key", 3, 30)); break;
    case "capture_voicemail": fields.push(...text("prompt", "Prompt before the beep", true), ...num("max_secs", "Longest message, in seconds", 10, 300)); break;
    case "send_sms": {
      // Emoji picker + encoding-aware counter (GSM-7 160/153 vs UCS-2 70/67; an emoji switches the
      // whole text to UCS-2 and the segment count moves the moment it is added).
      const ta = h("textarea", { oninput: (e) => { set({ text: e.target.value }); } }, node.text || "");
      const tools = h("div", { class: "small muted", style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" });
      tools.append(emojiButton(ta), smsCounterFor(ta));
      fields.push(h("label", {}, "Text"), ta, tools);
      break;
    }
    case "wait_for_reply": fields.push(...list("yes_words", "Counts as YES"), ...list("no_words", "Counts as NO"), ...num("wait_hours", "Hours to wait for a reply", 1, 336), h("p", { class: "small muted" }, "STOP and other opt-out words always stop texts and never count as YES or NO.")); break;
    case "offer_times": fields.push(...text("intro", "Line before the times", false), h("p", { class: "small muted" }, "The next three open times are read from the CoreSwift calendar when the text goes out. Replying 1, 2 or 3 books after checking the time is still free. If the calendar can't be read, the booking link goes instead.")); break;
    case "send_booking_link": { fields.push(...text("text", "Text (must include {booking_link})", true)); { const ta = fields[fields.length - 1]; const tools = h("div", { class: "small muted", style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" }); tools.append(emojiButton(ta), smsCounterFor(ta)); fields.push(tools); } break; }
    case "offer_callback": { fields.push(...text("text", "Text to the lead (optional)", true)); { const ta = fields[fields.length - 1]; const tools = h("div", { class: "small muted", style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" }); tools.append(emojiButton(ta), smsCounterFor(ta)); fields.push(tools); } break; }
    case "notify_owner": { fields.push(...text("text", "Alert to the owner", true)); { const ta = fields[fields.length - 1]; const tools = h("div", { class: "small muted", style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap" }); tools.append(emojiButton(ta), smsCounterFor(ta)); fields.push(tools); } break; }
    case "owner_summary": fields.push(...text("text", "Line in the owner's daily summary (no text goes out now)", true)); break;
    case "close_lead": fields.push(...text("reason", "Reason (for reports)", false)); break;
    case "transfer": fields.push(...text("announce", "Said before the transfer", false)); break;
    case "wait": fields.push(...num("minutes", "Minutes", 1, 20160)); break;
    case "split_test": {
      fields.push(...text("test_key", "Test name", false), h("label", {}, "Routes and weights, like a:50, b:50"), h("input", { value: (node.routes || []).map((r) => `${r.port}:${r.weight}`).join(", "), onchange: (e) => set({ routes: e.target.value.split(",").map((s) => s.trim()).filter(Boolean).map((s) => { const [p, w] = s.split(":"); return { port: p.trim().toLowerCase(), weight: Number(w) || 1 }; }) }) }), h("p", { class: "small muted" }, "Each person always gets the same route. Results are on the Analytics tab."));
      break;
    }
    case "schedule": {
      const rows = h("div");
      const draw = () => rows.replaceChildren(...(node.branches || []).map((b, i) => h("div", { class: "card", style: "padding:8px;margin:6px 0" },
        h("input", { value: b.port, onchange: (e) => { node.branches[i].port = e.target.value.trim().toLowerCase(); set({ branches: node.branches }); } }),
        h("div", { class: "row small", style: "margin:6px 0" }, ...DAYS.map((d, di) => h("label", { style: "margin:0" }, h("input", { type: "checkbox", style: "width:auto", checked: b.window.days.includes(di), onchange: (e) => { const s = new Set(b.window.days); e.target.checked ? s.add(di) : s.delete(di); b.window.days = [...s].sort(); set({ branches: node.branches }); } }), d))),
        h("div", { class: "row" }, h("input", { type: "time", value: hm(b.window.start_min), style: "width:110px", onchange: (e) => { b.window.start_min = toMin(e.target.value); set({ branches: node.branches }); } }), "to", h("input", { type: "time", value: hm(b.window.end_min % 1440), style: "width:110px", onchange: (e) => { b.window.end_min = toMin(e.target.value) || 1440; set({ branches: node.branches }); } })))));
      draw();
      fields.push(h("p", { class: "small muted" }, "Business time zone. Anything outside these windows goes to Otherwise."), rows, h("button", { onclick: () => { node.branches = [...(node.branches || []), { port: `window${(node.branches || []).length + 1}`, window: { days: [], start_min: 480, end_min: 1020 } }]; set({ branches: node.branches }); draw(); } }, "Add a time window"));
      break;
    }
  }
  box.replaceChildren(
    h("h3", {}, t?.name || node.type),
    h("label", {}, "Name on the canvas"),
    h("input", { value: node.label || "", oninput: (e) => set({ label: e.target.value }) }),
    ...fields,
    node.type === "start" ? null : h("button", { style: "margin-top:14px", onclick: () => canvas.removeSelected() }, "Remove this step"),
  );
}

// ------------------------------------------------------------------ Number schedule and split tests

async function scheduleScreen(page, api, ctx) {
  const [campaigns, planRes, splits] = await Promise.all([api.campaigns(), api.plan(ctx.number), api.splits().catch(() => [])]);
  const plan = planRes.plan || { slots: [], default_target: null, manual: null };
  const colors = ["var(--series-1)", "var(--series-2)", "var(--series-3)", "var(--node-booking)", "var(--node-routing)"];
  const targets = [...campaigns.map((c) => ({ key: `c:${c.id}`, name: c.name, live: c.status === "live", t: { type: "campaign", campaign_id: c.id } })), ...splits.filter((s) => s.status === "running").map((s) => ({ key: `s:${s.id}`, name: `Split test: ${s.name}`, live: true, t: { type: "split", test_id: s.id } }))];
  const keyOf = (t) => (t ? (t.type === "campaign" ? `c:${t.campaign_id}` : `s:${t.test_id}`) : "");
  const nameOf = (t) => targets.find((x) => x.key === keyOf(t))?.name || "nothing";
  const colorOf = (t) => colors[Math.max(0, targets.findIndex((x) => x.key === keyOf(t))) % colors.length];
  const targetSelect = (cur, onchange, allowNone) => h("select", { onchange: (e) => onchange(targets.find((x) => x.key === e.target.value)?.t || null) }, allowNone ? h("option", { value: "" }, "Nothing (Respondr as today)") : null, ...targets.map((x) => h("option", { value: x.key, selected: x.key === keyOf(cur) }, x.name + (x.live ? "" : " (not live)"))));
  const msg = h("div");
  const week = h("div", { class: "week" });
  const drawWeek = () => {
    week.replaceChildren(h("div"), ...[...Array(24)].map((_, i) => h("div", { class: "lbl small" }, i % 3 === 0 ? `${i}` : "")));
    DAYS.forEach((d, di) => {
      week.append(h("div", { class: "lbl" }, d));
      for (let hr = 0; hr < 24; hr++) {
        const s = plan.slots.find((x) => { const w = x.window, m = hr * 60; const day = (dd) => !w.days.length || w.days.includes(dd); return w.start_min <= w.end_min ? day(di) && m >= w.start_min && m < w.end_min : (day(di) && m >= w.start_min) || (day((di + 6) % 7) && m < w.end_min); });
        const t = s ? s.target : plan.default_target;
        week.append(h("div", { title: `${d} ${hr}:00: ${s ? s.label + ", " : "default, "}${nameOf(t)}`, style: `background:${t ? colorOf(t) : "var(--surface-2)"};opacity:${s ? 1 : 0.45}` }));
      }
    });
  };
  const slotsBox = h("div");
  const drawSlots = () => slotsBox.replaceChildren(...plan.slots.map((s, i) => h("div", { class: "card", style: "margin:8px 0" },
    h("div", { class: "row" }, h("input", { value: s.label, style: "max-width:220px", oninput: (e) => (s.label = e.target.value) }), targetSelect(s.target, (t) => { s.target = t; drawWeek(); }), h("button", { onclick: () => { plan.slots.splice(i, 1); drawSlots(); drawWeek(); } }, "Remove")),
    h("div", { class: "row small", style: "margin-top:6px" }, ...DAYS.map((d, di) => h("label", { style: "margin:0" }, h("input", { type: "checkbox", style: "width:auto", checked: s.window.days.includes(di), onchange: (e) => { const set = new Set(s.window.days); e.target.checked ? set.add(di) : set.delete(di); s.window.days = [...set].sort(); drawWeek(); } }), d)),
      h("input", { type: "time", value: hm(s.window.start_min), style: "width:110px", onchange: (e) => { s.window.start_min = toMin(e.target.value); drawWeek(); } }), "to",
      h("input", { type: "time", value: hm(s.window.end_min % 1440), style: "width:110px", onchange: (e) => { s.window.end_min = toMin(e.target.value) || 1440; drawWeek(); } })))));
  const active = planRes.active_now;
  let toggleTarget = targets[0]?.t || null, toggleHours = 4;
  page.replaceChildren(
    h("div", { class: "card" }, h("strong", {}, `Running now on ${ctx.number}: `), active ? `${nameOf(active.target)} (${active.why.from === "manual" ? "manual switch" : active.why.from === "slot" ? active.why.label : "default"})` : "nothing (Respondr as today)",
      h("p", { class: "small muted" }, "One campaign runs on this number at a time. A manual switch wins, then the first time slot that matches, then the default. Quiet hours, opt-outs, consent and the kill switch still apply to every campaign.")),
    h("div", { class: "grid", style: "grid-template-columns: 1fr 1fr; margin-top:12px" },
      h("div", { class: "card" }, h("strong", {}, "Switch now"), h("div", { class: "row", style: "margin-top:8px" }, targetSelect(toggleTarget, (t) => (toggleTarget = t)),
        h("select", { style: "width:150px", onchange: (e) => (toggleHours = e.target.value ? Number(e.target.value) : null) }, ...[[1, "for 1 hour"], [4, "for 4 hours"], [24, "for a day"], ["", "until I switch back"]].map(([v, l]) => h("option", { value: v, selected: v === 4 }, l))),
        h("button", { class: "primary", onclick: async () => { try { await api.toggle(ctx.number, toggleTarget, toggleHours); msg.replaceChildren(h("p", { class: "small" }, "Switched.")); } catch (e) { msg.replaceChildren(h("p", { class: "problem" }, e.message)); } } }, "Switch"),
        plan.manual ? h("button", { onclick: async () => { await api.untoggle(ctx.number); msg.replaceChildren(h("p", { class: "small" }, "Back on the schedule.")); } }, "Back to the schedule") : null)),
      h("div", { class: "card" }, h("strong", {}, "Default when no time slot matches"), h("div", { style: "margin-top:8px" }, targetSelect(plan.default_target, (t) => { plan.default_target = t; drawWeek(); }, true)))),
    h("div", { class: "card", style: "margin-top:12px" }, h("div", { class: "row", style: "justify-content:space-between" }, h("strong", {}, "Week at a glance"), h("span", { class: "small muted" }, "Faded hours run the default.")), week,
      h("div", { class: "legend", style: "margin-top:8px" }, ...targets.map((x) => h("span", {}, h("i", { style: `background:${colorOf(x.t)}` }), x.name)))),
    h("div", { class: "card", style: "margin-top:12px" }, h("strong", {}, "Time slots"), h("p", { class: "small muted" }, "Example: missed-call text-back on Monday and Wednesday, inbound texts on Thursday and Friday, the call menu after 6 pm."), slotsBox,
      h("div", { class: "row" }, h("button", { onclick: () => { plan.slots.push({ id: `slot-${Date.now()}`, label: "New time slot", window: { days: [0], start_min: 0, end_min: 1440 }, target: targets[0]?.t }); drawSlots(); drawWeek(); } }, "Add a time slot"),
        h("button", { class: "primary", onclick: async () => { try { const r = await api.savePlan(ctx.number, { slots: plan.slots, default_target: plan.default_target }); msg.replaceChildren(...(r.problems.length ? r.problems.map((p) => h("div", { class: p.error ? "problem" : "warn" }, p.message)) : [h("p", { class: "small" }, "Schedule saved.")])); } catch (e) { msg.replaceChildren(...(e.problems.length ? e.problems : [{ message: e.message }]).map((p) => h("div", { class: "problem" }, p.message))); } } }, "Save schedule")), msg),
    splitBox(api, campaigns, splits),
  );
  drawSlots();
  drawWeek();
}

function splitBox(api, campaigns, splits) {
  const form = { name: "", a: campaigns[0]?.id, b: campaigns[1]?.id, wa: 50, goal: "booked", min: 50 };
  const out = h("div");
  const sel = (key) => h("select", { onchange: (e) => (form[key] = e.target.value) }, ...campaigns.map((c) => h("option", { value: c.id, selected: c.id === form[key] }, c.name)));
  return h("div", { class: "card", style: "margin-top:12px" },
    h("strong", {}, "Split tests"),
    h("p", { class: "small muted" }, "Run two campaigns on the same number and see which gets more replies, YES answers or bookings. Each caller always gets the same campaign. Add a running test to a time slot or the default above."),
    ...splits.map((s) => h("div", { class: "row small", style: "margin:4px 0" }, h("strong", {}, s.name), h("span", { class: "chip" }, s.status), `goal: ${s.goal}, ${s.arms.map((a) => `${a.key.toUpperCase()} ${a.weight}%`).join(" / ")}`, s.status === "running" ? h("button", { onclick: async () => { await api.stopSplit(s.id); out.textContent = "Stopped."; } }, "Stop") : null)),
    h("div", { class: "grid", style: "grid-template-columns: repeat(3, 1fr); margin-top:8px" },
      h("div", {}, h("label", {}, "Name"), h("input", { oninput: (e) => (form.name = e.target.value) })),
      h("div", {}, h("label", {}, "Campaign A"), sel("a")),
      h("div", {}, h("label", {}, "Campaign B"), sel("b")),
      h("div", {}, h("label", {}, "Share for A, in %"), h("input", { type: "number", value: 50, min: 5, max: 95, oninput: (e) => (form.wa = Number(e.target.value)) })),
      h("div", {}, h("label", {}, "Winner is the one with more"), h("select", { onchange: (e) => (form.goal = e.target.value) }, h("option", { value: "booked" }, "bookings"), h("option", { value: "yes" }, "YES replies"), h("option", { value: "replied" }, "replies"))),
      h("div", {}, h("label", {}, "People per side before calling a winner"), h("input", { type: "number", value: 50, min: 10, oninput: (e) => (form.min = Number(e.target.value)) }))),
    h("button", { class: "primary", style: "margin-top:10px", onclick: async () => {
      try { await api.newSplit({ name: form.name || "Split test", goal: form.goal, min_sample: form.min, arms: [{ key: "a", campaign_id: form.a, weight: form.wa }, { key: "b", campaign_id: form.b, weight: 100 - form.wa }] }); out.textContent = "Split test started. Put it on a time slot or the default to run it."; }
      catch (e) { out.textContent = e.message; }
    } }, "Start split test"), out);
}

// ------------------------------------------------------------------ Analytics

async function analyticsScreen(page, api) {
  let days = 30;
  const body = h("div");
  const draw = async () => {
    body.replaceChildren(h("p", { class: "muted" }, "Loading…"));
    renderDashboard(body, await api.analytics(days), { admin: false });
  };
  page.replaceChildren(h("div", { class: "row", style: "margin-bottom:12px" }, ...[[7, "Last 7 days"], [30, "Last 30 days"], [90, "Last 90 days"]].map(([d, l]) => h("button", { class: d === days ? "primary" : "", onclick: (e) => { days = d; [...e.target.parentNode.children].forEach((b) => b.classList.remove("primary")); e.target.classList.add("primary"); draw(); } }, l))), body);
  draw();
}

// ------------------------------------------------------------------ Admin menu (SwiftSoftware)

/** adminApi: { templates(), assign(tid, tenantIds), unassign(tid, tenant), downloadUrl(tid, fmt), analytics(days), tenants(), plans(), setPlans(tid, body), drops(), saveDrop(body), deleteDrop(id), releaseDrop(id) } */
export async function mountAdmin(root, adminApi) {
  root.classList.add("rsp");
  const nav = h("div", { class: "tabs" });
  const page = h("div", { class: "page" });
  root.replaceChildren(nav, page);
  const nextMonth = () => {
    const d = new Date();
    d.setDate(1);
    d.setMonth(d.getMonth() + 1);
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`;
  };
  const go = async (tab) => {
    nav.replaceChildren(...[["analytics", "All clients analytics"], ["library", "Master template library"], ["drops", "Monthly template drops"]].map(([k, n]) => h("button", { class: k === tab ? "on" : "", onclick: () => go(k) }, n)));
    if (tab === "library") {
      const [rows, tenants, plans] = await Promise.all([adminApi.templates(), adminApi.tenants(), adminApi.plans ? adminApi.plans() : Promise.resolve([])]);
      page.replaceChildren(h("p", { class: "small muted" }, "Every template, built in or made here. The library copy stays the master — a client gets their own copy when they use it. Assign one to a client account to add it to that client's library. Pick the plans a template belongs to (none = every plan) and an optional release date: a plan-limited template is shown only to accounts on that plan, from that day."),
        h("table", {}, h("tr", {}, h("th", {}, "Template"), h("th", {}, "Labels"), h("th", {}, "Needs"), h("th", {}, "Plans and release"), h("th", {}, "Assigned to"), h("th", {}, "Download"), h("th", {}, "Assign")),
          ...rows.map(({ template: t, assigned_to }) => {
            const pick = h("select", { style: "width:160px" }, ...tenants.map((x) => h("option", { value: x.id }, x.name)));
            const planBoxes = h("select", { multiple: true, style: "width:150px;height:64px" }, ...plans.map((p) => h("option", { value: p.slug, selected: (t.plan_slugs || []).includes(p.slug) }, p.name)));
            const date = h("input", { type: "date", value: t.released_on || "", style: "width:135px" });
            return h("tr", {},
              h("td", {}, h("strong", {}, t.name), h("div", { class: "small muted" }, t.built_in ? "Built in" : "Custom", t.to_confirm?.length ? ", waiting on a decision" : "")),
              h("td", { class: "small" }, `${t.labels.strategy}, ${t.labels.temperature}`),
              h("td", { class: "small" }, t.add_on || "Every plan"),
              h("td", { class: "small" }, h("div", {}, (t.plan_slugs || []).length ? t.plan_slugs.join(", ") : "Every plan", t.released_on ? ` · from ${t.released_on}` : ""),
                plans.length ? h("div", { class: "row" }, planBoxes, date, h("button", { onclick: async () => { await adminApi.setPlans(t.id, { plan_slugs: [...planBoxes.selectedOptions].map((o) => o.value), released_on: date.value || null }); go("library"); } }, "Save plans")) : null),
              h("td", { class: "small" }, assigned_to.length ? assigned_to.map((id) => tenants.find((x) => x.id === id)?.name || id).join(", ") : "Nobody yet"),
              h("td", { class: "small" }, ...["docx", "txt", "json"].map((f) => h("a", { href: adminApi.downloadUrl(t.id, f), download: `${t.id}.${f}`, style: "margin-right:8px" }, f))),
              h("td", {}, h("div", { class: "row" }, pick, h("button", { onclick: async () => { await adminApi.assign(t.id, [pick.value]); go("library"); } }, "Assign"))));
          })));
    } else if (tab === "drops") {
      const [drops, rows, plans] = await Promise.all([adminApi.drops(), adminApi.templates(), adminApi.plans ? adminApi.plans() : Promise.resolve([])]);
      const name = h("input", { placeholder: "Drop name, e.g. January templates", style: "max-width:240px" });
      const month = h("input", { type: "month", value: nextMonth() });
      const planBoxes = h("select", { multiple: true, style: "width:180px;height:80px" }, ...plans.map((p) => h("option", { value: p.slug }, p.name)));
      const tplSel = h("select", { multiple: true, style: "width:320px;height:80px" }, ...rows.map(({ template: t }) => h("option", { value: t.id }, t.name)));
      const msg = h("p", { class: "small muted" }, "");
      page.replaceChildren(
        h("div", { class: "card" }, h("strong", {}, "Queue a monthly drop"),
          h("p", { class: "small muted" }, "Pick library templates and the plans that get them (none = every plan). On the release month's first day each matching account gets one copy of every template in the drop, marked New this month. A template in a drop stays out of every library until it is delivered."),
          h("div", { class: "row" }, name, month),
          h("div", { class: "row" }, h("span", { class: "small" }, "Plans"), planBoxes, h("span", { class: "small" }, "Templates"), tplSel),
          h("div", { class: "row" }, h("button", { class: "primary", onclick: async () => {
            try {
              await adminApi.saveDrop({ name: name.value || `Drop ${month.value}`, release_month: month.value, plan_slugs: [...planBoxes.selectedOptions].map((o) => o.value), template_ids: [...tplSel.selectedOptions].map((o) => o.value) });
              go("drops");
            } catch (e) { msg.textContent = e.message; }
          } }, "Save drop")), msg),
        h("table", {}, h("tr", {}, h("th", {}, "Drop"), h("th", {}, "Release"), h("th", {}, "Plans"), h("th", {}, "Templates"), h("th", {}, "Status"), h("th", {}, "Delivered"), h("th", {}, "")),
          ...drops.map(({ drop: d, delivered }) => h("tr", {},
            h("td", {}, h("strong", {}, d.name), h("div", { class: "small muted" }, d.id)),
            h("td", { class: "small" }, `${d.release_month} (${d.release_date})`),
            h("td", { class: "small" }, d.plan_slugs.length ? d.plan_slugs.join(", ") : "Every plan"),
            h("td", { class: "small" }, String(d.template_ids.length)),
            h("td", { class: "small" }, d.status),
            h("td", { class: "small" }, String(delivered)),
            h("td", {}, h("div", { class: "row" }, d.status === "queued" ? h("button", { class: "primary", onclick: async () => { await adminApi.releaseDrop(d.id); go("drops"); } }, "Release now") : null, h("button", { onclick: async () => { await adminApi.deleteDrop(d.id); go("drops"); } }, "Delete")))))));
    } else {
      const body = h("div");
      page.replaceChildren(body);
      renderDashboard(body, await adminApi.analytics(30), { admin: true });
    }
  };
  go("analytics");
}
