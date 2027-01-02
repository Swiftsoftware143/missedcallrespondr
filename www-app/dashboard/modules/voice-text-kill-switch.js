// voice-text-kill-switch.js — the Kill Switch panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/kill-switch.
import { vtPanel } from './voice-text-shared.js';

const KillSwitch = vtPanel({
  key: 'kill_switch',
  endpoint: '/voice-text/kill-switch',
  title: 'Kill Switch',
  blurb: 'Stops every text and call for this workspace. Staff alerts (the VA page) still go out.',
  fields: [['engaged', 'Engaged'], ['reason', 'Reason'], ['set_by', 'Set by'], ['at', 'At'], ['capability_on', 'Capability on']],
  actions: [
  {
    label: 'Engage the kill switch', button: 'Engage', method: 'PUT', path: '/voice-text/kill-switch', ok: 'Kill switch engaged.',
    fields: [{name: 'reason', label: 'Reason', placeholder: 'why every send must stop'}]
  },
  {
    label: 'Release the kill switch', button: 'Release', method: 'PUT', path: '/voice-text/kill-switch', ok: 'Kill switch released.',
    fields: []
  }
  ],
});

export { KillSwitch };
