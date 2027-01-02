// voice-text-tendlc-gate.js — the 10DLC Gate panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/tendlc-gate.
import { vtPanel } from './voice-text-shared.js';

const TendlcGate = vtPanel({
  key: 'tendlc_gate',
  endpoint: '/voice-text/tendlc-gate',
  switchKey: 'tendlc_gate',
  title: '10DLC Gate',
  blurb: 'No text leaves this workspace until the 10DLC registration is approved and the gate is switched on.',
  fields: [['on', 'Gate on'], ['status', 'Registration status'], ['campaign_id', 'Campaign id'], ['texts_allowed', 'Texts allowed now']],
});

export { TendlcGate };
