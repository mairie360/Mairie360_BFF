import http from 'k6/http';
import { check } from 'k6';

// ---------------------------------------------------------------------------
// Dashboard module of the k6 load test: the two operations of /dashboard, composed by /load-test.js (which owns the
// coverage gate, the scenarios and the thresholds), plus the bootstrap rush.
//
// Both run as the agents the project module seeds (init-perf.sql, perf/project.js): every one of them sees at least
// two projects of its own, so the aggregation reads real rows.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the rush builds its URL with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// EdDSA tokens signed by performance_test.sh with this run's key, like Core signs them: k6 cannot sign Ed25519 and
// nothing is signed with a committed key. The file maps every seeded agent's id to its token.
const TOKENS = JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json'));

// Rows of the project volume of init-perf.sql: agents 100001..102000 (`User`, first name `Agent`); project 1000 + p
// (p = 0..4999) is owned by agent 100001 + p % 2000 and has the next 5 agents as members, so every agent sees at
// least 2 projects of its own (and up to 6 are read by the dashboard).
const AGENTS = { first: 100001, count: 2000 };
const MIN_PROJECTS = 2;

// Token of seeded caller `id`, signed by performance_test.sh (fails the run on an unknown id).
function jwtOf(id) {
  const token = TOKENS[String(id)];
  if (!token) throw new Error(`no token signed for user ${id}: see performance_test.sh`);
  return token;
}

const agentHeaders = {};
/** `Authorization` header of a random seeded agent (one token per VU and agent). */
function randomAgent() {
  const id = AGENTS.first + Math.floor(Math.random() * AGENTS.count);
  if (!agentHeaders[id]) agentHeaders[id] = { Authorization: `Bearer ${jwtOf(id)}` };
  return agentHeaders[id];
}

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

// The dashboard of a seeded agent: its own first name, its projects, every source it needs available.
function isAgentDashboard(response) {
  const body = json(response);
  return response.status === 200
    && body !== null
    && body.userFirstName === 'Agent'
    && Array.isArray(body.projects)
    && body.projects.length >= MIN_PROJECTS
    && body.metrics.totalProjects >= MIN_PROJECTS
    && typeof body.metrics.eventsThisMonth === 'number'
    && body.sources.projects === 'available'
    && body.sources.tasks === 'available'
    && body.sources.calendar === 'available';
}

export const handlers = {
  'GET /dashboard/bootstrap': ({ request }) =>
    check(request({ headers: randomAgent() }), {
      'bootstrap 200': (r) => r.status === 200,
      'bootstrap is the agent dashboard': isAgentDashboard,
    }),
  // The welcome tour is marked done (idempotent: the seeded agents may already be done).
  'PUT /dashboard/onboarding': ({ request }) =>
    check(request({ headers: randomAgent() }), { 'onboarding 204': (r) => r.status === 204 }),
};

export function bootstrapRush() {
  check(http.get(coverage.url('GET /dashboard/bootstrap'), { headers: randomAgent(), tags: { op: 'bootstrap_rush' } }), {
    'rush bootstrap is the agent dashboard': isAgentDashboard,
  });
}
