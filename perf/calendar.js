import http from 'k6/http';
import { check } from 'k6';

// ---------------------------------------------------------------------------
// Calendar module of the k6 load test: one handler per operation of /calendar, composed by /load-test.js (which owns
// the coverage gate, the scenarios and the thresholds).
//
// The writes run as user 2 (the default caller of `crud`) and are approved by its Responsable (`data.responsable`,
// user 5 of init-test.sql); the GET handlers read the volume seeded by init-perf.sql as seeded agents.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the handlers build their URLs with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// EdDSA tokens signed by performance_test.sh with this run's key, like Core signs them (MAIR-474,
// MAIR-680): k6 cannot sign Ed25519 and nothing is signed with a committed key. The file maps every
// seeded caller's id to its token, with the role init-test.sql / init-perf.sql gives it.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));
// Responsable of group 20 (init-test.sql): approves the events user 2 assigns to it.
export const RESPONSABLE_ID = __ENV.PERF_RESPONSABLE_ID || '5';
// The crud scenario writes in July 2030, away from the seeded events.
const WRITE_DATE = '2030-07-01';

// Rows of init-perf.sql (Calendar API's volume seed): agents 300001..302000; event 100000 + g
// (g = 0..49999) starts on day g % 730 of 2026-2027 and has the members 300001 + (g + 1 + 97k) % 2000,
// k = 0..2. Agent i is therefore a member of the events g = (i - 1) % 2000 + 2000m, m = 0..24.
const AGENTS = { first: 300001, count: 2000 };
const EVENTS = { first: 100000, perAgent: 25 };
const SEED_START = Date.UTC(2026, 0, 1);

// State of the current iteration (module scope is per VU in k6).
let state = {};

// Token of seeded caller `id`, signed by performance_test.sh (fails the run on an unknown id).
function jwtOf(id) {
  const token = TOKENS[String(id)];
  if (!token) throw new Error(`no token signed for user ${id}: see performance_test.sh`);
  return token;
}

function bearer(token) {
  return { Authorization: `Bearer ${token}` };
}

const randomInt = (max) => Math.floor(Math.random() * max);
const agentTokens = {};
const pad = (n) => String(n).padStart(2, '0');

/**
 * A random seeded agent, one of the events it is a member of and the month of that event (the range the
 * front reads): the reads must find that event.
 */
function randomAgentMonth() {
  const index = randomInt(AGENTS.count);
  const id = AGENTS.first + index;
  if (!agentTokens[id]) agentTokens[id] = bearer(jwtOf(id));
  const g = ((index - 1 + AGENTS.count) % AGENTS.count) + AGENTS.count * randomInt(EVENTS.perAgent);
  const day = new Date(SEED_START + (g % 730) * 86400000);
  const [year, month] = [day.getUTCFullYear(), day.getUTCMonth() + 1];
  const last = new Date(Date.UTC(year, month, 0)).getUTCDate();
  return {
    id,
    headers: agentTokens[id],
    eventId: EVENTS.first + g,
    range: { from: `${year}-${pad(month)}-01`, to: `${year}-${pad(month)}-${pad(last)}` },
  };
}

const hasEvent = (events, eventId) => Array.isArray(events) && events.some((event) => Number(event.id) === eventId);

function need(value, what) {
  if (value === undefined || value === null) {
    throw new Error(`${what} is missing, an earlier handler of this iteration failed`);
  }
  return value;
}

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

function eventBody(title) {
  return {
    title,
    date: WRITE_DATE,
    startTime: '09:00',
    endTime: '10:00',
    category: 'meeting',
    service: 'direction',
    location: 'Town hall',
    assigneeIds: [`user-${RESPONSABLE_ID}`],
  };
}

