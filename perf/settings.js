import http from 'k6/http';
import crypto from 'k6/crypto';
import encoding from 'k6/encoding';
import { check } from 'k6';
import { jwtOf } from '/perf/tokens.js';

// The smallest WebP Core accepts: `RIFF`, a size, `WEBP`, then a payload.
const WEBP_PHOTO = new Uint8Array([82, 73, 70, 70, 0, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 32, 107, 54]);

// ---------------------------------------------------------------------------
// Settings module of the k6 load test: one handler per operation of /settings, composed by /load-test.js (which owns
// the coverage gate, the scenarios and the thresholds), plus the settings bootstrap rush.
//
// Every handler names its caller: the reads run as the first 9 980 agents of init-perf.sql, the writes as the last ten
// (one per crud VU), whose password the seed sets so that they can open a session at Core and turn their second
// factor off again. The ten before them are only for the password change, which cannot be undone.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the handlers build their URLs with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// The tokens of the seeded callers come from /perf/tokens.js (one shared copy for the whole run).
const AGENTS = { first: 500001, readers: 9980, changers: 10, writers: 10 };

const tokens = {};
function agent(id) {
  if (!tokens[id]) tokens[id] = { Authorization: `Bearer ${jwtOf(id)}` };
  return { id, headers: tokens[id] };
}
const randomReader = () => agent(AGENTS.first + Math.floor(Math.random() * AGENTS.readers));
// The agent the current crud VU writes as.
const writer = () => agent(AGENTS.first + AGENTS.readers + AGENTS.changers + ((__VU - 1) % AGENTS.writers));
// The agent whose password the current crud VU changes.
const passwordChanger = () => agent(AGENTS.first + AGENTS.readers + ((__VU - 1) % AGENTS.changers));

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

/** The bootstrap of `who`: its own profile, its active session, every section available. */
function checkBootstrap(response, who, prefix) {
  return check(response, {
    [`${prefix} 200`]: (r) => r.status === 200,
    [`${prefix} is the agent with its session`]: (r) => {
      const body = json(r) || {};
      return r.status === 200 && body.profile?.email === `perf.agent.${who.id}@mairie360.fr`
        && Array.isArray(body.sessions) && body.sessions.length >= 1
        && Object.values(body.sources || {}).every((source) => source === 'available');
    },
  });
}

// A preference section: Core answers the stored section, which must hold the value sent.
function preferenceHandler(section, body) {
  const [field, value] = Object.entries(body)[0];
  return ({ request }) => check(request({ body, headers: writer().headers }), {
    [`${section} 200`]: (r) => r.status === 200,
    [`${section} stored`]: (r) => r.status === 200 && (json(r) || {})[field] === value,
  });
}

// MAIR-805: second factor. RFC 6238 code of `secret` (base32) at `step`, as an authenticator application computes it.
const BASE32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
function totp(secret, step) {
  let bits = '';
  for (const ch of secret) bits += BASE32.indexOf(ch).toString(2).padStart(5, '0');
  const key = new Uint8Array(Math.floor(bits.length / 8));
  for (let i = 0; i < key.length; i += 1) key[i] = parseInt(bits.slice(i * 8, i * 8 + 8), 2);
  const counter = new Uint8Array(8);
  for (let i = 7, n = step; i >= 0; i -= 1, n = Math.floor(n / 256)) counter[i] = n % 256;
  const mac = new Uint8Array(crypto.hmac('sha1', key.buffer, counter.buffer, 'binary'));
  const o = mac[19] & 0x0f;
  const n = (((mac[o] & 0x7f) << 24) | (mac[o + 1] << 16) | (mac[o + 2] << 8) | mac[o + 3]) % 1000000;
  return String(n).padStart(6, '0');
}
const currentStep = () => Math.floor(Date.now() / 30000);

// The seeded agents' password (init-perf.sql): turning the factor off asks for it.
const AGENT_PASSWORD = 'PerfAgent!2fa-0001';
// What the password of this VU's `passwordChanger` is by now (k6 keeps module variables per VU).
let currentPassword = AGENT_PASSWORD;

/** A request that is not the operation under test (set-up and clean-up): untagged, it must succeed. */
function fixture(operation, who, body) {
  const response = http.post(coverage.url(operation), body === undefined ? null : JSON.stringify(body), {
    headers: { ...who.headers, 'Content-Type': 'application/json' },
  });
  if (response.status >= 300) throw new Error(`${operation} fixture answered ${response.status}`);
  return response;
}

