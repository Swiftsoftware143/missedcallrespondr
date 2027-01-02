// voice-text-receptionist.js — the Voice Receptionist panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/voice-receptionist.
import { vtPanel } from './voice-text-shared.js';

const VoiceReceptionist = vtPanel({
  key: 'voice_receptionist',
  endpoint: '/voice-text/voice-receptionist',
  title: 'Voice Receptionist',
  blurb: 'Answers a call the owner could not pick up: says it is an automated assistant, answers from the business knowledge, books a slot or takes a message. Off by default.',
  fields: [['business_name', 'Business name'], ['timezone', 'Time zone'], ['sending_number', 'Sending number'], ['max_turns', 'Max turns'], ['after_hours_only', 'After hours only'], ['knowledge', 'Business knowledge']],
});

export { VoiceReceptionist };
