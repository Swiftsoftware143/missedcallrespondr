// voice-text-hub-link.js — the Agent Hub Link panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/hub-link.
import { vtPanel } from './voice-text-shared.js';

const HubLink = vtPanel({
  key: 'hub_link',
  endpoint: '/voice-text/hub-link',
  title: 'Agent Hub Link',
  blurb: 'Hands a missed call to an existing Agent Hub deployment through its missed-call hook; Respondr then skips its own text-back so nobody is texted twice.',
  fields: [['on', 'Capability on'], ['link', 'Current link']],
  actions: [
  {
    label: 'Link an Agent Hub deployment', button: 'Save link', method: 'PUT', path: '/voice-text/hub-link', ok: 'Agent Hub link saved.',
    fields: [{name: 'hub_base_url', label: 'Hub base URL', placeholder: 'https://hub.example.com'}, {name: 'deployment_key', label: 'Deployment key', placeholder: 'Deployment key'}, {name: 'shared_secret', label: 'Shared secret', placeholder: '16+ characters'}]
  },
  {
    label: 'Unlink', button: 'Unlink', method: 'DELETE', path: '/voice-text/hub-link', ok: 'Unlinked.',
    fields: []
  }
  ],
});

export { HubLink };
