// Fleet-shared block-map canvas (SwiftSoftware, phase 2 of the legacy chat builder audit plan).
//
// CANONICAL COPY: /opt/swift/shared/js/flow-canvas.js  (FLOW_CANVAS_VERSION below).
// Apps keep a byte-identical copy and check it against this file (canonical-module-parity):
//   - Agent Hub:  web/src/lib/flow-canvas.js   (React wrapper: web/src/components/FlowCanvas.tsx)
//   - MissedCall Respondr (automation lane): swap its campaign builder's drawing layer for
//     this module; keep its own NODE_TYPES/palette and map its flow to the graph shape in
//     /opt/swift/shared/js/README.md.
//
// ONE canvas, two apps: a plain dependency-free ES module that draws boxes (nodes) with
// named outputs (ports) and lines (edges) between them, and reports what the user did.
// It never fetches, never knows about a flow format: the app feeds the neutral graph
// shape (see README.md) and handles the callbacks.
//
//   graph = {
//     nodes: [{ id, x, y, title, subtitle?, lines?, badges?, group?, ports: [{id, label}], deletable? }],
//     edges: [{ from, port, to }],
//   }
//   opts = {
//     onSelect(nodeId | null), onMove(nodeId, x, y), onDelete(nodeId), onCopy(nodeId),
//     onPreview(nodeId), onConnect(fromNodeId, portId, toNodeId), onBackground?(x, y),
//     actions: ["copy", "delete", "preview"], readonly: false, empty: "No blocks yet",
//     ariaLabel: "Block map",
//   }

export const FLOW_CANVAS_VERSION = "1.0.0";

const NS = "http://www.w3.org/2000/svg";
const W = 232; // node width
const HEAD = 26; // node header height
const PORT_ROW = 24; // height of the output chip row
const GAP = 10;

const GROUPS = {
  start: { accent: "#0f766e", tint: "#ecfdf5" },
  question: { accent: "#2563eb", tint: "#eff6ff" },
  message: { accent: "#64748b", tint: "#f8fafc" },
  agent: { accent: "#7c3aed", tint: "#f5f3ff" },
  reward: { accent: "#d97706", tint: "#fffbeb" },
  photo: { accent: "#0891b2", tint: "#ecfeff" },
  end: { accent: "#b91c1c", tint: "#fef2f2" },
  handoff: { accent: "#9333ea", tint: "#faf5ff" },
  other: { accent: "#475569", tint: "#f8fafc" },
};

function el(tag, attrs = {}, parent) {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== undefined && v !== null) e.setAttribute(k, String(v));
  }
  if (parent) parent.appendChild(e);
  return e;
}

function clip(s, max) {
  const t = String(s ?? "").replace(/\s+/g, " ").trim();
  return t.length > max ? t.slice(0, max - 1) + "…" : t;
}

/** Height of a node box in px: header + text lines + badges + ports row. */
export function nodeSize(node) {
  const lines = (node.lines || []).length;
  const subtitle = node.subtitle ? 1 : 0;
  const badges = (node.badges || []).length ? 1 : 0;
  const ports = (node.ports || []).length ? 1 : 0;
  const body = 8 + subtitle * 16 + lines * 15 + badges * 20;
  const h = HEAD + body + ports * PORT_ROW + (ports ? 4 : 0) + 6;
  return { w: W, h: Math.max(56, h) };
}

/** Where an output chip sits (centre x, y) for node `n`, port index `i` of `count`. */
export function portAnchor(node, i, count) {
  const { h } = nodeSize(node);
  const rowW = Math.min(W - 16, Math.max(1, count) * 62);
  const x0 = node.x + (W - rowW) / 2;
  const x = x0 + rowW * ((i + 0.5) / Math.max(1, count));
  const y = node.y + h - PORT_ROW + 6;
  return { x, y };
}

function topAnchor(node) {
  return { x: node.x + W / 2, y: node.y };
}

function curve(a, b) {
  const dy = Math.max(24, Math.abs(b.y - a.y) * 0.5);
  return `M ${a.x} ${a.y} C ${a.x} ${a.y + dy}, ${b.x} ${b.y - dy}, ${b.x} ${b.y}`;
}

