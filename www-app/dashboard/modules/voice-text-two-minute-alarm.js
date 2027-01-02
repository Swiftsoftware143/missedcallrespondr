// voice-text-two-minute-alarm.js — the Two-Minute Alarm panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/two-minute-alarm.
import { vtPanel } from './voice-text-shared.js';

const TwoMinuteAlarm = vtPanel({
  key: 'two_minute_alarm',
  endpoint: '/voice-text/two-minute-alarm',
  title: 'Two-Minute Alarm',
  blurb: 'Pages the VA once when a missed call still has no text after the alarm window, from the alert number so a client kill switch cannot silence it.',
  fields: [['alarm_after_secs', 'Alarm after (s)'], ['alert_from_number', 'Alert from number']],
});

export { TwoMinuteAlarm };
