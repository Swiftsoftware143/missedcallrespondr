// MissedCall Respondr campaign builder: the campaign-flow vocabulary (NODE_TYPES, GROUP_NAMES,
// ports, quickCheck) plus a thin adapter that DRAWS it with the fleet-shared block-map canvas.
//
// The drawing (boxes, output chips, lines, pan, wheel zoom, drag to arrange, drag an output onto
// a box to connect, the delete toolbar, problem outlines) lives in ONE component shared with
// Agent Hub (kanban t_90bc08b0):
//   ./shared/flow-canvas.js + ./shared/flow-canvas.css   (byte-identical copies)
//   canonical master: /opt/swift/shared/js/flow-canvas.js   (scripts/flow-canvas-parity.sh)
//
// This file keeps Respondr's own flow format — the crate's Flow JSON: nodes with `type` plus
// flattened fields, edges {from, port, to} — and the public surface campaigns-app.js calls:
//   new FlowCanvas(host, flow, { onSelect(node|null), onChange(flow), available })
//   setFlow, getFlow, setProblems, node, addNode, updateNode, removeSelected, fit
// Every edit still ends in onChange(flow), so the builder's dirty flag, quickCheck and the save
// path work exactly as before.

import { FlowCanvas as BlockCanvas, FLOW_CANVAS_VERSION } from "./shared/flow-canvas.js";

export { FLOW_CANVAS_VERSION };

export const NODE_TYPES = {
  start: { name: "Start", group: "flow", icon: "▶", ports: () => ["next"] },
  play_recording: { name: "Play recording", group: "call", icon: "🔊", ports: () => ["next"], defaults: { text: "Thanks for calling {business}." } },
  menu: { name: "Menu (press a key)", group: "call", icon: "#", ports: (n) => [...(n.digits || []), "timeout", "invalid"], defaults: { prompt: "To leave a voicemail, press 1.", digits: ["1"], timeout_secs: 6 } },
  capture_voicemail: { name: "Take a voicemail", group: "call", icon: "●", ports: () => ["next"], defaults: { prompt: "Please leave your name and what you need after the beep. Your message will be recorded.", max_secs: 120 } },
  transfer: { name: "Transfer to owner", group: "call", icon: "⇄", ports: () => [], defaults: { announce: "Connecting you now." } },
  receptionist: { name: "Voice receptionist", group: "call", icon: "☎", ports: () => [] },
  hangup: { name: "Hang up", group: "call", icon: "✕", ports: () => ["next"] },
  send_sms: { name: "Send text", group: "text", icon: "✉", ports: () => ["next"], defaults: { text: "Hi, this is {business}." } },
  wait_for_reply: { name: "Wait for YES / NO", group: "text", icon: "?", ports: () => ["yes", "no", "no_match", "timeout"], defaults: { yes_words: ["yes", "y", "yeah", "sure", "ok"], no_words: ["no", "n", "nope", "no thanks"], wait_hours: 48 } },
  offer_times: { name: "Offer open times", group: "booking", icon: "📅", ports: () => ["next"], defaults: { intro: "Here are the next open times:" } },
  send_booking_link: { name: "Send booking link", group: "booking", icon: "🔗", ports: () => ["next"], defaults: { text: "Pick a time here: {booking_link}" } },
  offer_callback: { name: "Ask for a callback", group: "team", icon: "↩", ports: () => ["next"], defaults: { text: "" } },
  notify_owner: { name: "Alert the owner", group: "team", icon: "!", ports: () => ["next"], defaults: { text: "New lead. Please follow up." } },
  owner_summary: { name: "Add to daily summary", group: "team", icon: "≡", ports: () => ["next"], defaults: { text: "Replied NO. Closed as not interested." } },
  close_lead: { name: "Close the lead", group: "team", icon: "⊘", ports: () => ["next"], defaults: { reason: "" } },
  split_test: { name: "Split test", group: "routing", icon: "⑂", ports: (n) => (n.routes || []).map((r) => r.port), defaults: { test_key: "test-1", routes: [{ port: "a", weight: 50 }, { port: "b", weight: 50 }] } },
  schedule: { name: "Day and time", group: "routing", icon: "◷", ports: (n) => [...(n.branches || []).map((b) => b.port), "otherwise"], defaults: { branches: [{ port: "open", window: { days: [0, 1, 2, 3, 4], start_min: 480, end_min: 1020 } }] } },
  wait: { name: "Wait", group: "routing", icon: "⏳", ports: () => ["next"], defaults: { minutes: 60 } },
  end: { name: "End", group: "flow", icon: "■", ports: () => [] },
};
export const GROUP_NAMES = { flow: "Flow", call: "Call", text: "Text", booking: "Booking", team: "Team", routing: "Routing" };
const OPTIONAL = { hangup: ["next"], close_lead: ["next"] };
const VOICE = new Set(["play_recording", "menu", "capture_voicemail", "transfer", "receptionist", "hangup"]);

