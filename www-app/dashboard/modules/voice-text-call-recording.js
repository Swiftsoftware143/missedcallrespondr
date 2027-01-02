// voice-text-call-recording.js — the Call Recording panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/call-recording.
import { vtPanel } from './voice-text-shared.js';

const CallRecording = vtPanel({
  key: 'call_recording',
  endpoint: '/voice-text/call-recording',
  title: 'Call Recording',
  blurb: 'Speaks the recording announcement before recording starts, keeps the transcript and scores urgency 0-100. The provider-side recording is not live on this deployment yet.',
  fields: [['announcement', 'Announcement spoken first'], ['hot_lead_threshold', 'Hot-lead threshold'], ['recording_live', 'Recording live']],
});

export { CallRecording };