export const handlers = {
  // --- Calendar reads ---
  // As a random seeded agent, over the month of one of its events (MAIR-474): the event must be listed.
  'GET /calendar/bootstrap': ({ request }) => {
    const agent = randomAgentMonth();
    check(request({ query: agent.range, headers: agent.headers }), {
      'bootstrap 200': (r) => r.status === 200,
      'bootstrap is the agent and lists its event': (r) =>
        r.status === 200 && (json(r) || {}).currentUser?.id === `user-${agent.id}` && hasEvent((json(r) || {}).events, agent.eventId),
    });
  },
  'GET /calendar/events': ({ request }) => {
    const agent = randomAgentMonth();
    check(request({ query: agent.range, headers: agent.headers }), {
      'events 200': (r) => r.status === 200,
      'events lists the agent event': (r) => r.status === 200 && hasEvent(json(r), agent.eventId),
    });
  },
  // MAIR-557: the opened event, with the rights the lists no longer carry.
  'GET /calendar/events/{id}': ({ request }) => {
    const agent = randomAgentMonth();
    check(request({ path: { id: agent.eventId }, headers: agent.headers }), {
      'event 200': (r) => r.status === 200,
      'event carries the caller rights': (r) => r.status === 200 && Number((json(r) || {}).id) === agent.eventId && typeof (json(r) || {}).canEdit === 'boolean',
    });
  },
  // MAIR-525: the period alone, normalized: the agent's event is listed and its members are in `users`.
  'GET /calendar/period': ({ request }) => {
    const agent = randomAgentMonth();
    check(request({ query: agent.range, headers: agent.headers }), {
      'period 200': (r) => r.status === 200,
      'period lists the agent event and indexes its members': (r) => {
        const body = json(r) || {};
        const event = Array.isArray(body.events) ? body.events.find((entry) => Number(entry.id) === agent.eventId) : undefined;
        return r.status === 200 && event !== undefined && (event.assigneeIds || []).every((id) => body.users && body.users[id]);
      },
    });
  },
  // The seeded agents belong to no group: they may only assign themselves.
  'GET /calendar/assignees': ({ request }) => {
    const agent = randomAgentMonth();
    check(request({ query: agent.range, headers: agent.headers }), {
      'assignees 200': (r) => r.status === 200,
      'assignees is the agent': (r) =>
        r.status === 200 && Array.isArray(json(r)) && json(r).some((assignee) => assignee.id === `user-${agent.id}`),
    });
  },
  'GET /calendar/categories': ({ request }) =>
    check(request(), { 'categories 200': (r) => r.status === 200 && Array.isArray(json(r)) && json(r).length > 0 }),
  'GET /calendar/services': ({ request }) =>
    check(request(), { 'services 200': (r) => r.status === 200 && Array.isArray(json(r)) && json(r).length > 0 }),

  // --- Event writes ---
  // Two events: one kept for PATCH and approval, one for DELETE (which runs before PATCH).
  'POST /calendar/events': ({ request }) => {
    [state.eventId, state.disposableEventId] = ['k6 event', 'k6 deleted event'].map((title) => {
      const res = request({ body: eventBody(title) });
      check(res, { 'create event 201': (r) => r.status === 201 });
      return (json(res) || {}).id;
    });
  },
  'DELETE /calendar/events/{id}': ({ request }) =>
    check(request({ path: { id: need(state.disposableEventId, 'disposable event') } }), {
      'delete event 204': (r) => r.status === 204,
    }),
  'PATCH /calendar/events/{id}': ({ request }) =>
    check(request({ path: { id: need(state.eventId, 'created event') }, body: { title: 'k6 event, patched' } }), {
      'patch event 200': (r) => r.status === 200,
    }),
  // The event was created by a User and assigned to its Responsable: it is pending until then.
  'PATCH /calendar/events/{id}/approval': ({ request, data }) =>
    check(request({ path: { id: need(state.eventId, 'created event') }, body: { approvalStatus: 'approved' }, headers: data.responsable }), {
      'approve event 200': (r) => r.status === 200 && (json(r) || {}).approvalStatus === 'approved',
    }),
  // The Responsable is assigned to the kept event: they answer its invitation.
  'PUT /calendar/events/{id}/participation': ({ request, data }) =>
    check(request({ path: { id: need(state.eventId, 'created event') }, body: { status: 'accepted' }, headers: data.responsable }), {
      'answer invitation 200': (r) => r.status === 200 && (json(r) || {}).myParticipation === 'accepted',
    }),
};

/** A new `crud` iteration: forgets the resources of the previous one. */
export function reset() {
  state = {};
}

// Deletes the event kept by the handlers, so that the July listing does not grow during the test.
// Only its creator (user 2) may delete it.
export function cleanup(data) {
  if (state.eventId === undefined || state.eventId === null) return;
  const op = 'DELETE /calendar/events/{id}';
  http.del(coverage.url(op, { id: state.eventId }), null, { headers: data.user, tags: { op } });
}

export function eventsRush() {
  const agent = randomAgentMonth();
  const op = 'GET /calendar/events';
  check(http.get(coverage.url(op, {}, agent.range), { headers: agent.headers, tags: { op: 'events_rush' } }), {
    'rush events lists the agent event': (r) => r.status === 200 && hasEvent(json(r), agent.eventId),
  });
}
