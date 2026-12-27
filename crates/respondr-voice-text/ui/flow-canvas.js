// MissedCall Respondr campaign builder canvas. Plain ES module, no dependencies.
//
// Draws the flow the crate stores (src/campaigns/flow.rs): boxes (nodes) with named outputs
// (ports, the small chips under a box) and lines (edges) from an output to the next box.
// Drag a box to move it. Drag from an output chip onto another box to connect them. Click a
// line, or select a box, and press Delete to remove it. Drag a step from the palette onto the
// canvas to add it. Scroll to zoom, drag the empty canvas to pan.
//
// If Agent Hub already has a flow canvas component, keep this module's data format (the
// crate's Flow JSON) and node look, and swap the drawing for that component so both apps match.

const NS = "http://www.w3.org/2000/svg";
const W = 176; // node width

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
const GROUP_VAR = { flow: "--node-flow", call: "--node-call", text: "--node-text", booking: "--node-booking", team: "--node-team", routing: "--node-routing" };
export const GROUP_NAMES = { flow: "Flow", call: "Call", text: "Text", booking: "Booking", team: "Team", routing: "Routing" };
const OPTIONAL = { hangup: ["next"], close_lead: ["next"] };
const VOICE = new Set(["play_recording", "menu", "capture_voicemail", "transfer", "receptionist", "hangup"]);

function el(tag, attrs = {}, parent) {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  if (parent) parent.appendChild(e);
  return e;
}
const css = (name) => getComputedStyle(document.querySelector(".rsp") || document.body).getPropertyValue(name).trim();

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

export class FlowCanvas {
  /** opts: { onSelect(node|null), onChange(flow), available: {type: bool} } */
  constructor(host, flow, opts = {}) {
    this.host = host;
    this.flow = structuredClone(flow);
    this.opts = opts;
    this.sel = null; // {kind: 'node'|'edge', id}
    this.problems = [];
    this.view = { x: 0, y: 0, k: 1 };
    this.svg = el("svg", { tabindex: "0", "aria-label": "Campaign flow" });
    host.appendChild(this.svg);
    this.root = el("g", {}, this.svg);
    this.edgesG = el("g", {}, this.root);
    this.nodesG = el("g", {}, this.root);
    this.ghost = el("path", { class: "ghost", d: "" }, this.root);
    this.bind();
    this.render();
  }

  setFlow(flow) {
    this.flow = structuredClone(flow);
    this.sel = null;
    this.render();
  }
  getFlow() {
    return structuredClone(this.flow);
  }
  setProblems(p) {
    this.problems = p || [];
    this.render();
  }
  changed() {
    this.render();
    this.opts.onChange && this.opts.onChange(this.getFlow());
  }

  node(id) {
    return this.flow.nodes.find((n) => n.id === id);
  }
  portPos(n, i, count) {
    const span = Math.min(W, count * 54);
    const start = n.x + (W - span) / 2;
    return { x: start + span * ((i + 0.5) / Math.max(count, 1)), y: n.y + 94 };
  }
  inPos(n) {
    return { x: n.x + W / 2, y: n.y + 4 };
  }