export class FlowCanvas {
  /**
   * @param {HTMLElement} host  container the canvas fills (position: relative is applied)
   * @param {{nodes: object[], edges: object[]}} graph
   * @param {object} opts  see the header of this file
   */
  constructor(host, graph, opts = {}) {
    this.host = host;
    this.opts = { actions: [], readonly: false, empty: "No blocks yet", ariaLabel: "Block map", ...opts };
    this.graph = { nodes: [], edges: [] };
    this.problems = [];
    this.sel = null;
    this.view = { x: 0, y: 0, k: 1 };
    this._drag = null;
    this._moved = false;
    host.classList.add("flow-canvas");
    this.svg = el("svg", { tabindex: "0", role: "application", "aria-label": this.opts.ariaLabel });
    host.appendChild(this.svg);
    this._fitted = false;
    this.defs = el("defs", {}, this.svg);
    const marker = el("marker", { id: `fc-arrow-${Math.random().toString(36).slice(2, 8)}`, viewBox: "0 0 10 10", refX: "9", refY: "5", markerWidth: "7", markerHeight: "7", orient: "auto-start-reverse" }, this.defs);
    el("path", { d: "M 0 0 L 10 5 L 0 10 z", fill: "#64748b" }, marker);
    this.arrowId = marker.getAttribute("id");
    this.root = el("g", {}, this.svg);
    this.edgesG = el("g", { class: "fc-edges" }, this.root);
    this.nodesG = el("g", { class: "fc-nodes" }, this.root);
    this.ghost = el("path", { class: "fc-ghost", d: "" }, this.root);
    el("text", { class: "fc-empty", x: "50%", y: "50%", "text-anchor": "middle" }, this.svg);
    this.emptyText = this.svg.querySelector(".fc-empty");
    this.emptyText.textContent = this.opts.empty;

    this._onDown = (e) => this.onDown(e);
    this._onMoveEv = (e) => this.onMoveEv(e);
    this._onUp = (e) => this.onUp(e);
    this._onKey = (e) => this.onKey(e);
    this._onWheel = (e) => this.onWheel(e);
    this.svg.addEventListener("pointerdown", this._onDown);
    window.addEventListener("pointermove", this._onMoveEv);
    window.addEventListener("pointerup", this._onUp);
    this.svg.addEventListener("keydown", this._onKey);
    this.svg.addEventListener("wheel", this._onWheel, { passive: false });
    this.svg.addEventListener("dblclick", (e) => {
      if (e.target === this.svg || e.target === this.root) this.fit();
    });

    this.setGraph(graph);
  }

  // ---------- public API ----------

  /** Replace the graph (plain JSON; positions are kept as given) and redraw. */
  setGraph(graph) {
    const nodes = Array.isArray(graph?.nodes) ? graph.nodes : [];
    const edges = Array.isArray(graph?.edges) ? graph.edges : [];
    this.graph = {
      nodes: nodes.map((n) => ({
        ...n,
        x: Number.isFinite(n.x) ? n.x : 40,
        y: Number.isFinite(n.y) ? n.y : 40,
        ports: Array.isArray(n.ports) ? n.ports : [],
        lines: Array.isArray(n.lines) ? n.lines : [],
        badges: Array.isArray(n.badges) ? n.badges : [],
      })),
      edges: edges.map((e) => ({ from: e.from, port: e.port, to: e.to })),
    };
    if (this.sel && !this.node(this.sel)) this.sel = null;
    this.render();
  }

  /** A deep copy of the graph, with the positions the user dragged boxes to. */
  getGraph() {
    return JSON.parse(JSON.stringify(this.graph));
  }

  /** Problems to mark: [{node: id, message: string, error?: bool}] (server or client checks). */
  setProblems(list) {
    this.problems = Array.isArray(list) ? list : [];
    this.render();
  }

  /** Select a box by id (or null). Does not fire onSelect. */
  select(id) {
    this.sel = id && this.node(id) ? id : null;
    this.render();
  }

  /** Centre the view on a box. */
  focus(id) {
    const n = this.node(id);
    if (!n) return;
    const r = this.svg.getBoundingClientRect();
    const { w, h } = nodeSize(n);
    this.view.x = (r.width || 800) / 2 - (n.x + w / 2) * this.view.k;
    this.view.y = (r.height || 600) / 2 - (n.y + h / 2) * this.view.k;
    this.applyView();
  }

