// ── IN-APP SUPPORT CHAT (kanban t_c7070c66, 2026-12-25) ───────────────────────────────────────
// Same arm CoreSwift-CRM shipped (t_205d8b81): the CoreSwift support chat/ticket sits INSIDE the
// logged-in console. NewOaks stays public-marketing only, one bubble per page.
//
// A signed-in customer already has this app's own Support/Tickets screen. What they could not do
// was reach OUR desk — the desk the public help centre offers — without leaving the app. This
// embeds the SAME support widget the help centre uses (/s/<desk>/widget.js on the CoreSwift-CRM
// deployment), addressed to that deployment's own desk: the desk id is read from its public
// help-centre index (admin_settings.helpdesk_default_workspace, the value the help centre itself
// embeds), so NO id is hardcoded here and a different deployment resolves its own desk.
//
// Loaded by renderApp() only while a session is live; removed on sign-out so the bubble never
// sits on the sign-in screen. The script-tag id makes a second load a no-op.

const DESK_ORIGIN = 'https://app.coreswiftcrm.com';
let deskTid = '';

function mcSupportChatStyle() {
  // The console keeps the per-screen guide "?" in the bottom-right corner (inline-guide-widget.js,
  // 48px at bottom 24 / right 24). One corner, no overlap: the support bubble sits directly ABOVE
  // that button, never on top of it (same rule CoreSwift-CRM measured).
  if (document.getElementById('mc-support-chat-style')) return;
  const st = document.createElement('style');
  st.id = 'mc-support-chat-style';
  st.textContent = '.csb-fab{bottom:84px !important}';
  document.head.appendChild(st);
}

function mcSupportChatInject(tid) {
  if (!tid || document.getElementById('mc-support-chat')) return;
  mcSupportChatStyle();
  const s = document.createElement('script');
  s.id = 'mc-support-chat';
  s.src = DESK_ORIGIN + '/s/' + encodeURIComponent(tid) + '/widget.js';
  s.async = true;
  document.body.appendChild(s);
}

export function mcSupportChatLoad() {
  if (!sessionStorage.getItem('mc_token')) return;
  if (document.getElementById('mc-support-chat')) return;
  if (deskTid) { mcSupportChatInject(deskTid); return; }
  fetch(DESK_ORIGIN + '/api/public/helpdesk/kb/index')
    .then(function (r) { return r.ok ? r.json() : null; })
    .then(function (d) {
      const tid = d && d.tenant_id ? String(d.tenant_id) : '';
      if (!tid) return;
      deskTid = tid;
      if (sessionStorage.getItem('mc_token')) mcSupportChatInject(tid);
    })
    .catch(function () { /* the console works without the bubble */ });
}

export function mcSupportChatUnload() {
  const s = document.getElementById('mc-support-chat');
  if (s) s.remove();
  const st = document.getElementById('mc-support-chat-style');
  if (st) st.remove();
  const leftovers = document.querySelectorAll('.csb-fab, #crm-support-root');
  for (let i = 0; i < leftovers.length; i++) leftovers[i].remove();
}

// core.js's API.logout() cannot import this module without a cycle; it calls this hook instead.
window.__mcSupportChatUnload = mcSupportChatUnload;