// Respondr step group -> the shared canvas accent group (the canvas owns the palette; the box
// still carries Respondr's own group name as a badge, and Start / End keep their own colour).
const CANVAS_GROUP = { flow: "start", call: "photo", text: "question", booking: "agent", team: "reward", routing: "handoff" };
const BOX_W = 232; // the shared canvas box width, for dropping a palette step under the cursor

export function ports(node) {
  const t = NODE_TYPES[node.type];
  return t ? t.ports(node) : [];
}

/** Checks the browser can do before the server's full check (same rules for these). */
export function quickCheck(flow) {
  const out = [];
  const starts = flow.nodes.filter((n) => n.type === "start");
  if (starts.length !== 1) out.push({ node: starts[1]?.id ?? null, message: starts.length ? "only one Start step" : "add a Start step", error: true });
  for (const n of flow.nodes) {
    for (const p of ports(n)) {
      if (!flow.edges.some((e) => e.from === n.id && e.port === p) && !(OPTIONAL[n.type] || []).includes(p)) out.push({ node: n.id, message: `output ${p} isn't connected`, error: true });
    }
    if (VOICE.has(n.type) && flow.trigger !== "inbound_call") out.push({ node: n.id, message: `${NODE_TYPES[n.type].name} needs a live call`, error: true });
  }
  return out;
}

function portLabel(p) {
  return { next: "Next", timeout: "Timeout", invalid: "Wrong key", yes: "Yes", no: "No", no_match: "No match", otherwise: "Otherwise" }[p] || p.toUpperCase();
}

/** What the box shows under its name: the step's own words and the numbers that shape it. */
function previewLines(n) {
  const out = [];
  for (const k of ["text", "prompt", "intro", "announce", "reason"]) {
    const v = n[k];
    if (typeof v === "string" && v.trim()) out.push(v.trim());
  }
  if (n.type === "menu" && (n.digits || []).length) out.push(`Keys: ${n.digits.join(", ")}`);
  if (n.type === "split_test" && (n.routes || []).length) out.push(n.routes.map((r) => `${r.port} ${r.weight}%`).join(" / "));
  if (n.type === "schedule" && (n.branches || []).length) out.push(n.branches.map((b) => b.port).join(", "));
  if (n.type === "wait" && n.minutes) out.push(`Wait ${n.minutes} min`);
  if (n.type === "wait_for_reply" && n.wait_hours) out.push(`Wait up to ${n.wait_hours} h for a reply`);
  return out.slice(0, 3);
}