  /** Fit every box on screen (with a margin). */
  fit() {
    const r = this.svg.getBoundingClientRect();
    if (!r.width || !r.height) {
      // Not laid out yet: try again on the next frame.
      requestAnimationFrame(() => this.fit());
      return;
    }
    const W0 = r.width;
    const H0 = r.height;
    if (!this.graph.nodes.length) {
      this.view = { x: 0, y: 0, k: 1 };
      this.applyView();
      return;
    }
    let x1 = Infinity, y1 = Infinity, x2 = -Infinity, y2 = -Infinity;
    for (const n of this.graph.nodes) {
      const { w, h } = nodeSize(n);
      x1 = Math.min(x1, n.x);
      y1 = Math.min(y1, n.y);
      x2 = Math.max(x2, n.x + w);
      y2 = Math.max(y2, n.y + h);
    }
    const pad = 28;
    const k = Math.min(1.25, Math.max(0.22, Math.min((W0 - pad * 2) / (x2 - x1 || 1), (H0 - pad * 2) / (y2 - y1 || 1))));
    this.view.k = k;
    this.view.x = (W0 - (x2 - x1) * k) / 2 - x1 * k;
    this.view.y = (H0 - (y2 - y1) * k) / 2 - y1 * k;
    this.applyView();
  }

  /** Remove the canvas and its listeners. */
  destroy() {
    this.svg.removeEventListener("pointerdown", this._onDown);
    window.removeEventListener("pointermove", this._onMoveEv);
    window.removeEventListener("pointerup", this._onUp);
    this.svg.removeEventListener("keydown", this._onKey);
    this.svg.removeEventListener("wheel", this._onWheel);
    this.svg.remove();
    this.host.classList.remove("flow-canvas");
  }

  // ---------- helpers ----------

  node(id) {
    return this.graph.nodes.find((n) => n.id === id);
  }

  emit(name, ...args) {
    const fn = this.opts[name];
    if (typeof fn === "function") {
      try {
        fn(...args);
      } catch (e) {
        console.error(`flow-canvas ${name} callback failed`, e);
      }
    }
  }

  applyView() {
    this.root.setAttribute("transform", `translate(${this.view.x},${this.view.y}) scale(${this.view.k})`);
  }

  problemsFor(id) {
    return this.problems.filter((p) => p && p.node === id);
  }

  /** Screen point -> canvas coordinates. */
  toCanvas(e) {
    const r = this.svg.getBoundingClientRect();
    return { x: (e.clientX - r.left - this.view.x) / this.view.k, y: (e.clientY - r.top - this.view.y) / this.view.k };
  }

  // ---------- drawing ----------

