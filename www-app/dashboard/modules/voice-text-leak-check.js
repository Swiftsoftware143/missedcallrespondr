// voice-text-leak-check.js — the Leak Check panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/leak-check.
import { vtPanel } from './voice-text-shared.js';

const LeakCheck = vtPanel({
  key: 'leak_check',
  endpoint: '/voice-text/leak-check',
  title: 'Leak Check',
  blurb: 'A LEAK keyword reply counts as recorded consent: the thread asks for the business name and main number and tells the VA.',
  fields: [['on', 'Capability on'], ['keyword', 'Keyword']],
});

export { LeakCheck };
