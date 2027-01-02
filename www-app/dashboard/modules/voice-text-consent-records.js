// voice-text-consent-records.js — the Consent Records panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/consent.
import { vtPanel } from './voice-text-shared.js';

const ConsentRecords = vtPanel({
  key: 'consent_records',
  endpoint: '/voice-text/consent',
  title: 'Consent Records',
  blurb: 'Append-only consent log per phone and channel, never deleted. STOP is honored across the whole workspace. The CSV export is GET /api/v1/voice-text/consent.csv.',
  fields: [['on', 'Capability on'], ['count', 'Records']],
  downloads: [
    { label: 'Export the consent log as CSV', button: 'Download CSV', path: '/voice-text/consent.csv', filename: 'consent-log.csv', ok: 'Consent log downloaded.' }
  ],
  actions: [
  {
    label: 'Record consent', button: 'Record', method: 'POST', path: '/voice-text/consent', ok: 'Consent recorded.',
    fields: [{name: 'phone', label: 'Phone', placeholder: '+15551234567'}, {name: 'channel', label: 'Channel (sms or voice)', placeholder: 'sms'}]
  }
  ],
});

export { ConsentRecords };