/** Turns the second factor of `who` on: its secret and ten backup codes, the agent being unprotected before. */
function enrol(who) {
  const secret = fixture('POST /settings/2fa/setup', who).json('secret');
  const codes = fixture('POST /settings/2fa/confirm', who, { code: totp(secret, currentStep()) }).json('backup_codes');
  return { secret, codes };
}

/** Back to the seed: no factor, so every iteration (and every handler) starts from the same agent. */
function unenrol(who, code) {
  fixture('POST /settings/2fa/disable', who, { password: AGENT_PASSWORD, code });
}

// MAIR-823: a fresh session of `who` opened at Core with its password (the tokens of performance_test.sh carry no
// session id). Its id is the `sid` of the JWT Core answers.
const AUTH_URL = __ENV.AUTH_URL || 'http://auth:3000';
function openCoreSession(who) {
  const response = http.post(`${AUTH_URL}/api/v1/auth/login`, JSON.stringify({
    email: `perf.agent.${who.id}@mairie360.fr`, password: AGENT_PASSWORD, device_info: 'k6',
  }), { headers: { 'Content-Type': 'application/json' } });
  if (response.status !== 200) throw new Error(`Core login fixture answered ${response.status}`);
  const jwt = response.headers.Authorization.replace(/^Bearer /, '');
  return JSON.parse(encoding.b64decode(jwt.split('.')[1], 'rawurl', 's')).sid;
}

