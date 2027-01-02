// voice-text-tendlc-intake.js — the 10DLC Intake panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/tendlc.
import { vtPanel } from './voice-text-shared.js';

const TendlcIntake = vtPanel({
  key: 'tendlc_intake',
  endpoint: '/voice-text/tendlc',
  switchKey: 'tendlc_intake',
  title: '10DLC Intake',
  blurb: 'The carrier registration intake: legal name, entity, address and opt-in wording, checked for the usual carrier rejections before saving. The business tax id never leaves the store through this screen.',
  fields: [['intake_on', 'Intake on'], ['gate_on', 'Gate on'], ['status', 'Registration status'], ['campaign_id', 'Campaign id'], ['problems', 'Problems to fix'], ['intake', 'Intake on file'], ['updated_at', 'Updated']],
});

export { TendlcIntake };