/** The campaign flow -> the shared canvas's neutral graph ({nodes, edges}). */
function graphOf(flow) {
  return {
    nodes: flow.nodes.map((n) => {
      const t = NODE_TYPES[n.type] || { name: n.type, group: "flow", icon: "?" };
      const group = n.type === "end" ? "end" : n.type === "start" ? "start" : CANVAS_GROUP[t.group] || "other";
      return {
        id: n.id,
        x: n.x,
        y: n.y,
        title: n.label || t.name,
        subtitle: `${t.icon} ${t.name} · ${n.id}`,
        lines: previewLines(n),
        badges: [GROUP_NAMES[t.group] || t.group],
        group,
        ports: ports(n).map((p) => ({ id: p, label: portLabel(p) })),
        deletable: n.type !== "start",
      };
    }),
    edges: flow.edges.map((e) => ({ from: e.from, port: e.port, to: e.to })),
  };
}

export class FlowCanvas {
  /** opts: { onSelect(node|null), onChange(flow), available: {type: bool} } */
  constructor(host, flow, opts = {}) {
    this.host = host;
    this.flow = structuredClone(flow);
    this.opts = opts;
    this.sel = null; // id of the selected step
    this.selEdge = null; // { from, port, to } of a picked line
    this.edgeDown = null; // the line under the pointer when a drag started
    this.problems = [];
    this.canvas = new BlockCanvas(host, graphOf(this.flow), {
      actions: ["delete"],
      empty: "No steps yet. Drag one from the palette.",
      ariaLabel: "Campaign flow",
      onSelect: (id) => this.pick(id),
      onMove: (id, x, y) => this.moved(id, x, y),
      onDelete: (id) => this.deleteStep(id),
      onConnect: (from, port, to) => this.connect(from, port, to),
    });
    // A line can still be picked and removed with Delete, the way the builder always allowed.
    // The shared canvas re-draws on pointerup (and forgets which path was clicked), so the line
    // under the pointer is remembered on pointerdown and settled after the canvas has finished:
    // this window listener is registered AFTER the canvas's own, so it runs last.
    this.canvas.svg.addEventListener(
      "pointerdown",
      (ev) => {
        const path = ev.target && ev.target.closest ? ev.target.closest(".fc-edge") : null;
        this.edgeDown = path ? { from: path.dataset.from, port: path.dataset.port, to: path.dataset.to } : null;
      },
      true,
    );
    window.addEventListener("pointerup", function onUp() {
      // A canvas the builder has thrown away (switched tab, switched campaign) drops its listener here.
      if (!this.canvas.svg.isConnected) {
        window.removeEventListener("pointerup", onUp);
        return;
      }
      this.selEdge = this.edgeDown || null;
      this.edgeDown = null;
      if (this.selEdge) this.markEdge();
    }.bind(this));
    this.canvas.svg.addEventListener("keydown", (ev) => this.onKey(ev));
    host.addEventListener("dragover", (ev) => ev.preventDefault());
    host.addEventListener("drop", (ev) => this.onDrop(ev));
  }

  // ---------- public API (campaigns-app.js) ----------

  setFlow(flow) {
    this.flow = structuredClone(flow);
    this.sel = null;
    this.selEdge = null;
    this.sync();
    this.canvas.select(null);
  }
  getFlow() {
    return structuredClone(this.flow);
  }
  setProblems(p) {
    this.problems = p || [];
    this.canvas.setProblems(this.problems);
    this.markEdge();
  }
  node(id) {
    return this.flow.nodes.find((n) => n.id === id);
  }
  fit() {
    this.canvas.fit();
  }
  changed() {
    this.sync();
    this.opts.onChange && this.opts.onChange(this.getFlow());
  }
  sync() {
    this.canvas.setGraph(graphOf(this.flow));
    this.markEdge();
  }

  // ---------- callbacks from the shared canvas ----------

