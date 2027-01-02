// voice-text-lead-finder.js — the Lead Finder panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/lead-finder.
import { vtPanel } from './voice-text-shared.js';

const LeadFinder = vtPanel({
  key: 'lead_finder',
  endpoint: '/voice-text/lead-finder',
  title: 'Lead Finder',
  blurb: 'Texts the missed caller, asks the qualifying questions and scores the lead. Only people who called are ever texted, and nothing is sent to a landline.',
  fields: [['hot_lead_threshold', 'Hot-lead threshold'], ['leads_captured', 'Leads captured']],
});

export { LeadFinder };