  render() {
    this.root.setAttribute("transform", `translate(${this.view.x},${this.view.y}) scale(${this.view.k})`);
    this.edgesG.replaceChildren();
    this.nodesG.replaceChildren();
    const bad = new Set(this.problems.filter((p) => p.error && p.node).map((p) => p.node));
    for (const e of this.flow.edges) {
      const a = this.node(e.from), b = this.node(e.to);
      if (!a || !b) continue;
      const ps = ports(a);
      const p = this.portPos(a, Math.max(0, ps.indexOf(e.port)), ps.length);
      const q = this.inPos(b);
      const dy = Math.max(40, Math.abs(q.y - p.y) / 2);
      const d = `M${p.x},${p.y + 8} C${p.x},${p.y + 8 + dy} ${q.x},${q.y - dy} ${q.x},${q.y}`;
      const hit = el("path", { class: "edge-hit", d }, this.edgesG);
      const line = el("path", { class: "edge" + (this.sel?.kind === "edge" && this.sel.id === edgeId(e) ? " sel" : ""), d }, this.edgesG);
      const pick = (ev) => {
        ev.stopPropagation();
        this.sel = { kind: "edge", id: edgeId(e) };
        this.opts.onSelect && this.opts.onSelect(null);
        this.render();
      };
      hit.addEventListener("pointerdown", pick);
      line.addEventListener("pointerdown", pick);
      const t = el("title", {}, line);
      t.textContent = `${a.label || a.type} (${e.port}) to ${b.label || b.type}. Click, then press Delete to remove.`;
    }
    for (const n of this.flow.nodes) {
      const t = NODE_TYPES[n.type] || { name: n.type, group: "flow", icon: "?" };
      const color = css(GROUP_VAR[t.group]) || "#257de0";
      const g = el("g", { class: "node" + (this.sel?.kind === "node" && this.sel.id === n.id ? " sel" : "") + (bad.has(n.id) ? " bad" : ""), transform: `translate(${n.x},${n.y})`, "data-id": n.id }, this.nodesG);
      el("circle", { class: "ring", cx: W / 2, cy: 26, r: 23, fill: color, stroke: "#fff", "stroke-width": 3 }, g);
      const ic = el("text", { x: W / 2, y: 32, "text-anchor": "middle", "font-size": 18, fill: "#fff" }, g);
      ic.textContent = t.icon;
      el("rect", { x: 4, y: 54, width: W - 8, height: 22, rx: 11, fill: css("--node-text") || "#257de0", opacity: 0.95 }, g);
      const lb = el("text", { class: "node-label", x: W / 2, y: 69, "text-anchor": "middle" }, g);
      lb.textContent = clip(n.label || t.name, 26);
      const ps = ports(n);
      ps.forEach((p, i) => {
        const pos = this.portPos(n, i, ps.length);
        const pg = el("g", { class: "port-g", "data-port": p, transform: `translate(${pos.x - n.x},${pos.y - n.y})` }, g);
        const label = portLabel(p);
        const w = Math.max(26, label.length * 6.4 + 10);
        el("rect", { class: "port", x: -w / 2, y: -8, width: w, height: 16, rx: 4 }, pg);
        const pt = el("text", { class: "port-label", x: 0, y: 4, "text-anchor": "middle" }, pg);
        pt.textContent = label;
        pg.style.cursor = "crosshair";
        pg.addEventListener("pointerdown", (ev) => this.startConnect(ev, n, p));
      });
      g.addEventListener("pointerdown", (ev) => this.startDrag(ev, n));
      const tt = el("title", {}, g);
      tt.textContent = (this.problems.filter((p) => p.node === n.id).map((p) => p.message).join("\n")) || `${t.name}. Drag to move.`;
    }
  }

  toLocal(ev) {
    const r = this.svg.getBoundingClientRect();
    return { x: (ev.clientX - r.left - this.view.x) / this.view.k, y: (ev.clientY - r.top - this.view.y) / this.view.k };
  }