  render() {
    this.applyView();
    this.edgesG.replaceChildren();
    this.nodesG.replaceChildren();
    this.emptyText.style.display = this.graph.nodes.length ? "none" : "";
    // Fit the map the first time the canvas has a real size on screen (1 SVG unit = 1 CSS px).
    if (!this._fitted && this.svg.clientWidth > 0 && this.svg.clientHeight > 0) {
      this._fitted = true;
      this.fit();
    }

    // Edges first (under the boxes).
    for (const e of this.graph.edges) {
      const from = this.node(e.from);
      const to = this.node(e.to);
      if (!from || !to || from.id === to.id) continue;
      const pIdx = from.ports.findIndex((p) => p.id === e.port);
      const a = pIdx >= 0 ? portAnchor(from, pIdx, from.ports.length) : { x: from.x + W / 2, y: from.y + nodeSize(from).h };
      const b = topAnchor(to);
      const path = el("path", { class: "fc-edge", d: curve(a, b), "marker-end": `url(#${this.arrowId})` }, this.edgesG);
      path.dataset.from = e.from;
      path.dataset.port = e.port;
      path.dataset.to = e.to;
      if (this.sel && (e.from === this.sel || e.to === this.sel)) path.classList.add("fc-edge-on");
    }

    // Boxes.
    for (const n of this.graph.nodes) {
      const { w, h } = nodeSize(n);
      const g = el("g", { class: "fc-node", transform: `translate(${n.x},${n.y})` }, this.nodesG);
      g.dataset.id = n.id;
      if (n.group && GROUPS[n.group]) g.dataset.group = n.group;
      if (this.sel === n.id) g.classList.add("fc-node-sel");
      const probs = this.problemsFor(n.id);
      if (probs.length) g.classList.add(probs.some((p) => p.error) ? "fc-node-bad" : "fc-node-warn");
      g.style.setProperty("--accent", (GROUPS[n.group] || GROUPS.other).accent);
      g.style.setProperty("--tint", (GROUPS[n.group] || GROUPS.other).tint);

      el("rect", { class: "fc-box", x: 0, y: 0, width: w, height: h, rx: 10 }, g);
      el("rect", { class: "fc-accent", x: 0, y: 0, width: 5, height: h, rx: 2.5 }, g);
      const title = el("text", { class: "fc-title", x: 14, y: 18 }, g);
      title.textContent = clip(n.title || n.id, 30);

      let y = HEAD + 10;
      if (n.subtitle) {
        const t = el("text", { class: "fc-sub", x: 12, y }, g);
        t.textContent = clip(n.subtitle, 38);
        y += 16;
      }
      for (const line of n.lines.slice(0, 6)) {
        const t = el("text", { class: "fc-line", x: 12, y }, g);
        t.textContent = clip(line, 40);
        y += 15;
      }
      if (n.badges.length) {
        let bx = 12;
        for (const b of n.badges.slice(0, 4)) {
          const txt = clip(b, 18);
          const bw = 8 + txt.length * 5.6;
          el("rect", { class: "fc-badge", x: bx, y: y - 11, width: bw, height: 17, rx: 8 }, g);
          const t = el("text", { class: "fc-badge-t", x: bx + 5, y: y + 1 }, g);
          t.textContent = txt;
          bx += bw + 5;
        }
        y += 20;
      }

      // Output chips (ports): a labelled row along the bottom of the box.
      if (n.ports.length) {
        const rowY = h - PORT_ROW + 4;
        if (n.ports.length > 1) {
          for (let i = 0; i < n.ports.length; i++) {
            const x = 8 + ((w - 16) * i) / n.ports.length;
            el("line", { class: "fc-sep", x1: x, y1: rowY - 2, x2: x, y2: rowY + 17 }, g);
          }
        }
        for (let i = 0; i < n.ports.length; i++) {
          const p = n.ports[i];
          const anchor = portAnchor({ ...n, x: 0, y: 0 }, i, n.ports.length);
          const chip = el("g", { class: "fc-port" }, g);
          chip.dataset.port = p.id;
          chip.dataset.node = n.id;
          const label = clip(p.label || p.id, 12);
          const t = el("text", { class: "fc-port-t", x: anchor.x, y: anchor.y + 3, "text-anchor": "middle" }, chip);
          t.textContent = label;
          el("circle", { class: "fc-port-dot", cx: anchor.x, cy: anchor.y + 9, r: 3.2 }, chip);
          el("circle", { class: "fc-port-hit", cx: anchor.x, cy: anchor.y + 6, r: 11 }, chip);
        }
      }

      // Toolbar on the selected box (copy / preview / delete).
      if (this.sel === n.id && !this.opts.readonly) {
        const acts = this.opts.actions.filter((a) => a !== "delete" || n.deletable !== false);
        const btns = acts.length ? acts : [];
        if (btns.length) {
          const bw = btns.length * 26 + 8;
          const tx = w - bw + 4;
          el("rect", { class: "fc-tools", x: tx, y: -14, width: bw, height: 22, rx: 8 }, g);
          btns.forEach((a, i) => {
            const b = el("g", { class: "fc-tool" }, g);
            b.dataset.tool = a;
            b.dataset.node = n.id;
            const cx = tx + 16 + i * 26;
            el("circle", { cx, cy: -3, r: 9 }, b);
            const t = el("text", { x: cx, y: 1, "text-anchor": "middle" }, b);
            t.textContent = a === "copy" ? "⧉" : a === "preview" ? "▶" : a === "delete" ? "✕" : a;
            el("title", {}, b).textContent = a === "copy" ? "Copy this block" : a === "preview" ? "Preview this block" : a === "delete" ? "Delete this block" : a;
          });
        }
      }

      // Problem tooltip (first message).
      if (probs.length) {
        el("title", {}, g).textContent = probs.map((p) => p.message).join("\n");
        const dotX = w - 8;
        el("circle", { class: "fc-problem", cx: dotX, cy: 8, r: 7 }, g);
        const t = el("text", { class: "fc-problem-t", x: dotX, y: 12, "text-anchor": "middle" }, g);
        t.textContent = "!";
      }
    }
  }

  // ---------- interaction ----------

