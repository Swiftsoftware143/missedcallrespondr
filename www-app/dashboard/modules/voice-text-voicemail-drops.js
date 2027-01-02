// voice-text-voicemail-drops.js — the Voicemail Drops panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/voicemail-drops.
import { vtPanel } from './voice-text-shared.js';

const VoicemailDrops = vtPanel({
  key: 'voicemail_drop',
  endpoint: '/voice-text/voicemail-drops',
  title: 'Voicemail Drops',
  blurb: 'Plays a recorded message after the beep and hangs up; a live person gets a short line instead. Treated as a call: voice consent, hours and daily limits apply.',
  fields: [['requires_voice_consent', 'Voice consent required'], ['max_calls_per_day', 'Max calls/day']],
  actions: [
  {
    label: 'Queue a voicemail drop', button: 'Queue drop', method: 'POST', path: '/voice-text/voicemail-drops', ok: 'Voicemail drop queued.',
    fields: [{name: 'phone', label: 'Phone', placeholder: '+15551234567'}, {name: 'audio_url', label: 'Recording URL', placeholder: 'https://…'}]
  }
  ],
});

export { VoicemailDrops };