  startDrag(ev, n) {
    if (ev.target.closest(".port-g")) return;
    ev.stopPropagation();
    this.sel = { kind: "node", id: n.id };
    this.opts.onSelect && this.opts.onSelect(n);
    const p0 = this.toLocal(ev), x0 = n.x, y0 = n.y;
    const move = (e) => {
      const p = this.toLocal(e);
      n.x = Math.round((x0 + p.x - p0.x) / 10) * 10;
      n.y = Math.round((y0 + p.y - p0.y) / 10) * 10;
      this.render();
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      this.changed();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    this.render();
  }

  startConnect(ev, n, port) {
    ev.stopPropagation();
    const ps = ports(n);
    const from = this.portPos(n, ps.indexOf(port), ps.length);
    const move = (e) => {
      const p = this.toLocal(e);
      this.ghost.setAttribute("d", `M${from.x},${from.y + 8} L${p.x},${p.y}`);
    };
    const up = (e) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      this.ghost.setAttribute("d", "");
      const target = document.elementFromPoint(e.clientX, e.clientY)?.closest?.(".node");
      const to = target?.getAttribute("data-id");
      if (to && to !== n.id && this.node(to)?.type !== "start") {
        this.flow.edges = this.flow.edges.filter((x) => !(x.from === n.id && x.port === port));
        this.flow.edges.push({ from: n.id, port, to });
        this.changed();
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  addNode(type, x, y) {
    const t = NODE_TYPES[type];
    if (!t) return;
    if (this.opts.available && this.opts.available[type] === false) return;
    if (type === "start" && this.flow.nodes.some((n) => n.type === "start")) return;
    let i = 1;
    while (this.node(`${type}_${i}`)) i++;
    const n = { id: `${type}_${i}`, type, label: t.name, x: Math.round(x / 10) * 10, y: Math.round(y / 10) * 10, ...structuredClone(t.defaults || {}) };
    this.flow.nodes.push(n);
    this.sel = { kind: "node", id: n.id };
    this.opts.onSelect && this.opts.onSelect(n);
    this.changed();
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
    if (!this.sel) return;
    if (this.sel.kind === "node") {
      const id = this.sel.id;
      this.flow.nodes = this.flow.nodes.filter((n) => n.id !== id);
      this.flow.edges = this.flow.edges.filter((e) => e.from !== id && e.to !== id);
      this.opts.onSelect && this.opts.onSelect(null);
    } else {
      this.flow.edges = this.flow.edges.filter((e) => edgeId(e) !== this.sel.id);
    }
    this.sel = null;
    this.changed();
  }

  fit() {
    if (!this.flow.nodes.length) return;
    const r = this.svg.getBoundingClientRect();
    const xs = this.flow.nodes.map((n) => n.x), ys = this.flow.nodes.map((n) => n.y);
    const minX = Math.min(...xs) - 30, maxX = Math.max(...xs) + W + 30, minY = Math.min(...ys) - 30, maxY = Math.max(...ys) + 130;
    const k = Math.min(1.2, r.width / (maxX - minX), r.height / (maxY - minY));
    this.view = { k, x: (r.width - (maxX - minX) * k) / 2 - minX * k, y: 10 - minY * k };
    this.render();
  }

  bind() {
    this.svg.addEventListener("pointerdown", (ev) => {
      if (ev.target !== this.svg && ev.target !== this.root) return;
      this.sel = null;
      this.opts.onSelect && this.opts.onSelect(null);
      this.render();
      const x0 = ev.clientX, y0 = ev.clientY, v0 = { ...this.view };
      const move = (e) => {
        this.view.x = v0.x + e.clientX - x0;
        this.view.y = v0.y + e.clientY - y0;
        this.render();
      };
      const up = () => {
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    });
    this.svg.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      const r = this.svg.getBoundingClientRect();
      const mx = ev.clientX - r.left, my = ev.clientY - r.top;
      const k = Math.min(2, Math.max(0.3, this.view.k * (ev.deltaY < 0 ? 1.1 : 0.9)));
      this.view.x = mx - ((mx - this.view.x) * k) / this.view.k;
      this.view.y = my - ((my - this.view.y) * k) / this.view.k;
      this.view.k = k;
      this.render();
    }, { passive: false });
    this.svg.addEventListener("keydown", (ev) => {
      if ((ev.key === "Delete" || ev.key === "Backspace") && this.sel) {
        ev.preventDefault();
        this.removeSelected();
      }
    });
    this.host.addEventListener("dragover", (ev) => ev.preventDefault());
    this.host.addEventListener("drop", (ev) => {
      ev.preventDefault();
      const type = ev.dataTransfer.getData("text/respondr-node");
      if (type) {
        const p = this.toLocal(ev);
        this.addNode(type, p.x - W / 2, p.y - 26);
      }
    });
  }
}

function edgeId(e) {
  return `${e.from}|${e.port}|${e.to}`;
}
function clip(s, n) {
  return s.length > n ? s.slice(0, n - 1) + "…" : s;
}
function portLabel(p) {
  return { next: "Next", timeout: "Timeout", invalid: "Wrong key", yes: "Yes", no: "No", no_match: "No match", otherwise: "Otherwise" }[p] || p.toUpperCase();
}

// ---- Flow JSON from the crate uses {"type": ..., fields...} flattened into each node, which is
// exactly what this module edits, so a flow goes to and from the API unchanged.
