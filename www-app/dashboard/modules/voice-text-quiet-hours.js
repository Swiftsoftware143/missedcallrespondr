// voice-text-quiet-hours.js — the Quiet Hours panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/quiet-hours.
import { vtPanel } from './voice-text-shared.js';

const QuietHours = vtPanel({
  key: 'quiet_hours',
  endpoint: '/voice-text/quiet-hours',
  title: 'Quiet Hours',
  blurb: 'Sends only inside the sending window in the lead\'s own time zone, and caps unprompted texts and calls per person per day; held messages go out when the window opens.',
  fields: [['quiet_start_hour', 'Quiet ends (hour)'], ['quiet_end_hour', 'Quiet starts (hour)'], ['max_unprompted_texts_per_day', 'Max texts/person/day'], ['max_unprompted_calls_per_day', 'Max calls/person/day'], ['text_back_requires_consent', 'Text-back needs consent']],
});

export { QuietHours };
