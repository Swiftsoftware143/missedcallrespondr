// voice-text-pause-by-text.js — the Pause by Text panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/pause-by-text.
import { vtPanel } from './voice-text-shared.js';

const PauseByText = vtPanel({
  key: 'pause_by_text',
  endpoint: '/voice-text/pause-by-text',
  title: 'Pause by Text',
  blurb: 'A person can reply PAUSE or RESUME to a text; cancelling a plan needs CANCEL PLAN then CONFIRM within fifteen minutes.',
  fields: [['on', 'Capability on'], ['keywords', 'Keywords']],
});

export { PauseByText };
