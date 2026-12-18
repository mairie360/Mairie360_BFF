import http from 'k6/http';
import exec from 'k6/execution';
import { check, fail } from 'k6';
import { jwtOf } from '/perf/tokens.js';

// ---------------------------------------------------------------------------
// Notification module of the k6 load test (MAIR-1398): the bell of every screen, composed by /load-test.js (which owns
// the coverage gate, the scenarios and the thresholds), plus the badge rush.
//
// Rows of init-perf.sql (all written by the Admin): agents 500001..509900 hold 20 unread notifications each and only
// read them; agents 509901..509950 hold 500 each and consume them one at a time; agents 509951..510000 consume all of
// theirs. One writer per VU, so two VUs never consume each other's notifications.
// ---------------------------------------------------------------------------

let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

const READERS = { first: 500001, count: 9900 };
const CONSUMERS = { first: 509901, count: 50 };
const EMPTIERS = { first: 509951, count: 50 };
const SEEDED = 20;
const PAGE = 10;

const headersOf = {};
function auth(id) {
  if (!headersOf[id]) headersOf[id] = { Authorization: `Bearer ${jwtOf(id)}` };
  return headersOf[id];
}

/** A random reader. */
function reader() {
  return auth(READERS.first + Math.floor(Math.random() * READERS.count));
}

/** The agent of `pool` this VU writes as. */
function writer(pool) {
  const id = pool.first + ((exec.vu.idInTest - 1) % pool.count);
  return { id, headers: auth(id) };
}

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

const NOT_A_HANDSHAKE_IS_EXPECTED = http.expectedStatuses(400);

export const handlers = {
  'GET /notifications': ({ request }) =>
    check(request({ headers: reader(), query: { limit: PAGE } }), {
      'notifications 200': (r) => r.status === 200,
      'notifications read the seed': (r) => r.status === 200 && json(r).items.length === PAGE,
      'every notification has its link': (r) => r.status === 200 && json(r).items.every((item) => item.href !== null && item.label.length > 0),
    }),
  'GET /notifications/unread-count': ({ request }) =>
    check(request({ headers: reader() }), {
      'unread count 200': (r) => r.status === 200,
      'unread count reads the seed': (r) => r.status === 200 && json(r).unreadCount === SEEDED,
    }),
  // k6/http cannot upgrade a connection: the plain GET answers 400, and it is what the coverage counts.
  'GET /notifications/ws': ({ request }) =>
    check(request({ headers: reader(), params: { responseCallback: NOT_A_HANDSHAKE_IS_EXPECTED } }), {
      'notifications ws plain GET 400': (r) => r.status === 400,
    }),
  // The oldest notification of the consumer, read from its list first.
  'DELETE /notifications/{notificationId}': ({ request }) => {
    const agent = writer(CONSUMERS);
    const listed = json(http.get(coverage.url('GET /notifications', undefined, { limit: 1 }), { headers: agent.headers }));
    const id = listed?.items?.[0]?.id;
    if (id === undefined) fail(`k6 fixture: user ${agent.id} has no notification left, seed more in init-perf.sql`);
    check(request({ headers: agent.headers, path: { notificationId: id } }), {
      'consume notification 204': (r) => r.status === 204,
    });
  },
  'DELETE /notifications': ({ request }) => {
    const agent = writer(EMPTIERS);
    check(request({ headers: agent.headers }), { 'consume all notifications 204': (r) => r.status === 204 });
    check(http.get(coverage.url('GET /notifications/unread-count'), { headers: agent.headers }), {
      'nothing left after consuming all': (r) => r.status === 200 && json(r).unreadCount === 0,
    });
  },
};

export function badgeRush() {
  check(http.get(coverage.url('GET /notifications/unread-count'), { headers: reader(), tags: { op: 'badge_rush' } }), {
    'badge rush 200': (r) => r.status === 200,
  });
}

/** Scenarios this module adds to `reads` and `crud` when it is the one under test (K6_MODULE=notification). */
export function scenarios(profile) {
  return {
    badge_rush: {
      executor: 'constant-arrival-rate',
      exec: 'badgeRush',
      startTime: '1m',
      rate: profile.rushRate,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 30,
      maxVUs: 150,
    },
  };
}

export const thresholds = { 'http_req_duration{op:badge_rush}': ['p(95)<300'] };