export const handlers = {
  // --- Settings ---
  'GET /settings/bootstrap': ({ request }) => {
    const who = randomReader();
    checkBootstrap(request({ headers: who.headers }), who, 'bootstrap');
  },
  // Core API (MAIR-480) parses the national number with its country and answers it in E.164; `null`
  // clears it again, so every iteration starts from the seed.
  'PATCH /settings/profile': ({ request }) => {
    const who = writer();
    check(request({ body: { phone: '06 12 34 56 78', phone_country: 'FR' }, headers: who.headers }), {
      'patch profile 200': (r) => r.status === 200,
      'patch profile stored in E.164': (r) =>
        r.status === 200 && (json(r) || {}).phone === '+33612345678' && (json(r) || {}).phone_country === 'FR',
    });
    check(request({ body: { phone: null }, headers: who.headers }), {
      'clear phone 200': (r) => r.status === 200 && (json(r) || {}).phone == null,
    });
  },
  // The profile photo: a WebP (RIFF/WEBP signature) of a few bytes, set, read back, then removed.
  'PUT /settings/profile/photo': ({ request }) => {
    check(request({ body: WEBP_PHOTO.buffer, headers: { ...writer().headers, 'Content-Type': 'image/webp' } }), {
      'set photo 204': (r) => r.status === 204,
    });
  },
  'GET /settings/profile/photo': ({ request }) =>
    // The writer has no photo before its first upload and between a DELETE and the next PUT.
    check(request({ headers: writer().headers, params: { responseCallback: http.expectedStatuses(200, 404) } }), {
      'photo 200 or none': (r) => r.status === 200 || r.status === 404,
      'photo is a WebP': (r) => r.status !== 200 || String(r.headers['Content-Type']).startsWith('image/webp'),
    }),
  'DELETE /settings/profile/photo': ({ request }) =>
    check(request({ headers: writer().headers }), { 'remove photo 204': (r) => r.status === 204 }),
  'PATCH /settings/notifications': preferenceHandler('notifications', { system_updates: true }),
  'PATCH /settings/appearance': preferenceHandler('appearance', { font_family: 'atkinson' }),
  'PATCH /settings/general': preferenceHandler('general', { autosave: true }),

  // --- Sessions and password (MAIR-823): the writer opens a session at Core first, then ends it here ---
  'DELETE /settings/sessions/{id}': ({ request }) => {
    const who = writer();
    const sid = openCoreSession(who);
    check(request({ path: { id: sid }, headers: who.headers }), {
      'end session 200': (r) => r.status === 200,
      'ended session left the active ones': (r) =>
        r.status === 200 && !(json(r)?.sessions || []).some((s) => s.id === sid),
    });
  },
  'POST /settings/sessions/revoke-others': ({ request }) => {
    const who = writer();
    openCoreSession(who);
    check(request({ headers: who.headers }), {
      'revoke others 200': (r) => r.status === 200 && (json(r)?.revoked || 0) >= 1 && (json(r)?.sessions || []).length === 0,
    });
  },
  // Never set back: the API refuses the five previous passwords (MAIR-1418). Its own agents keep the writers on the
  // seeded password, which the second-factor and session handlers need.
  'POST /settings/password': ({ request }) => {
    const who = passwordChanger();
    const next = `${AGENT_PASSWORD}-k6-${__ITER}-${Date.now()}`;
    const response = request({ body: { current_password: currentPassword, new_password: next }, headers: who.headers });
    check(response, { 'change password 204': (r) => r.status === 204 });
    if (response.status === 204) currentPassword = next;
  },

  // --- Second factor (MAIR-805): the writer ends every handler unprotected again ---
  'GET /settings/2fa': ({ request }) =>
    check(request({ headers: randomReader().headers }), {
      '2fa status 200': (r) => r.status === 200 && json(r)?.enabled === false && json(r)?.backup_codes_remaining === 0,
    }),
  'POST /settings/2fa/setup': ({ request }) =>
    check(request({ headers: writer().headers }), {
      '2fa setup 200': (r) => r.status === 200 && !!json(r)?.secret && `${json(r)?.otpauth_uri}`.startsWith('otpauth://'),
    }),
  'POST /settings/2fa/confirm': ({ request }) => {
    const who = writer();
    const secret = fixture('POST /settings/2fa/setup', who).json('secret');
    const response = request({ body: { code: totp(secret, currentStep()) }, headers: who.headers });
    check(response, {
      '2fa confirm 200': (r) => r.status === 200 && json(r)?.backup_codes?.length === 10,
    });
    if (response.status === 200) unenrol(who, response.json('backup_codes')[0]);
  },
  'POST /settings/2fa/backup-codes': ({ request }) => {
    const who = writer();
    const { codes } = enrol(who);
    const response = request({ body: { code: codes[0] }, headers: who.headers });
    check(response, {
      '2fa backup codes 200': (r) => r.status === 200 && json(r)?.backup_codes?.length === 10,
    });
    unenrol(who, response.status === 200 ? response.json('backup_codes')[0] : codes[1]);
  },
  'POST /settings/2fa/disable': ({ request }) => {
    const who = writer();
    const { codes } = enrol(who);
    check(request({ body: { password: AGENT_PASSWORD, code: codes[0] }, headers: who.headers }), {
      '2fa disable 204': (r) => r.status === 204,
    });
  },

  // --- Passkeys (MAIR-810) ---
  // Nothing here can sign a WebAuthn answer, and passkeys are refused by default (the policy of the
  // instance): the list and the delete of an unknown id are answered as they are, the other routes
  // answer the policy's 403 before they look at the body. The successful registration is Core's
  // (tests/endpoints/passkeys.rs) and the jest mocks'.
  'GET /settings/passkeys': ({ request }) =>
    check(request({ headers: randomReader().headers }), {
      'passkeys 200': (r) => r.status === 200 && Array.isArray(json(r)) && json(r).length === 0,
    }),
  'POST /settings/passkeys/options': ({ request }) =>
    check(request({ body: { current_password: 'not-checked-before-the-policy' }, headers: writer().headers, params: { responseCallback: http.expectedStatuses(403) } }), {
      'passkey options refused by the policy 403': (r) => r.status === 403,
    }),
  'POST /settings/passkeys': ({ request }) =>
    check(
      request({
        body: { label: 'k6', credential: { id: 'AAAA', rawId: 'AAAA', type: 'public-key', response: { attestationObject: 'AAAA', clientDataJSON: 'AAAA' } } },
        headers: writer().headers,
        params: { responseCallback: http.expectedStatuses(403) },
      }),
      { 'passkey registration refused by the policy 403': (r) => r.status === 403 },
    ),
  'DELETE /settings/passkeys/{id}': ({ request }) =>
    check(request({ path: { id: 999999999 }, headers: writer().headers, params: { responseCallback: http.expectedStatuses(404) } }), {
      'unknown passkey 404': (r) => r.status === 404,
    }),
};

export function settingsBootstrapRush() {
  const who = randomReader();
  checkBootstrap(
    http.get(coverage.url('GET /settings/bootstrap'), { headers: who.headers, tags: { op: 'settings_bootstrap_rush' } }),
    who,
    'rush bootstrap',
  );
}

/** Scenarios this module adds to `reads` and `crud` when it is the one under test (K6_MODULE=settings). */
export function scenarios(profile) {
  return {
    settings_bootstrap_rush: {
      executor: 'constant-arrival-rate',
      exec: 'settingsBootstrapRush',
      startTime: '1m', // once the reads are at their peak
      rate: profile.rushRate,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 30,
      maxVUs: 200,
    },
  };
}

export const thresholds = { 'http_req_duration{op:settings_bootstrap_rush}': ['p(95)<400'] };
