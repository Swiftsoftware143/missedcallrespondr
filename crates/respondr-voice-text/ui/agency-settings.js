// "Agency settings" tab for accounts on the Agency plan.
//
//   import { agencyApi, agencyTabVisible, mountAgencySettings } from "./agency-settings.js";
//   const api = agencyApi(`/respondr/agency/${agencyId}`);
//   if (await agencyTabVisible(api)) mountAgencySettings(document.getElementById("agency"), api);
//
// The host's login middleware must add the signed-in person (AgencyMember) to each request.
// Sections: Branding, Domain, Clients, Client logins, Team, Reports, Alerts, Credits, Activity.
// Buttons a person's role can't use are hidden (read-only sees everything, changes nothing).

// Semi white label (David, Dec 27): every agency's client pages carry this one line; only the platform admin can hide it.
const POWERED_BY = "Powered by MissedCall Respondr";

export function agencyApi(base, f = fetch) {
  const call = async (method, path, body) => {
    const r = await f(base + path, { method, headers: body ? { "content-type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined, credentials: "same-origin" });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `request failed (${r.status})`);
    return j;
  };
  return {
    status: () => call("GET", "/status"),
    settings: () => call("GET", "/settings"),
    saveSettings: (s) => call("PUT", "/settings", s),
    metrics: () => call("GET", "/metrics"),
    domains: () => call("GET", "/domains"),
    addDomain: (host) => call("POST", "/domains", { host }),
    checkDomain: (host) => call("POST", `/domains/${encodeURIComponent(host)}/check`),
    removeDomain: (host) => call("DELETE", `/domains/${encodeURIComponent(host)}`),
    clients: () => call("GET", "/clients"),
    addClient: (tenant_id) => call("POST", "/clients", { tenant_id }),
    removeClient: (id) => call("DELETE", `/clients/${id}`),
    pauseClient: (id, paused) => call("PUT", `/clients/${id}/pause`, { paused }),
    setCap: (id, monthly_credits) => call("PUT", `/clients/${id}/cap`, { monthly_credits }),
    reportUrl: (id, format) => `${base}/clients/${id}/report?days=30${format === "csv" ? "&format=csv" : ""}`,
    logins: () => call("GET", "/logins"),
    addLogin: (b) => call("POST", "/logins", b),
    updateLogin: (id, b) => call("PUT", `/logins/${id}`, b),
    removeLogin: (id) => call("DELETE", `/logins/${id}`),
    team: () => call("GET", "/team"),
    saveMember: (email, b) => call("PUT", `/team/${encodeURIComponent(email)}`, b),
    removeMember: (email) => call("DELETE", `/team/${encodeURIComponent(email)}`),
    activity: () => call("GET", "/activity?limit=100"),
    credits: () => call("GET", "/credits"),
  };
}

/** Show the tab only to agencies on the Agency plan. */
export async function agencyTabVisible(api) {
  try {
    return (await api.status()).on_agency_plan === true;
  } catch {
    return false;
  }
}

const h = (tag, attrs = {}, ...kids) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") n.className = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else if (k === "value") n.value = v;
    else if (k === "checked") n.checked = !!v;
    else n.setAttribute(k, v === true ? "" : v);
  }
  for (const c of kids.flat().filter((x) => x !== null && x !== undefined && x !== false)) n.append(typeof c === "object" ? c : String(c));
  return n;
};

// WCAG contrast, same formula as the server.
function lum(hex) {
  const c = (i) => { const v = parseInt(hex.slice(i, i + 2), 16) / 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
  return 0.2126 * c(1) + 0.7152 * c(3) + 0.0722 * c(5);
}
export function contrast(a, b) {
  const [x, y] = [lum(a), lum(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
const isHex = (c) => /^#[0-9a-fA-F]{6}$/.test(c || "");

const ROLE = { owner: 3, manager: 2, read_only: 1 };
const ROLE_NAME = { owner: "Owner", manager: "Manager", read_only: "Read-only" };

export function mountAgencySettings(root, api) {
  let role = "read_only";
  let status = null;
  const can = (r) => ROLE[role] >= ROLE[r];
  const msg = h("div", { class: "rui-msg", role: "status" });
  const say = (t, bad) => { msg.textContent = t; msg.className = bad ? "rui-msg rui-bad" : "rui-msg"; };
  const tabs = [["branding", "Branding"], ["domain", "Domain"], ["clients", "Clients"], ["logins", "Client logins"], ["team", "Team"], ["reports", "Reports"], ["alerts", "Alerts"], ["credits", "Credits"], ["activity", "Activity"]];
  const body = h("div", { class: "rui-agency-body" });
  const nav = h("div", { class: "rui-tabs", role: "tablist" }, tabs.map(([id, label]) => h("button", { role: "tab", "data-tab": id, onclick: () => show(id) }, label)));
  root.replaceChildren(h("div", { class: "rui-agency" }, h("h2", {}, "Agency settings"), h("div", { class: "rui-limits" }), nav, msg, body));
  const guard = async (fn) => { try { say(""); await fn(); } catch (e) { say(e.message, true); } };

  async function show(id) {
    nav.querySelectorAll("button").forEach((b) => b.setAttribute("aria-selected", b.dataset.tab === id ? "true" : "false"));
    body.replaceChildren(h("p", {}, "Loading…"));
    await guard(async () => body.replaceChildren(await SECTIONS[id]()));
  }

  // ---- Branding, with a live preview of the client login screen
  async function branding() {
    const { settings: s, warnings } = await api.settings();
    const field = (label, key, type = "text", hint) => h("label", { class: "rui-field" }, h("span", {}, label), h("input", { type, value: s[key] ?? "", "data-key": key, disabled: !can("manager"), oninput: draw }), hint ? h("small", {}, hint) : null);
    const color = (label, key) => h("label", { class: "rui-field rui-color" }, h("span", {}, label), h("input", { type: "color", value: s[key], "data-key": key, disabled: !can("manager"), oninput: draw }), h("input", { type: "text", value: s[key], "data-key": key + "_text", disabled: !can("manager"), oninput: (e) => { if (isHex(e.target.value)) { form.querySelector(`[data-key="${key}"]`).value = e.target.value; draw(); } } }));
    const warn = h("ul", { class: "rui-warn" });
    const preview = h("div", { class: "rui-preview", "aria-label": "Preview of your client login page" });
    const form = h("div", { class: "rui-form" },
      field("Agency name", "display_name"),
      field("Logo link", "logo_url", "url", "https:// link to a PNG or SVG, about 300 by 80 pixels."),
      field("Browser tab icon link", "favicon_url", "url", "Optional. Square image."),
      color("Main color", "primary_color"), color("Second color", "accent_color"), color("Background", "background_color"),
      field("Login page message", "login_message", "text", "One line under the title."),
      field("Support email shown to clients", "support_email", "email"),
      field("Support phone shown to clients", "support_phone", "tel"),
      field("Sender name on client emails", "email_from_name", "text", "Defaults to the agency name."),
      can("manager") ? h("button", { class: "rui-btn", onclick: () => guard(save) }, "Save branding") : null,
      warn);
    function read() {
      const v = (k) => form.querySelector(`[data-key="${k}"]`).value.trim();
      const opt = (k) => v(k) || null;
      return { ...s, display_name: v("display_name"), logo_url: opt("logo_url"), favicon_url: opt("favicon_url"), primary_color: v("primary_color"), accent_color: v("accent_color"), background_color: v("background_color"), login_message: opt("login_message"), support_email: opt("support_email"), support_phone: opt("support_phone"), email_from_name: opt("email_from_name") };
    }
    function draw() {
      const x = read();
      for (const k of ["primary_color", "accent_color", "background_color"]) form.querySelector(`[data-key="${k}_text"]`).value = x[k];
      const w = [];
      if (contrast("#ffffff", x.primary_color) < 4.5) w.push("White text on your main color is hard to read. A darker main color works better.");
      if (contrast("#1b1f24", x.background_color) < 7) w.push("Dark text on your background is hard to read. A lighter background works better.");
      if (contrast(x.primary_color, x.accent_color) < 1.5) w.push("Your main and second colors are very close, so chart lines will be hard to tell apart.");
      warn.replaceChildren(...w.map((t) => h("li", {}, t)));
      preview.replaceChildren(h("div", { style: `background:${x.background_color};padding:0 0 18px;border-radius:10px;overflow:hidden;border:1px solid #d9dde2` },
        h("div", { style: `background:${x.primary_color};color:#fff;padding:10px 14px;display:flex;gap:10px;align-items:center;font-weight:600` }, x.logo_url ? h("img", { src: x.logo_url, alt: "", style: "height:24px;background:#fff;border-radius:4px;padding:2px" }) : null, x.display_name || "Your agency"),
        h("div", { style: "background:#fff;margin:16px;border-radius:8px;padding:14px;color:#1b1f24" }, h("strong", {}, "Sign in to your dashboard"), h("p", { style: "color:#545b66;margin:6px 0 10px;font-size:13px" }, x.login_message || "See your calls, texts and bookings at any time."),
          h("span", { style: `display:inline-block;background:${x.primary_color};color:#fff;border-radius:6px;padding:7px 12px;font-size:13px` }, "Email me a sign-in link"),
          h("div", { style: "margin-top:12px;height:4px;border-radius:2px;background:linear-gradient(90deg," + x.primary_color + " 50%," + x.accent_color + " 50%)" })),
        x.support_email || x.support_phone ? h("div", { style: "text-align:center;color:#545b66;font-size:12px" }, "Questions? " + [x.support_email, x.support_phone].filter(Boolean).join(" · ")) : null,
        s.powered_by !== false ? h("div", { style: "text-align:center;color:#545b66;font-size:11px;margin-top:4px" }, POWERED_BY) : null));
    }
    async function save() {
      const r = await api.saveSettings(read());
      say(r.warnings.length ? "Saved. Check the readability notes below." : "Saved.");
    }
    const note = s.powered_by !== false ? h("p", { class: "rui-muted" }, `Client pages, sign-in emails and reports end with a small "${POWERED_BY}" line.`) : null;
    const wrap = h("div", { class: "rui-split" }, form, h("div", {}, h("h3", {}, "What your clients see"), preview, note));
    draw();
    if (warnings.length) say("Saved colors have readability notes below.");
    return wrap;
  }

  // ---- Domain
  async function domain() {
    const list = await api.domains();
    const input = h("input", { type: "text", placeholder: "reports.youragency.com", "aria-label": "Domain or subdomain" });
    const row = ({ domain: d, records }) => h("div", { class: "rui-card" },
      h("div", { class: "rui-row" }, h("strong", {}, d.host), h("span", { class: d.status === "verified" ? "rui-ok" : "rui-pending" }, d.status === "verified" ? (d.points_here ? "Live with HTTPS" : "Verified, waiting for the CNAME") : "Waiting for DNS")),
      d.last_error ? h("p", { class: "rui-bad" }, d.last_error) : null,
      h("p", {}, "Add these records where you manage DNS for this domain:"),
      h("table", { class: "rui-table" }, h("thead", {}, h("tr", {}, h("th", {}, "Type"), h("th", {}, "Name"), h("th", {}, "Value"))), h("tbody", {}, records.map((r) => h("tr", { title: r.why }, h("td", {}, r.record_type), h("td", {}, h("code", {}, r.name)), h("td", {}, h("code", {}, r.value)))))),
      h("small", {}, records.map((r) => `${r.record_type}: ${r.why}`).join(" ")),
      can("manager") ? h("div", { class: "rui-row" }, h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.checkDomain(d.host); show("domain"); }) }, "Check now"), h("button", { class: "rui-btn rui-ghost", onclick: () => guard(async () => { if (confirm(`Stop using ${d.host}? Client links on it will stop working.`)) { await api.removeDomain(d.host); show("domain"); } }) }, "Remove")) : null);
    const add = can("manager") && status.can_add_domain ? h("div", { class: "rui-row" }, input, h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.addDomain(input.value); show("domain"); }) }, "Add domain")) : null;
    const lim = status.limits ? h("p", { class: "rui-muted" }, `${status.domains} of ${status.limits.max_domains} domain${status.limits.max_domains === 1 ? "" : "s"} on ${status.limits.tier_name}.${status.can_add_domain ? "" : " Upgrade your plan to add more."}`) : null;
    return h("div", {}, h("p", {}, "Clients sign in at your own domain or subdomain. HTTPS turns on by itself once the records are found, usually within an hour."), lim, add, list.map(row));
  }

  // ---- Clients
  async function clients() {
    const rows = await api.clients();
    const lim = status.limits ? h("p", { class: "rui-muted" }, `${rows.length} of ${status.limits.max_clients} clients on ${status.limits.tier_name}.${rows.length >= status.limits.max_clients ? " Upgrade your plan to add more." : ""}`) : null;
    const tid = h("input", { type: "text", placeholder: "Account id", "aria-label": "Account id" });
    const add = can("manager") && status.can_add_client ? h("div", { class: "rui-row" }, tid, h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.addClient(tid.value.trim()); status = await api.status(); show("clients"); }) }, "Add client")) : null;
    const table = h("table", { class: "rui-table" },
      h("thead", {}, h("tr", {}, ["Client", "Status", "Missed calls", "Texts", "Booked", "Credits this month", "Monthly cap", "Logins", ""].map((t) => h("th", {}, t)))),
      h("tbody", {}, rows.map((c) => {
        const cap = h("input", { type: "number", min: 0, value: c.monthly_cap ?? "", placeholder: "No cap", style: "width:90px", disabled: !can("manager"), "aria-label": `Monthly credit cap for ${c.business_name}` });
        const near = c.monthly_cap ? c.credits_this_month / c.monthly_cap : 0;
        return h("tr", {},
          h("td", {}, c.business_name), h("td", {}, c.paused ? h("span", { class: "rui-bad" }, "Paused") : "Active"),
          h("td", { class: "n" }, c.missed_calls_this_month), h("td", { class: "n" }, c.texts_sent_this_month), h("td", { class: "n" }, c.booked_this_month),
          h("td", { class: "n" }, c.credits_this_month, near >= 0.8 ? h("span", { class: "rui-pending" }, ` (${Math.round(near * 100)}% of cap)`) : null),
          h("td", {}, cap, can("manager") ? h("button", { class: "rui-btn rui-ghost", onclick: () => guard(async () => { await api.setCap(c.tenant_id, cap.value === "" ? null : Number(cap.value)); say("Cap saved."); }) }, "Save") : null),
          h("td", { class: "n" }, c.logins),
          h("td", {}, h("a", { href: api.reportUrl(c.tenant_id, "pdf") }, "PDF"), " · ", h("a", { href: api.reportUrl(c.tenant_id, "csv") }, "CSV"),
            can("manager") ? [" · ", h("button", { class: "rui-link", onclick: () => guard(async () => { await api.pauseClient(c.tenant_id, !c.paused); show("clients"); }) }, c.paused ? "Resume" : "Pause"),
              " · ", h("button", { class: "rui-link rui-bad", onclick: () => guard(async () => { if (confirm(`Remove ${c.business_name} from your agency? Their dashboard logins stop working. Their account and data stay.`)) { await api.removeClient(c.tenant_id); status = await api.status(); show("clients"); } }) }, "Remove")] : null));
      })));
    return h("div", {}, h("p", {}, "Pause stops every text and call for that client until you resume. A monthly cap stops spending once the client uses that many credits this month."), lim, add, rows.length ? table : h("p", {}, "No clients yet."));
  }

  // ---- Client logins
  async function logins() {
    const [users, rows] = await Promise.all([api.logins(), api.clients()]);
    const name = (id) => rows.find((r) => r.tenant_id === id)?.business_name || id;
    const pick = h("select", { "aria-label": "Client" }, rows.map((r) => h("option", { value: r.tenant_id }, r.business_name)));
    const email = h("input", { type: "email", placeholder: "client@example.com", "aria-label": "Email" });
    const nm = h("input", { type: "text", placeholder: "Name", "aria-label": "Name" });
    const monthly = h("input", { type: "checkbox", checked: true, "aria-label": "Monthly report" });
    const add = can("manager") && rows.length ? h("div", { class: "rui-row" }, pick, email, nm, h("label", {}, monthly, " Monthly report"), h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.addLogin({ tenant_id: pick.value, email: email.value, name: nm.value, monthly_report: monthly.checked }); say("Login added. We emailed them an invite when your domain is live."); show("logins"); }) }, "Add login")) : null;
    return h("div", {}, h("p", {}, "Client logins see only their own dashboard and reports. They sign in with an emailed link, so there are no passwords."), add,
      h("table", { class: "rui-table" }, h("thead", {}, h("tr", {}, ["Email", "Name", "Client", "Monthly report", ""].map((t) => h("th", {}, t)))),
        h("tbody", {}, users.map((u) => h("tr", {}, h("td", {}, u.email), h("td", {}, u.name), h("td", {}, name(u.tenant_id)),
          h("td", {}, h("input", { type: "checkbox", checked: u.monthly_report, disabled: !can("manager"), "aria-label": "Monthly report", onchange: (e) => guard(() => api.updateLogin(u.id, { monthly_report: e.target.checked })) })),
          h("td", {}, u.disabled ? "Off " : "", can("manager") ? [h("button", { class: "rui-link", onclick: () => guard(async () => { await api.updateLogin(u.id, { disabled: !u.disabled }); show("logins"); }) }, u.disabled ? "Turn on" : "Turn off"), " · ", h("button", { class: "rui-link rui-bad", onclick: () => guard(async () => { if (confirm(`Remove the login for ${u.email}?`)) { await api.removeLogin(u.id); show("logins"); } }) }, "Remove")] : null))))));
  }

  // ---- Team
  async function team() {
    const t = await api.team();
    const email = h("input", { type: "email", placeholder: "teammate@youragency.com", "aria-label": "Email" });
    const nm = h("input", { type: "text", placeholder: "Name", "aria-label": "Name" });
    const r = h("select", { "aria-label": "Role" }, ["manager", "read_only", "owner"].map((x) => h("option", { value: x }, ROLE_NAME[x])));
    return h("div", {}, h("p", {}, "Owners manage the team and everything else. Managers change settings, clients and logins. Read-only can look but not change anything."),
      h("p", {}, h("strong", {}, "Account owner: "), t.owner || ""),
      can("owner") ? h("div", { class: "rui-row" }, email, nm, r, h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.saveMember(email.value, { name: nm.value, role: r.value }); show("team"); }) }, "Add or update")) : null,
      h("table", { class: "rui-table" }, h("thead", {}, h("tr", {}, ["Email", "Name", "Role", ""].map((x) => h("th", {}, x)))),
        h("tbody", {}, t.members.map((m) => h("tr", {}, h("td", {}, m.email), h("td", {}, m.name), h("td", {}, ROLE_NAME[m.role]),
          h("td", {}, can("owner") ? h("button", { class: "rui-link rui-bad", onclick: () => guard(async () => { await api.removeMember(m.email); show("team"); }) }, "Remove") : null))))));
  }

  // ---- Reports
  async function reports() {
    const [{ settings: s }, metrics] = await Promise.all([api.settings(), api.metrics()]);
    const boxes = metrics.map((m) => h("label", { class: "rui-check" }, h("input", { type: "checkbox", value: m.key, checked: s.visible_metrics.includes(m.key), disabled: !can("manager") }), " ", m.label));
    const day = h("input", { type: "number", min: 1, max: 28, value: s.monthly_report_day, style: "width:70px", disabled: !can("manager"), "aria-label": "Report day" });
    return h("div", {}, h("p", {}, "Pick what your clients see on their dashboard, in downloads and in the monthly report. Credits and costs are never shown to clients."),
      h("div", { class: "rui-checks" }, boxes),
      h("p", {}, "Monthly report goes out on day ", day, " of each month, as a PDF with your branding and a spreadsheet. Turn it on or off for each login under Client logins."),
      can("manager") ? h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.saveSettings({ ...s, visible_metrics: boxes.map((b) => b.querySelector("input")).filter((i) => i.checked).map((i) => i.value), monthly_report_day: Number(day.value) }); say("Report settings saved."); }) }, "Save report settings") : null);
  }

  // ---- Alerts
  async function alerts() {
    const { settings: s } = await api.settings();
    const em = h("input", { type: "email", value: s.notify.alert_email || "", disabled: !can("manager"), "aria-label": "Alert email" });
    const pctIn = h("input", { type: "number", min: 0, max: 100, value: s.notify.cap_alert_percent, style: "width:70px", disabled: !can("manager"), "aria-label": "Cap alert percent" });
    const copy = h("input", { type: "checkbox", checked: s.notify.report_copy, disabled: !can("manager"), "aria-label": "Copy me on reports" });
    return h("div", {}, h("label", { class: "rui-field" }, h("span", {}, "Send agency alerts to"), em),
      h("p", {}, "Alert me when a client has used ", pctIn, "% of its monthly credit cap (0 turns this off)."),
      h("label", {}, copy, " Tell me each time a monthly report goes to a client"),
      can("manager") ? h("div", {}, h("button", { class: "rui-btn", onclick: () => guard(async () => { await api.saveSettings({ ...s, notify: { alert_email: em.value.trim() || null, cap_alert_percent: Number(pctIn.value), report_copy: copy.checked } }); say("Alerts saved."); }) }, "Save alerts")) : null);
  }

  // ---- Credits
  async function credits() {
    const c = await api.credits();
    if (!c) return h("p", {}, "Your credit balance shows here once billing is connected.");
    return h("div", {}, h("div", { class: "rui-tiles" }, h("div", { class: "rui-tile" }, h("small", {}, "Balance"), h("b", {}, c.balance)), h("div", { class: "rui-tile" }, h("small", {}, "Included each month"), h("b", {}, c.included_monthly)), h("div", { class: "rui-tile" }, h("small", {}, "Used this month"), h("b", {}, c.used_this_month))),
      c.packs.length ? h("table", { class: "rui-table" }, h("thead", {}, h("tr", {}, h("th", {}, "Pack"), h("th", {}, "Credits"), h("th", {}, "Price"))), h("tbody", {}, c.packs.map((p) => h("tr", {}, h("td", {}, p.name), h("td", { class: "n" }, p.credits), h("td", {}, p.price_label))))) : null,
      c.buy_url && can("owner") ? h("p", {}, h("a", { class: "rui-btn", href: c.buy_url }, "Buy credits")) : null);
  }

  // ---- Activity
  async function activity() {
    const log = await api.activity();
    return h("div", {}, h("p", {}, "Every change made in Agency settings, newest first."),
      h("table", { class: "rui-table" }, h("thead", {}, h("tr", {}, ["When", "Who", "What", "Details"].map((x) => h("th", {}, x)))),
        h("tbody", {}, log.map((a) => h("tr", {}, h("td", {}, new Date(a.at).toLocaleString()), h("td", {}, a.actor), h("td", {}, a.action.replaceAll("_", " ")), h("td", {}, a.detail))))));
  }

  const SECTIONS = { branding, domain, clients, logins, team, reports, alerts, credits, activity };

  (async () => {
    await guard(async () => {
      status = await api.status();
      role = status.role || "read_only";
      const l = status.limits;
      root.querySelector(".rui-limits").textContent = l ? `${l.tier_name}: up to ${l.max_clients} clients and ${l.max_domains} domain${l.max_domains === 1 ? "" : "s"}${l.overridden ? " (raised by the platform admin)" : ""}. Your role: ${ROLE_NAME[role]}.` : "";
      show("branding");
    });
  })();
}