  pick(id) {
    this.sel = id && this.node(id) ? id : null;
    this.selEdge = null;
    this.opts.onSelect && this.opts.onSelect(this.sel ? this.node(this.sel) : null);
  }
  moved(id, x, y) {
    const n = this.node(id);
    if (!n) return;
    n.x = x;
    n.y = y;
    this.changed();
  }
  deleteStep(id) {
    const n = this.node(id);
    if (!n || n.type === "start") return;
    this.flow.nodes = this.flow.nodes.filter((x) => x.id !== id);
    this.flow.edges = this.flow.edges.filter((e) => e.from !== id && e.to !== id);
    if (this.sel === id) this.sel = null;
    this.selEdge = null;
    this.sync();
    this.canvas.select(null);
    this.opts.onSelect && this.opts.onSelect(null);
    this.opts.onChange && this.opts.onChange(this.getFlow());
  }
  connect(from, port, to) {
    const target = this.node(to);
    if (!target || to === from || target.type === "start") return;
    this.flow.edges = this.flow.edges.filter((e) => !(e.from === from && e.port === port));
    this.flow.edges.push({ from, port, to });
    this.changed();
  }
  disconnect(from, port) {
    this.flow.edges = this.flow.edges.filter((e) => !(e.from === from && e.port === port));
    this.selEdge = null;
    this.changed();
  }

  // ---------- picking a line ----------

  markEdge() {
    const e = this.selEdge;
    if (!e) return;
    for (const p of this.canvas.svg.querySelectorAll(".fc-edge")) {
      if (p.dataset.from === e.from && p.dataset.port === e.port && p.dataset.to === e.to) p.classList.add("fc-edge-on");
    }
  }
  onKey(ev) {
    if (ev.key !== "Delete" && ev.key !== "Backspace") return;
    if (!this.selEdge || this.sel) return;
    ev.preventDefault();
    this.disconnect(this.selEdge.from, this.selEdge.port);
  }

  // ---------- palette and inspector edits ----------

  addNode(type, x, y) {
    const t = NODE_TYPES[type];
    if (!t) return;
    if (this.opts.available && this.opts.available[type] === false) return;
    if (type === "start" && this.flow.nodes.some((n) => n.type === "start")) return;
    let i = 1;
    while (this.node(`${type}_${i}`)) i++;
    const n = { id: `${type}_${i}`, type, label: t.name, x: Math.round(x / 10) * 10, y: Math.round(y / 10) * 10, ...structuredClone(t.defaults || {}) };
    this.flow.nodes.push(n);
    this.sel = n.id;
    this.selEdge = null;
    this.sync();
    this.canvas.select(n.id);
    this.opts.onSelect && this.opts.onSelect(n);
    this.opts.onChange && this.opts.onChange(this.getFlow());
  }

  updateNode(id, patch) {
    const n = this.node(id);
    if (!n) return;
    const before = ports(n);
    Object.assign(n, patch);
    const after = ports(n);
    // Outputs that no longer exist lose their lines.
    this.flow.edges = this.flow.edges.filter((e) => e.from !== id || after.includes(e.port) || !before.includes(e.port));
    this.changed();
  }

  removeSelected() {
    if (this.selEdge) {
      this.disconnect(this.selEdge.from, this.selEdge.port);
      return;
    }
    if (!this.sel) return;
    const n = this.node(this.sel);
    if (!n || n.type === "start") return;
    this.flow.nodes = this.flow.nodes.filter((x) => x.id !== this.sel);
    this.flow.edges = this.flow.edges.filter((e) => e.from !== this.sel && e.to !== this.sel);
    this.sel = null;
    this.selEdge = null;
    this.sync();
    this.canvas.select(null);
    this.opts.onSelect && this.opts.onSelect(null);
    this.opts.onChange && this.opts.onChange(this.getFlow());
  }

  onDrop(ev) {
    ev.preventDefault();
    const type = ev.dataTransfer.getData("text/respondr-node");
    if (!type) return;
    const p = this.canvas.toCanvas(ev);
    this.addNode(type, p.x - BOX_W / 2, p.y - 26);
  }
}

// ---- Flow JSON from the crate uses {"type": ..., fields...} flattened into each node, which is
// exactly what this module edits, so a flow goes to and from the API unchanged.
