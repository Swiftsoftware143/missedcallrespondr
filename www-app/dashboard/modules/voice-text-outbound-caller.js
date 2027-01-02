// voice-text-outbound-caller.js — the Outbound Caller panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/outbound-caller.
import { vtPanel } from './voice-text-shared.js';

const OutboundCaller = vtPanel({
  key: 'outbound_caller',
  endpoint: '/voice-text/outbound-caller',
  title: 'Outbound Caller',
  blurb: 'Calls a missed caller back after the callback delay, with voice consent checked first. Queue a callback for a number below.',
  fields: [['callback_delay_secs', 'Callback delay (s)'], ['max_calls_per_day', 'Max calls/day'], ['queued_callbacks', 'Queued callbacks']],
  actions: [
  {
    label: 'Queue a callback', button: 'Queue callback', method: 'POST', path: '/voice-text/outbound-caller', ok: 'Callback queued.',
    fields: [{name: 'phone', label: 'Phone', placeholder: '+15551234567'}]
  }
  ],
});

export { OutboundCaller };