  onDown(e) {
    const t = e.target;
    const tool = t.closest?.(".fc-tool");
    if (tool) {
      e.stopPropagation();
      const id = tool.dataset.node;
      const kind = tool.dataset.tool;
      if (kind === "delete") this.emit("onDelete", id);
      else if (kind === "copy") this.emit("onCopy", id);
      else if (kind === "preview") this.emit("onPreview", id);
      return;
    }
    const port = t.closest?.(".fc-port");
    if (port && !this.opts.readonly) {
      const from = port.dataset.node;
      const pid = port.dataset.port;
      const n = this.node(from);
      const i = n?.ports.findIndex((p) => p.id === pid) ?? -1;
      const a = i >= 0 ? portAnchor(n, i, n.ports.length) : { x: n.x + W / 2, y: n.y + nodeSize(n).h };
      this._drag = { kind: "connect", from, port: pid, a };
      this.ghost.setAttribute("d", "");
      e.preventDefault();
      return;
    }
    const nodeEl = t.closest?.(".fc-node");
    if (nodeEl) {
      const id = nodeEl.dataset.id;
      const n = this.node(id);
      if (!n) return;
      if (this.sel !== id) {
        this.sel = id;
        this.render();
        this.emit("onSelect", id);
      }
      if (!this.opts.readonly) {
        const p = this.toCanvas(e);
        this._drag = { kind: "move", id, dx: p.x - n.x, dy: p.y - n.y };
        this._moved = false;
        e.preventDefault();
      }
      return;
    }
    // Empty canvas: pan; a plain click clears the selection.
    const p = this.toCanvas(e);
    this._drag = { kind: "pan", p, vx: this.view.x, vy: this.view.y, moved: false };
    e.preventDefault();
  }

  onMoveEv(e) {
    if (!this._drag) return;
    if (this._drag.kind === "move") {
      const n = this.node(this._drag.id);
      if (!n) return;
      const p = this.toCanvas(e);
      n.x = Math.max(0, Math.round((p.x - this._drag.dx) / 4) * 4);
      n.y = Math.max(0, Math.round((p.y - this._drag.dy) / 4) * 4);
      this._moved = true;
      this.render();
    } else if (this._drag.kind === "pan") {
      const r = this.svg.getBoundingClientRect();
      const dx = e.clientX - r.left - (this._drag.p.x * this.view.k + this.view.x);
      const dy = e.clientY - r.top - (this._drag.p.y * this.view.k + this.view.y);
      if (Math.abs(dx) + Math.abs(dy) > 2) this._drag.moved = true;
      this.view.x += dx;
      this.view.y += dy;
      this._drag.p = this.toCanvas(e);
      this.applyView();
    } else if (this._drag.kind === "connect") {
      const p = this.toCanvas(e);
      this.ghost.setAttribute("d", curve(this._drag.a, p));
      this.ghost.classList.add("fc-ghost-on");
    }
  }

  onUp(e) {
    const d = this._drag;
    this._drag = null;
    if (!d) return;
    if (d.kind === "move") {
      if (this._moved) {
        const n = this.node(d.id);
        if (n) this.emit("onMove", n.id, n.x, n.y);
      }
    } else if (d.kind === "connect") {
      this.ghost.setAttribute("d", "");
      this.ghost.classList.remove("fc-ghost-on");
      const under = document.elementFromPoint(e.clientX, e.clientY);
      const target = under?.closest?.(".fc-node");
      const to = target?.dataset.id;
      if (to && to !== d.from) this.emit("onConnect", d.from, d.port, to);
    } else if (d.kind === "pan" && !d.moved) {
      if (this.sel !== null) {
        this.sel = null;
        this.render();
        this.emit("onSelect", null);
      }
    }
  }

  onKey(e) {
    const tag = (e.target?.tagName || "").toLowerCase();
    if (tag === "input" || tag === "textarea" || e.target?.isContentEditable) return;
    if ((e.key === "Delete" || e.key === "Backspace") && this.sel && !this.opts.readonly) {
      const n = this.node(this.sel);
      if (n && n.deletable !== false) {
        e.preventDefault();
        this.emit("onDelete", this.sel);
      }
    }
    if (e.key === "0") this.fit();
  }

  onWheel(e) {
    e.preventDefault();
    const r = this.svg.getBoundingClientRect();
    const mx = e.clientX - r.left;
    const my = e.clientY - r.top;
    const k0 = this.view.k;
    const k = Math.min(1.8, Math.max(0.3, k0 * (e.deltaY < 0 ? 1.1 : 0.9)));
    this.view.x = mx - ((mx - this.view.x) * k) / k0;
    this.view.y = my - ((my - this.view.y) * k) / k0;
    this.view.k = k;
    this.applyView();
  }
}

export default FlowCanvas;
