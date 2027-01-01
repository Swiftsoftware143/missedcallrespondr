// console-nav.js — the operator console's navigation MODEL (kanban t_b367ed3b, David fleet rule
// 2026-12-15). The sidebar is a mode switcher: [ My Workspace ] | [ Admin ]. The Admin menu is an
// accordion of the six pillars below, collapsed by default with the active group open.
//
// One screen appears exactly ONCE across every pillar. `adminOnly` entries are operator surfaces:
// the API refuses them 403 'Platform admin role required' for any other account, and the shell
// filters them fail-CLOSED with the same role list. Profile (My Account) is deliberately NOT here —
// it lives in the avatar menu.
//
// The panels below are the real product surfaces only: no 'Loyalty & Rewards' pillar, because
// MissedCall Respondr has no loyalty/rewards module (no points, tiers, referrals or reward routes
// in src/routes.rs) and a pillar an app has no modules for must not appear at all (David 2026-12-15,
// bus seq 6119).

import { PLATFORM_ADMIN_ROLES } from './core.js';

export const ADMIN_PILLARS = [
  { id: 'pil-overview', label: 'Overview & Ops', items: [
    { id: 'ops', label: 'Operator Console', icon: '🛠', adminOnly: true },
    { id: 'dashboard', label: 'Dashboard', icon: '📊' },
    { id: 'site-config', label: 'Site Config', icon: '🌐', adminOnly: true },
    { id: 'demo-line', label: 'Demo Line', icon: '🎧', adminOnly: true },
    { id: 'feedback', label: 'Feedback', icon: '💬', adminOnly: true },
    { id: 'spam-shield-admin', label: 'Spam Shield', icon: '🛡️', adminOnly: true }
  ] },
  { id: 'pil-engagement', label: 'Campaigns & Engagement', items: [
    { id: 'campaigns', label: 'Campaigns', icon: '📣' },
    // Campaign templates (kanban t_5f549b34): master library + all-clients analytics, from the
    // voice+texting crate. The screen itself is always reachable for platform admins and the
    // all-clients analytics inside it has NO switch (always on, opens first; Duet 01MAX68W1V).
    // Only the per-tenant campaign_templates capability is switch-gated.
    { id: 'campaign-templates', label: 'Campaign Templates', icon: '🧩', adminOnly: true },
    { id: 'rules', label: 'Response Rules', icon: '⚙️' },
    { id: 'templates', label: 'Templates', icon: '📋' },
    { id: 'onboarding', label: 'Onboarding', icon: '📝' },
    { id: 'follow-ups', label: 'Follow-Ups', icon: '⏰' },
    { id: 'calendar', label: 'Calendar', icon: '📅' },
    { id: 'leads', label: 'Leads', icon: '🎯' },
    { id: 'deals', label: 'Deals', icon: '💰' }
  ] },
  // No 'Loyalty & Rewards' pillar: MissedCall Respondr ships no loyalty/rewards module, and a
  // pillar an app has no modules for must not appear at all (David 2026-12-15, bus seq 6119).
  { id: 'pil-audience', label: 'Audience & Comms', items: [
    { id: 'contacts', label: 'Contacts', icon: '👥' },
    { id: 'lists', label: 'Lists', icon: '📇' },
    { id: 'tags', label: 'Tags', icon: '🏷️' },
    { id: 'sms', label: 'SMS Compliance', icon: '📱' },
    { id: 'tickets', label: 'Tickets', icon: '🎫' },
    { id: 'clients', label: 'Clients', icon: '🤝' }
  ] },
  { id: 'pil-billing', label: 'Tenants & Billing', items: [
    { id: 'tenants', label: 'Tenants', icon: '🗂️', adminOnly: true },
    // PORTFOLIO IS ITS OWN TAB (David 2026-12-25, Muse bus 9563 — "admin tab portfolio separate"):
    // the operator's own businesses sit beside the customers, never inside them. The Tenants tab
    // also keeps its own Portfolio screen; this tab is the separate front door. The Agency tab
    // (SwiftImpact's clients) is NOT here and has no admin screen at all (Muse bus 9566/9567).
    { id: 'portfolio', label: 'Portfolio', icon: '🏢', adminOnly: true },
    { id: 'plans', label: 'Plans & Features', icon: '💳', adminOnly: true },
    // Credit Pricing (DRAFT, kanban t_26081670): per-action credit costs, packs, overage, caps, add-ons.
    { id: 'credit-pricing', label: 'Credit Pricing', icon: '🪙', adminOnly: true },
    { id: 'agency-overrides', label: 'Agency Overrides', icon: '🔓', adminOnly: true },
    { id: 'provisioning', label: 'Provisioning', icon: '🏷', adminOnly: true },
    { id: 'payment-providers', label: 'Payment Providers', icon: '💳', adminOnly: true },
    { id: 'my-plan', label: 'Plan & Pricing', icon: '🧾' }
  ] },
  { id: 'pil-system', label: 'System & Support', items: [
    { id: 'email-provider', label: 'Email Provider', icon: '📧', adminOnly: true },
    { id: 'email-templates', label: 'Email Templates', icon: '📨', adminOnly: true },
    { id: 'branding', label: 'Email Branding', icon: '🎨' },
    { id: 'workspaces', label: 'Workspaces', icon: '🗃️' },
    { id: 'team', label: 'Your Team', icon: '👥' },
    { id: 'core', label: 'CoreSwift', icon: '🔗' },
    { id: 'api-keys', label: 'API Keys', icon: '🔑' },
    { id: 'mcp', label: 'MCP', icon: '🔌' }
  ] }
];

export const isPlatformAdminRole = (role) => !!role && PLATFORM_ADMIN_ROLES.indexOf(role) >= 0;

// visiblePillars: drop operator-only entries for a non-admin, and drop any pillar left with no
// entries (no empty accordion, no note-only pillar — David 2026-12-15).
export const visiblePillars = (isAdmin) => ADMIN_PILLARS
  .map(p => ({ ...p, items: p.items.filter(n => !n.adminOnly || isAdmin) }))
  .filter(p => p.items.length > 0);

// Accordion state. `adminPillar === undefined` means "no manual choice yet": the group holding the
// current view opens itself and every other group is collapsed. Once the operator clicks a heading,
// that explicit choice wins (null = all closed).
export const pillarOpen = (pillars, view, adminPillar) => (p) => {
  if (adminPillar !== undefined) return adminPillar === p.id;
  const active = pillars.filter(g => g.items.some(it => it.id === view))[0];
  return !!(active && active.id === p.id);
};

export const allNavIds = () => ADMIN_PILLARS.flatMap(p => p.items.map(i => i.id));
