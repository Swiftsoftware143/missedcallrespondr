// voice-text-thread-booking.js — the Thread Booking panel (kanban t_79a51143).
// One capability, one panel, one endpoint: GET /api/v1/voice-text/thread-booking.
import { vtPanel } from './voice-text-shared.js';

const ThreadBooking = vtPanel({
  key: 'thread_booking',
  endpoint: '/voice-text/thread-booking',
  title: 'Thread Booking',
  blurb: 'Offers numbered appointment slots inside the text thread; replying with a number books it. The offer lasts 30 minutes.',
  fields: [['offer_minutes', 'Offer lasts (min)']],
});

export { ThreadBooking };
