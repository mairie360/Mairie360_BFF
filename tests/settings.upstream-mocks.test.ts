import path from 'node:path';
import { readFileSync } from 'node:fs';
import request from 'supertest';
import app from '../src/app';
import { ContractMockServer, unreachableUrl, type MockReply } from './support/contract-mock-server';
import {
  PREFERENCE_SECTIONS, SESSION_42, SESSION_ANNE, bearer, coreApiUrls, meResponse, notificationSettings, patchMe, preferences, profileOf, session, sessionsResult,
} from './support/settings-core-fixtures';
import { captureLogs } from './support/logs';
import { eddsaToken } from './support/session-keys';
import { OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract } from './support/orval-contract';

// The whole application is tested with the real client against a real HTTP server simulating Core API. Its contract
// is rebuilt from the installed @mairie360/mairie360-api-openapi package (version pinned in package.json): the mock
// refuses routes, parameters and bodies absent from the contract and validates its success answers. Errors are not
// typed by orval: every simulated error answer is marked `outOfContract`. Every BFF answer is validated against
// contracts/openapi.json. Simulated bodies are typed by the generated models and the expected paths come from the
// URL helpers of the generated client.

const coreApi = new ContractMockServer('CORE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
// Core API contract templates (mock keys); the concrete expected paths come from coreApiUrls.
const CORE = {
  me: '/api/v1/user/me/',
  sessions: '/api/v1/sessions/',
  history: '/api/v1/sessions/history',
  preferences: '/api/v1/user/me/preferences/',
  notifications: '/api/v1/user/me/notifications/',
  health: '/health',
} as const;
// What the bootstrap answers for the default preference mocks (beforeEach).
const STORED = {
  appearance: { theme: 'dark', font_family: 'Marianne', font_size: 16, density: 'compact' },
  general: { language: 'fr', timezone: 'Europe/Paris', date_format: 'DD/MM/YYYY', home_page: '/dashboard', auto_open_notifications: false, autosave: null },
  notifications: { email: true, push: false, desktop: true, messages: true, projects: true, calendar: false, system_updates: null, login_alerts: null },
} as const;
// MAIR-823: the session of the request (none in the default tokens) and the empty history of the default mock.
const BOOT = { current_session_id: null, session_history: [] } as const;
const ALL_AVAILABLE = { sessions: 'available', session_history: 'available', preferences: 'available', notifications: 'available' } as const;
/** Calls received by Core API, as `METHOD path` (path as built by the generated client). */
const upstreamSequence = () => coreApi.requests.map((call) => `${call.method} ${call.url.pathname}`);
const called = (method: string, url: string) => `${method} ${url}`;
const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));

beforeAll(async () => { await coreApi.start(); });
afterAll(async () => { await coreApi.stop(); });
beforeEach(() => {
  coreApi.reset();
  // The bootstrap reads them on every call, alongside the profile (MAIR-525): tests about them override these replies.
  coreApi
    .on('get', CORE.sessions, { body: sessionsResult([]) })
    .on('get', CORE.history, { body: sessionsResult([]) })
    .on('get', CORE.preferences, { body: preferences() })
    .on('get', CORE.notifications, { body: notificationSettings() });
  // baseUrl() reads CORE_API_URL and CORE_API_PORT again on every request: no module reload.
  const url = new URL(coreApi.url);
  process.env.CORE_API_URL = url.hostname;
  process.env.CORE_API_PORT = url.port;
});
afterEach(() => {
  expect(coreApi.violations).toEqual([]);
});

function expectBffContract(method: string, pathname: string, response: request.Response) {
  const match = bffContract.match(method, pathname);
  expect(match?.template).toBeDefined();
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema && response.type === 'application/json') expect(bffContract.validate(schema, response.body)).toEqual([]);
}

/** Core API error: not typed by orval, so out of contract. Core answers plain text (actix ResponseError). */
const coreError = (status: number, raw = 'An error occurred while accessing the database.'): MockReply =>
  ({ status, raw, contentType: 'text/plain; charset=utf-8', outOfContract: true });

const without = <T extends object>(value: T, key: keyof T) => Object.fromEntries(Object.entries(value).filter(([name]) => name !== key));

const withSession = (call: request.Test, token?: string) => call.set('Authorization', bearer(token));

async function withUnreachableCore() {
  const url = new URL(await unreachableUrl());
  process.env.CORE_API_URL = url.hostname;
  process.env.CORE_API_PORT = url.port;
}

const BFF_ROUTES = [
  { method: 'get', path: '/settings/bootstrap', body: undefined },
  { method: 'patch', path: '/settings/profile', body: { first_name: 'Anne' } },
] as const;

function call(route: (typeof BFF_ROUTES)[number], authorization?: string) {
  let test = route.method === 'get' ? request(app).get(route.path) : request(app).patch(route.path).send(route.body);
  if (authorization) test = test.set('Authorization', authorization);
  return test;
}

describe('BFF Settings with a contract-driven Core API mock', () => {
  describe('session guard on every /settings route', () => {
    test.each(BFF_ROUTES.flatMap((route) => [
      { ...route, label: 'no Authorization header', authorization: undefined },
      { ...route, label: 'a non-Bearer scheme', authorization: 'Basic YW5uZTpzZWNyZXQ=' },
      { ...route, label: 'an empty Bearer token', authorization: 'Bearer ' },
    ]))('$method $path answers 401 without calling Core for $label', async (route) => {
      const response = await call(route, route.authorization);

      expect(response.status).toBe(401);
      expectBffContract(route.method, route.path, response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Invalid session.', details: [] } });
      expect(response.headers['cache-control']).toBe('no-store');
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each(BFF_ROUTES.flatMap((route) => [
      { ...route, label: 'an accessToken cookie', header: ['Cookie', `accessToken=${SESSION_ANNE}`] as const },
      { ...route, label: 'a session cookie', header: ['Cookie', `session=${SESSION_ANNE}`] as const },
      { ...route, label: 'an x-session-token header', header: ['x-session-token', SESSION_ANNE] as const },
    ]))('$method $path ignores $label and answers 401 without calling Core', async (route) => {
      const response = await call(route).set(route.header[0], route.header[1]);

      expect(response.status).toBe(401);
      expectBffContract(route.method, route.path, response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Invalid session.', details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test('forwards the token normalised to `Bearer <token>`', async () => {
      coreApi
        .on('get', CORE.me, { body: meResponse() })
        .on('get', CORE.sessions, { body: sessionsResult([]) });

      const response = await request(app).get('/settings/bootstrap').set('Authorization', `bearer \t${SESSION_42}`);

      expect(response.status).toBe(200);
      expect(coreApi.requests.map((upstream) => upstream.headers.authorization)).toEqual(Array(5).fill(bearer(SESSION_42)));
    });

    test.each(BFF_ROUTES)('$method $path answers 503 when Core API is not configured', async (route) => {
      delete process.env.CORE_API_URL;

      const response = await call(route, bearer());

      expect(response.status).toBe(503);
      expectBffContract(route.method, route.path, response);
      expect(response.body).toEqual({ error: { code: 'SERVICE_UNAVAILABLE', message: 'The CORE_API service is not configured.', details: [] } });
    });

    test.each(BFF_ROUTES)('$method $path answers 502 when Core API is unreachable', async (route) => {
      await withUnreachableCore();

      const response = await call(route, bearer());

      expect(response.status).toBe(502);
      expectBffContract(route.method, route.path, response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CORE_API service is unavailable.', details: [] } });
    });
  });

  describe('GET /settings/bootstrap', () => {
    test('aggregates GET /api/v1/user/me/ and GET /api/v1/sessions/ with the caller session', async () => {
      const me = meResponse();
      const sessions = [session('s-1'), session('s-2', { revoked_at: '2026-09-16T08:00:00Z' })];
      coreApi
        .on('get', CORE.me, { body: me })
        .on('get', CORE.sessions, { body: sessionsResult(sessions) });

      const response = await withSession(request(app).get('/settings/bootstrap'), SESSION_42);

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.headers['cache-control']).toBe('no-store');
      // Core's groups, role and status do not leave the BFF.
      expect(response.body).toEqual({ profile: profileOf(me), sessions, ...BOOT, ...STORED, sources: ALL_AVAILABLE });
      expect(upstreamSequence().sort()).toEqual([
        called('GET', coreApiUrls.getGetMeUrl()),
        called('GET', coreApiUrls.getGetActiveSessionsUrl()),
        called('GET', coreApiUrls.getHistoryUrl()),
        called('GET', coreApiUrls.getGetMyNotificationSettingsUrl()),
        called('GET', coreApiUrls.getGetMyPreferencesUrl()),
      ].sort());
      for (const upstream of coreApi.requests) {
        expect(upstream.headers.authorization).toBe(bearer(SESSION_42));
        expect(upstream.headers.accept).toBe('application/json');
        expect(upstream.undeclaredQuery).toEqual([]);
        expect(upstream.body).toBeUndefined();
      }
    });

    test('MAIR-525: sends the five Core reads together, not the profile first', async () => {
      const slow = { delayMs: 50 };
      coreApi
        .on('get', CORE.me, { body: meResponse(), ...slow })
        .on('get', CORE.sessions, { body: sessionsResult([]), ...slow })
        .on('get', CORE.history, { body: sessionsResult([]), ...slow })
        .on('get', CORE.preferences, { body: preferences(), ...slow })
        .on('get', CORE.notifications, { body: notificationSettings(), ...slow });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expect(coreApi.requests).toHaveLength(5);
      expect(coreApi.maxInFlight).toBe(5);
    });

    test('MAIR-525: a failed profile is still the answer when the other reads ran alongside it', async () => {
      coreApi.on('get', CORE.me, coreError(500)).on('get', CORE.sessions, { body: sessionsResult([]) });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(502);
      expectBffContract('get', '/settings/bootstrap', response);
    });

    test('strips internal session fields sent by Core', async () => {
      coreApi
        .on('get', CORE.me, { body: meResponse() })
        .on('get', CORE.sessions, { body: { sessions: [{ ...session('s-1'), token_hash: 'hash-interne', user_id: 2 }] } });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body.sessions).toEqual([session('s-1')]);
    });

    test('keeps a null phone and accepts a profile without phone', async () => {
      const me = meResponse({ phone: null, phone_country: null, groups: [] });
      coreApi.on('get', CORE.me, { body: me }).on('get', CORE.sessions, { body: sessionsResult([]) });

      const nullPhone = await withSession(request(app).get('/settings/bootstrap'));
      expect(nullPhone.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', nullPhone);
      expect(nullPhone.body.profile).toEqual({ ...profileOf(me), phone: null });

      coreApi.on('get', CORE.me, { body: without(without(me, 'phone'), 'phone_country') });
      const missingPhone = await withSession(request(app).get('/settings/bootstrap'));
      expect(missingPhone.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', missingPhone);
      expect(missingPhone.body).toEqual({
        profile: { first_name: me.first_name, last_name: me.last_name, email: me.email, has_photo: false }, sessions: [], ...BOOT, ...STORED, sources: ALL_AVAILABLE,
      });
    });

    test.each<[string, MockReply]>([
      ['a Core 500', coreError(500)],
      ['a Core 401', coreError(401, '')],
      ['a body that is not { sessions }', { body: { roles: [] }, outOfContract: true }],
      ['a session missing required fields', { body: { sessions: [{ id: 's-1' }] }, outOfContract: true }],
      ['invalid JSON', { raw: '{"sessions": [', outOfContract: true }],
      ['a dropped connection', { dropConnection: true }],
    ])('still returns the profile with sessions marked unavailable on %s', async (_label, reply) => {
      const me = meResponse();
      coreApi.on('get', CORE.me, { body: me }).on('get', CORE.sessions, reply);

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({ profile: profileOf(me), sessions: [], ...BOOT, ...STORED, sources: { ...ALL_AVAILABLE, sessions: 'unavailable' } });
    });

    test.each<[string, MockReply]>([
      ['a Core 500', coreError(500)],
      ['a Core 401', coreError(401, '')],
      ['an unknown theme', { body: { theme: 'neon' }, outOfContract: true }],
      ['invalid JSON', { raw: '{"theme": ', outOfContract: true }],
      ['a dropped connection', { dropConnection: true }],
    ])('marks the preferences unavailable on %s and keeps the rest', async (_label, reply) => {
      const me = meResponse();
      coreApi.on('get', CORE.me, { body: me }).on('get', CORE.sessions, { body: sessionsResult([]) }).on('get', CORE.preferences, reply);

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({
        profile: profileOf(me), sessions: [], ...BOOT, appearance: null, general: null, notifications: STORED.notifications,
        sources: { ...ALL_AVAILABLE, preferences: 'unavailable' },
      });
    });

    test.each<[string, MockReply]>([
      ['a Core 500', coreError(500)],
      ['a non-boolean setting', { body: { email: 'yes' }, outOfContract: true }],
      ['a dropped connection', { dropConnection: true }],
    ])('marks the notification settings unavailable on %s and keeps the rest', async (_label, reply) => {
      const me = meResponse();
      coreApi.on('get', CORE.me, { body: me }).on('get', CORE.sessions, { body: sessionsResult([]) }).on('get', CORE.notifications, reply);

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({
        profile: profileOf(me), sessions: [], ...BOOT, appearance: STORED.appearance, general: STORED.general, notifications: null,
        sources: { ...ALL_AVAILABLE, notifications: 'unavailable' },
      });
    });

    test('answers null for the preferences a user never saved (application defaults)', async () => {
      coreApi
        .on('get', CORE.me, { body: meResponse() })
        .on('get', CORE.sessions, { body: sessionsResult([]) })
        .on('get', CORE.preferences, { body: { theme: null, font_size: 14 } })
        .on('get', CORE.notifications, { body: {} });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body.appearance).toEqual({ theme: null, font_family: null, font_size: 14, density: null });
      expect(response.body.general).toEqual({ language: null, timezone: null, date_format: null, home_page: null, auto_open_notifications: null, autosave: null });
      expect(response.body.notifications).toEqual({ email: null, push: null, desktop: null, messages: null, projects: null, calendar: null, system_updates: null, login_alerts: null });
    });

    // A well-signed token Core refuses (revoked session): the BFF cannot know it, Core's 401 is kept.
    test('preserves a Core 401 on the profile', async () => {
      coreApi.on('get', CORE.me, coreError(401, ''));

      const response = await withSession(request(app).get('/settings/bootstrap'), SESSION_42);

      expect(response.status).toBe(401);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Authentication required', details: [] } });
    });

    // MAIR-290: the cause of an upstream 502 is the axios error, which holds the caller's Bearer token and the
    // request and response bodies. Whatever the BFF writes (JSON log lines on stdout, stderr, console) about the
    // failure describes it by its type and status, never by these values.
    test('MAIR-290 logs an upstream failure without the token, the profile values or the upstream body', async () => {
      const stdout = captureLogs();
      const stderr: string[] = [];
      jest.spyOn(process.stderr, 'write').mockImplementation(((chunk: string | Uint8Array) => {
        stderr.push(String(chunk));
        return true;
      }) as typeof process.stderr.write);
      for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) {
        jest.spyOn(console, level).mockImplementation((...args: unknown[]) => {
          stderr.push(args.map((arg) => (arg instanceof Error ? `${arg.stack} ${JSON.stringify(arg)}` : typeof arg === 'string' ? arg : JSON.stringify(arg))).join(' '));
        });
      }
      const patch = patchMe({ first_name: 'Jeanne', last_name: 'Marker-290', phone: '0612345678' });
      coreApi
        .on('get', CORE.me, { body: meResponse() })
        .on('patch', CORE.me, coreError(500, 'Update failed for jeanne.marker290@example.org'));

      const response = await withSession(request(app).patch('/settings/profile').send(patch), SESSION_42);

      expect(response.status).toBe(502);
      expectBffContract('patch', '/settings/profile', response);
      const written = [...stdout.map((line) => JSON.stringify(line)), ...stderr].join('\n');
      expect(written).toContain('502');
      for (const value of [SESSION_42, 'Marker-290', '0612345678', 'jeanne.marker290@example.org']) {
        expect(written).not.toContain(value);
      }
    });

    test.each([403, 404, 409])('turns an undeclared Core %i on the profile into a 502', async (status) => {
      coreApi.on('get', CORE.me, coreError(status, 'Forbidden'));

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(502);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });

    test('mair_562 a persistent Core 429 on the profile is answered 429 with Retry-After, not 502', async () => {
      coreApi.on('get', CORE.me, { ...coreError(429, 'Too many requests'), headers: { 'Retry-After': '30' } });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('30');
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body.error.code).toBe('TOO_MANY_REQUESTS');
    });

    test('mair_562 every route answering 502 also declares the upstream 429 relayed by bffs-lib', () => {
      const document = JSON.parse(readFileSync(path.join(__dirname, '..', 'contracts', 'openapi.json'), 'utf8')) as {
        paths: Record<string, Record<string, { responses?: Record<string, unknown> }>>;
      };
      const undeclared = Object.entries(document.paths)
        .filter(([route]) => route !== '/check_apis')
        .flatMap(([route, operations]) => Object.entries(operations).map(([method, operation]) => ({ route, method, responses: operation.responses ?? {} })))
        .filter(({ responses }) => '502' in responses && !('429' in responses))
        .map(({ method, route }) => `${method.toUpperCase()} ${route}`);

      expect(undeclared).toEqual([]);
    });

    test.each<[string, MockReply, string]>([
      ['a Core 500', coreError(500), 'Upstream service error'],
      ['a Core 503', coreError(503, 'Service Unavailable'), 'Upstream service error'],
      ['invalid JSON', { raw: '<html>proxy</html>', contentType: 'text/html', outOfContract: true }, 'The CORE_API answer is invalid.'],
      ['a dropped connection', { dropConnection: true }, 'The CORE_API service is unavailable.'],
    ])('maps %s on the profile to 502 without leaking the upstream body', async (_label, reply, message) => {
      coreApi.on('get', CORE.me, reply);

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(502);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message, details: [] } });
      expect(JSON.stringify(response.body)).not.toMatch(/database|proxy/);
    });

    test.each<[string, MockReply, number]>([
      ['a Core 503', coreError(503, 'Service Unavailable'), 2],
      ['a dropped connection', { dropConnection: true }, 2],
      ['a Core 500', coreError(500), 1],
      ['a Core 401', coreError(401, ''), 1],
    ])('retries the idempotent profile read only on a transient failure (%s)', async (_label, reply, attempts) => {
      coreApi.on('get', CORE.me, reply);

      await withSession(request(app).get('/settings/bootstrap'));

      expect(coreApi.calls(CORE.me, 'get')).toHaveLength(attempts);
    });

    test('answers 502 instead of a partial profile when Core omits a required field', async () => {
      coreApi.on('get', CORE.me, { body: without(meResponse(), 'email'), outOfContract: true });

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(502);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CORE_API answer is invalid.', details: [] } });
    });
  });

  describe('PATCH /settings/profile', () => {
    test.each([
      ['200 without body, as Core API does', { status: 200 }],
      ['204', { status: 204 }],
    ] as const)('sends the patch to PATCH /api/v1/user/me/, accepts a %s and returns the re-read profile', async (_label, patchReply) => {
      const patch = patchMe({ first_name: 'Anne Marie', last_name: 'Le Gall', email: 'anne.marie@mairie.test', current_password: 'Anne-Password-1', phone: '0987654321' });
      // The re-read profile wins, even when it differs from what was sent (normalised by Core).
      const persisted = meResponse({ first_name: 'Anne Marie', last_name: 'LE GALL', email: 'anne.marie@mairie.test', phone: '0987654321' });
      // The e-mail is compared with the current one first (GET), then the profile is re-read after the PATCH.
      let reads = 0;
      coreApi
        .on('patch', CORE.me, patchReply)
        .on('get', CORE.me, () => ({ body: reads++ === 0 ? meResponse() : persisted }));

      const response = await withSession(request(app).patch('/settings/profile').send(patch), SESSION_42);

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(response.body).toEqual(profileOf(persisted));
      expect(upstreamSequence()).toEqual([
        called('GET', coreApiUrls.getGetMeUrl()), called('PATCH', coreApiUrls.getPatchMeUrl()), called('GET', coreApiUrls.getGetMeUrl()),
      ]);
      const [, sent, reread] = coreApi.requests;
      expect(sent.body).toEqual(patch);
      expect(sent.headers['content-type']).toBe('application/json');
      expect(sent.headers.authorization).toBe(bearer(SESSION_42));
      expect(reread.headers.authorization).toBe(bearer(SESSION_42));
      expect(reread.body).toBeUndefined();
    });

    test.each([
      ['a single field', patchMe({ last_name: 'Le Gall-Martin' }), meResponse({ last_name: 'Le Gall-Martin' })],
      ['a phone removal', patchMe({ phone: null }), meResponse({ phone: null })],
    ])('forwards only %s', async (_label, patch, persisted) => {
      coreApi.on('patch', CORE.me, { status: 200 }).on('get', CORE.me, { body: persisted });

      const response = await withSession(request(app).patch('/settings/profile').send(patch));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(coreApi.calls(CORE.me, 'patch')[0].body).toEqual(patch);
    });

    test('does not forward an unchanged e-mail and needs no current password for it', async () => {
      const current = meResponse();
      const persisted = meResponse({ first_name: 'Annie' });
      let reads = 0;
      coreApi
        .on('patch', CORE.me, { status: 200 })
        .on('get', CORE.me, () => ({ body: reads++ === 0 ? current : persisted }));
      // The form sends the whole profile, with the current e-mail typed differently.
      const form = { first_name: 'Annie', last_name: current.last_name, email: `  ${current.email.toUpperCase()} `, phone: current.phone };

      const response = await withSession(request(app).patch('/settings/profile').send(form));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual(profileOf(persisted));
      expect(coreApi.calls(CORE.me, 'patch')[0].body).toEqual({ first_name: 'Annie', last_name: current.last_name, phone: current.phone });
    });

    test('answers the current profile without PATCH when only an unchanged e-mail is sent', async () => {
      const current = meResponse();
      coreApi.on('get', CORE.me, { body: current });

      const response = await withSession(request(app).patch('/settings/profile').send({ email: current.email, current_password: 'Anne-Password-1' }));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual(profileOf(current));
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl())]);
    });

    test('rejects a changed e-mail without the current password with 400 and does not call PATCH', async () => {
      coreApi.on('get', CORE.me, { body: meResponse() });

      const response = await withSession(request(app).patch('/settings/profile').send({ first_name: 'Anne', email: 'anne.new@mairie.test' }));

      expect(response.status).toBe(400);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Validation failed', details: [
        { path: 'body.current_password', message: 'Required when email is changed' },
      ] } });
      expect(coreApi.calls(CORE.me, 'patch')).toHaveLength(0);
    });

    test('forwards a changed e-mail with the current password', async () => {
      const persisted = meResponse({ email: 'anne.new@mairie.test' });
      let reads = 0;
      coreApi
        .on('patch', CORE.me, { status: 200 })
        .on('get', CORE.me, () => ({ body: reads++ === 0 ? meResponse() : persisted }));

      const response = await withSession(request(app).patch('/settings/profile').send({ email: 'anne.new@mairie.test', current_password: 'Anne-Password-1' }));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual(profileOf(persisted));
      expect(coreApi.calls(CORE.me, 'patch')[0].body).toEqual({ email: 'anne.new@mairie.test', current_password: 'Anne-Password-1' });
    });

    // MAIR-696: Core only applies a new e-mail once its link is opened; until then the profile carries the
    // address waiting for confirmation and keeps the current one.
    test('MAIR-696 a changed e-mail is answered as pending, the current address is kept', async () => {
      const waiting = meResponse({ pending_email: 'anne.new@mairie.test' });
      let reads = 0;
      coreApi
        .on('patch', CORE.me, { status: 200 })
        .on('get', CORE.me, () => ({ body: reads++ === 0 ? meResponse() : waiting }));

      const response = await withSession(request(app).patch('/settings/profile').send({ email: 'anne.new@mairie.test', current_password: 'Anne-Password-1' }));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual(profileOf(waiting));
      expect(response.body.email).toBe('anne.le-gall@mairie.test');
      expect(response.body.pending_email).toBe('anne.new@mairie.test');
    });

    test('MAIR-696 the bootstrap shows the pending address, and null when there is none', async () => {
      coreApi.on('get', CORE.me, { body: meResponse({ pending_email: 'anne.new@mairie.test' }) });
      const waiting = await withSession(request(app).get('/settings/bootstrap'));
      expect(waiting.body.profile.pending_email).toBe('anne.new@mairie.test');

      coreApi.on('get', CORE.me, { body: meResponse({ pending_email: null }) });
      const none = await withSession(request(app).get('/settings/bootstrap'));
      expect(none.body.profile.pending_email).toBeNull();
    });

    // Core API (MAIR-480) parses the number as typed against its country and answers it in E.164.
    test.each([
      ['a national number with its country', { phone: '06 12 34.56-78', phone_country: 'FR' }],
      ['an E.164 number', { phone: '+33612345678' }],
      ['a null phone, which clears it', { phone: null }],
      ['an empty phone, which clears it', { phone: '' }],
    ])('forwards %s to Core API as typed', async (_label, body) => {
      const persisted = meResponse({ phone: '+33612345678', phone_country: 'FR' });
      coreApi.on('patch', CORE.me, { status: 200 }).on('get', CORE.me, { body: persisted });

      const response = await withSession(request(app).patch('/settings/profile').send(body));

      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/profile', response);
      expect(coreApi.calls(CORE.me, 'patch')[0].body).toEqual(body);
      expect(response.body).toMatchObject({ phone: '+33612345678', phone_country: 'FR' });
    });

    test.each([
      ['an empty body', {}],
      ['unsupported fields', { fullName: 'Anne Marie Le Gall', roles: ['Admin'] }],
      ['a known field mixed with an unsupported one', { first_name: 'Anne', status: 'archived' }],
      ['an invalid e-mail', { email: 'anne-at-mairie' }],
      ['a wrong type', { first_name: 42 }],
      ['a name longer than its column', { last_name: 'x'.repeat(65) }],
      ['markup in a name', { first_name: '<script>alert(1)</script>' }],
      ['a phone that is not a number', { phone: '../../etc/passwd' }],
      ['a phone longer than Core accepts', { phone: '0'.repeat(33) }],
      ['a + inside the phone', { phone: '06+12345678' }],
      ['a lower-case country', { phone: '0612345678', phone_country: 'fr' }],
      ['a country that is not a code', { phone: '0612345678', phone_country: 'FRA' }],
      // Core API >= 2.0 (MAIR-390) needs the current password to change the e-mail address.
      ['an empty current password', { email: 'anne@mairie.test', current_password: '' }],
      ['only the current password', { current_password: 'Anne-Password-1' }],
      ['a JSON array', [{ first_name: 'Anne' }]],
    ])('rejects %s with 400 without calling Core', async (_label, body) => {
      const response = await withSession(request(app).patch('/settings/profile').send(body));

      expect(response.status).toBe(400);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body.error).toMatchObject({ code: 'BAD_REQUEST', message: 'Validation failed' });
      expect(Array.isArray(response.body.error.details)).toBe(true);
      expect(coreApi.requests).toHaveLength(0);
    });

    test('lists the invalid fields in details', async () => {
      const response = await withSession(request(app).patch('/settings/profile').send({ email: 'anne-at-mairie', status: 'archived' }));

      expect(response.status).toBe(400);
      expect(response.body.error.details).toEqual(expect.arrayContaining([
        expect.objectContaining({ path: 'body.email' }),
        expect.objectContaining({ path: 'body' }),
      ]));
    });

    test('answers an empty body with a detail naming the accepted fields', async () => {
      const response = await withSession(request(app).patch('/settings/profile').send({}));

      expect(response.status).toBe(400);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Validation failed', details: [
        { path: 'body', message: 'Expected at least one of first_name, last_name, email, phone, phone_country, biography, job_title' },
      ] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test('does not retry the PATCH on a transient Core failure', async () => {
      coreApi.on('patch', CORE.me, coreError(503, 'Service Unavailable'));

      const response = await withSession(request(app).patch('/settings/profile').send({ first_name: 'Anne' }));

      expect(response.status).toBe(502);
      expect(coreApi.calls(CORE.me, 'patch')).toHaveLength(1);
      expect(coreApi.calls(CORE.me, 'get')).toHaveLength(0);
    });

    test('rejects a malformed JSON body with 400', async () => {
      const response = await withSession(request(app).patch('/settings/profile').set('Content-Type', 'application/json').send('{"first_name":'));

      expect(response.status).toBe(400);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Invalid request', details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each<[string, MockReply, number, string, string]>([
      ['a Core 401', coreError(401, ''), 401, 'UNAUTHORIZED', 'Authentication required'],
      ['a Core 400', coreError(400, 'Json deserialize error'), 400, 'BAD_REQUEST', 'Invalid request'],
      ['an undeclared Core 404', coreError(404, 'Not Found'), 502, 'BAD_GATEWAY', 'Upstream service error'],
      ['a Core 403 (wrong current password)', coreError(403, 'The current password is incorrect.'), 403, 'FORBIDDEN', 'Access denied'],
      ['a Core 409 (e-mail already used)', coreError(409, 'Conflict'), 409, 'CONFLICT', 'Conflict with the current state of the resource'],
      ['a Core 500', coreError(500), 502, 'BAD_GATEWAY', 'Upstream service error'],
    ])('does not report a save and does not re-read on %s', async (_label, reply, status, code, message) => {
      coreApi.on('patch', CORE.me, reply);

      const response = await withSession(request(app).patch('/settings/profile').send({ first_name: 'Anne' }));

      expect(response.status).toBe(status);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual({ error: { code, message, details: [] } });
      expect(coreApi.calls(CORE.me, 'get')).toHaveLength(0);
    });

    // MAIR-746: Core limits the current-password checks of an e-mail change per user. Its 429 reaches the front
    // with the Retry-After, once (the PATCH is not retried), without Core's body and without any re-read.
    test('mair_746 relays the Core 429 of too many current-password checks with its Retry-After', async () => {
      coreApi
        .on('get', CORE.me, { body: meResponse() })
        .on('patch', CORE.me, { ...coreError(429, 'Too many requests, please try again later.'), headers: { 'Retry-After': '840' } });

      const response = await withSession(request(app).patch('/settings/profile').send({
        email: 'anne.moved@mairie.test', current_password: 'Wrong-Password-1',
      }), SESSION_42);

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('840');
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body.error.code).toBe('TOO_MANY_REQUESTS');
      expect(JSON.stringify(response.body)).not.toMatch(/840|attempt/i);
      expect(coreApi.calls(CORE.me, 'patch')).toHaveLength(1);
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl()), called('PATCH', coreApiUrls.getPatchMeUrl())]);
    });

    test('answers 502 when the saved profile cannot be re-read', async () => {
      coreApi.on('patch', CORE.me, { status: 200 }).on('get', CORE.me, coreError(500));

      const response = await withSession(request(app).patch('/settings/profile').send({ first_name: 'Anne' }));

      expect(response.status).toBe(502);
      expectBffContract('patch', '/settings/profile', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });
  });

  describe('PATCH /settings/{appearance,general,notifications}', () => {
    const PATCHES = {
      appearance: { theme: 'light', font_size: 18 },
      general: { language: 'en', auto_open_notifications: true, home_page: null },
      notifications: { email: false, calendar: true, push: null },
    } as const;

    test.each(PREFERENCE_SECTIONS)('/settings/$section sends the patch to PATCH $template and answers the stored section', async ({ section, template, fields }) => {
      const patch = PATCHES[section];
      const stored: Record<string, unknown> = { ...(template === CORE.preferences ? preferences() : notificationSettings()), ...patch };
      coreApi.on('patch', template, { body: stored });

      const response = await withSession(request(app).patch(`/settings/${section}`).send(patch), SESSION_42);

      expect(response.status).toBe(200);
      expectBffContract('patch', `/settings/${section}`, response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(response.body).toEqual(Object.fromEntries(fields.map((field) => [field, stored[field] ?? null])));
      expect(upstreamSequence()).toEqual([called('PATCH', template)]);
      const [sent] = coreApi.requests;
      expect(sent.body).toEqual(patch);
      expect(sent.headers.authorization).toBe(bearer(SESSION_42));
    });

    test.each([
      ['appearance', 'an empty body', {}],
      ['appearance', 'a field of another section', { language: 'fr' }],
      ['appearance', 'an unknown theme', { theme: 'neon' }],
      ['appearance', 'a font size out of range', { font_size: 40000 }],
      ['appearance', 'a decimal font size', { font_size: 12.5 }],
      ['appearance', 'a blank font family', { font_family: '   ' }],
      ['appearance', 'a density the front does not offer', { density: 'appearance' }],
      ['general', 'an empty body', {}],
      ['general', 'a field of another section', { theme: 'dark' }],
      ['general', 'a language that is not a language code', { language: 'general' }],
      ['general', 'a language with a lowercase region', { language: 'fr-fr' }],
      ['general', 'a date format the front does not offer', { date_format: 'general' }],
      ['general', 'a control character', { timezone: 'Europe/\u0000Paris' }],
      ['general', 'a non-boolean flag', { auto_open_notifications: 'yes' }],
      ['notifications', 'an empty body', {}],
      ['notifications', 'an unknown channel', { sms: true }],
      ['notifications', 'a non-boolean setting', { email: 'yes' }],
      ['notifications', 'a JSON array', [{ email: true }]],
    ])('/settings/%s rejects %s with 400 without calling Core', async (section, _label, body) => {
      const response = await withSession(request(app).patch(`/settings/${section}`).send(body));

      expect(response.status).toBe(400);
      expectBffContract('patch', `/settings/${section}`, response);
      expect(response.body.error).toMatchObject({ code: 'BAD_REQUEST', message: 'Validation failed' });
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each<[string, MockReply, number, string]>([
      ['a Core 400', coreError(400, 'Invalid `theme`'), 400, 'BAD_REQUEST'],
      ['a Core 401', coreError(401, ''), 401, 'UNAUTHORIZED'],
      ['an undeclared Core 404', coreError(404, 'Not Found'), 502, 'BAD_GATEWAY'],
      ['a Core 500', coreError(500), 502, 'BAD_GATEWAY'],
      ['an invalid answer', { body: { theme: 'neon' }, outOfContract: true }, 502, 'BAD_GATEWAY'],
    ])('maps %s on PATCH /settings/appearance without retrying', async (_label, reply, status, code) => {
      coreApi.on('patch', CORE.preferences, reply);

      const response = await withSession(request(app).patch('/settings/appearance').send({ theme: 'dark' }));

      expect(response.status).toBe(status);
      expectBffContract('patch', '/settings/appearance', response);
      expect(response.body.error.code).toBe(code);
      expect(JSON.stringify(response.body)).not.toMatch(/database/);
      expect(coreApi.calls(CORE.preferences, 'patch')).toHaveLength(1);
    });

    // MAIR-537: general and notifications share the route loop of appearance but had no failure test.
    test.each([
      ['general', CORE.preferences, { language: 'fr' }, { auto_open_notifications: 'yes' }],
      ['notifications', CORE.notifications, { email: true }, { email: 'yes' }],
    ] as const)('MAIR-537 maps a Core failure on PATCH /settings/%s like on appearance, without retrying', async (section, template, body, invalidAnswer) => {
      const failures: Array<[MockReply, number, string]> = [
        [coreError(400, 'Invalid field'), 400, 'BAD_REQUEST'],
        [coreError(401, ''), 401, 'UNAUTHORIZED'],
        [coreError(404, 'Not Found'), 502, 'BAD_GATEWAY'],
        [coreError(500), 502, 'BAD_GATEWAY'],
        [{ body: invalidAnswer, outOfContract: true }, 502, 'BAD_GATEWAY'],
      ];
      for (const [reply, status, code] of failures) {
        coreApi.reset();
        coreApi.on('patch', template, reply);

        const response = await withSession(request(app).patch(`/settings/${section}`).send(body));

        expect({ section, status: response.status }).toEqual({ section, status });
        expectBffContract('patch', `/settings/${section}`, response);
        expect(response.body.error.code).toBe(code);
        expect(JSON.stringify(response.body)).not.toMatch(/database/);
        expect(coreApi.calls(template, 'patch')).toHaveLength(1);
      }
    });

    test.each([
      ['general', { language: 'fr' }],
      ['notifications', { email: true }],
    ] as const)('MAIR-537 PATCH /settings/%s answers 502 when Core cannot be reached', async (section, body) => {
      await withUnreachableCore();

      const response = await withSession(request(app).patch(`/settings/${section}`).send(body));

      expect(response.status).toBe(502);
      expectBffContract('patch', `/settings/${section}`, response);
    });

    test.each(PREFERENCE_SECTIONS)('/settings/$section answers 401 without calling Core and no session', async ({ section }) => {
      const response = await request(app).patch(`/settings/${section}`).send({});

      expect(response.status).toBe(401);
      expectBffContract('patch', `/settings/${section}`, response);
      expect(coreApi.requests).toHaveLength(0);
    });
  });

  describe('MAIR-810 passkey routes', () => {
    const PK = {
      list: '/api/v1/user/me/passkeys/',
      options: '/api/v1/user/me/passkeys/options/',
      register: '/api/v1/user/me/passkeys/',
      remove: '/api/v1/user/me/passkeys/{id}/',
    } as const;
    const passkey = { id: 12, label: 'Town hall laptop', provider: 'Google Password Manager', created_at: '2026-11-17T09:30:00+00:00', last_used_at: null };
    const credential = { id: 'k3m9x7p2', rawId: 'k3m9x7p2', type: 'public-key', response: { attestationObject: 'o2NmbXRk', clientDataJSON: 'eyJ0eXBl' } };

    it('lists the passkeys without any key material', async () => {
      coreApi.on('get', PK.list, { body: [passkey] });

      const response = await withSession(request(app).get('/settings/passkeys'));

      expect(response.status).toBe(200);
      expect(response.body).toEqual([passkey]);
      expect(response.headers['cache-control']).toBe('no-store');
      expectBffContract('get', '/settings/passkeys', response);
    });

    it('keeps the passkey manager name Core deduced, null when unknown (Login proposes it as the name)', async () => {
      coreApi.on('get', PK.list, { body: [passkey, { ...passkey, id: 13, provider: null }] });

      const response = await withSession(request(app).get('/settings/passkeys'));

      expect(response.status).toBe(200);
      expect(response.body.map((item: { provider: unknown }) => item.provider)).toEqual(['Google Password Manager', null]);
      expectBffContract('get', '/settings/passkeys', response);
    });

    it('relays the registration challenge', async () => {
      coreApi.on('post', PK.options, { body: { options: { publicKey: { challenge: 'q1w2e3' } } } });

      const response = await withSession(request(app).post('/settings/passkeys/options'));

      expect(response.status).toBe(200);
      expect(response.body.options.publicKey.challenge).toBe('q1w2e3');
      expectBffContract('post', '/settings/passkeys/options', response);
    });

    it('registers a passkey: 201, the label trimmed, the answer forwarded as is', async () => {
      coreApi.on('post', PK.register, { status: 201, body: passkey });

      const response = await withSession(request(app).post('/settings/passkeys').send({ label: '  Town hall laptop ', credential }));

      expect(response.status).toBe(201);
      expect(response.body).toEqual(passkey);
      expect(coreApi.requests[0].body).toEqual({ label: 'Town hall laptop', credential });
      expectBffContract('post', '/settings/passkeys', response);
    });

    it('deletes a passkey: 204 and an empty body', async () => {
      coreApi.on('delete', PK.remove, { status: 204, raw: '', outOfContract: true });

      const response = await withSession(request(app).delete('/settings/passkeys/12'));

      expect(response.status).toBe(204);
      expect(response.text).toBe('');
      expectBffContract('delete', '/settings/passkeys/{id}', response);
    });

    test.each([
      ['post', '/settings/passkeys/options', PK.options, undefined, 403],
      ['post', '/settings/passkeys', PK.register, { label: 'x', credential }, 400],
      ['post', '/settings/passkeys', PK.register, { label: 'x', credential }, 403],
      ['post', '/settings/passkeys', PK.register, { label: 'x', credential }, 409],
      ['delete', '/settings/passkeys/12', PK.remove, undefined, 404],
    ] as const)('%s %s keeps the Core %i', async (method, bffPath, corePath, body, status) => {
      coreApi.on(method, corePath, coreError(status));

      const response = await withSession(request(app)[method](bffPath).send(body));

      expect(response.status).toBe(status);
      expect(response.body.error).toEqual(expect.objectContaining({ message: expect.any(String) }));
      expectBffContract(method, bffPath.replace('/12', '/{id}'), response);
    });

    it('answers 502 when Core has no WebAuthn configuration (its 503)', async () => {
      coreApi.on('post', PK.options, coreError(503, 'Passkeys are not configured.'));

      const response = await withSession(request(app).post('/settings/passkeys/options'));

      expect(response.status).toBe(502);
      expect(JSON.stringify(response.body)).not.toContain('not configured.');
    });

    it('rejects a blank label, a missing credential and a bad id before any Core call', async () => {
      const blank = await withSession(request(app).post('/settings/passkeys').send({ label: '  ', credential }));
      const noCredential = await withSession(request(app).post('/settings/passkeys').send({ label: 'x' }));
      const badId = await withSession(request(app).delete('/settings/passkeys/abc'));

      expect([blank.status, noCredential.status, badId.status]).toEqual([400, 400, 400]);
      expect(coreApi.requests).toHaveLength(0);
    });
  });

  describe('MAIR-805 second factor routes', () => {
    const TF = {
      status: '/api/v1/user/me/2fa/',
      setup: '/api/v1/user/me/2fa/setup/',
      confirm: '/api/v1/user/me/2fa/confirm/',
      disable: '/api/v1/user/me/2fa/disable/',
      codes: '/api/v1/user/me/2fa/backup-codes/',
    } as const;
    const CODES = ['k3m9-x7p2', 'a8d4-q1w6', 'b2n5-r8t3', 'c6v1-s4y9', 'd7f3-u2h5', 'e9g8-w6j1', 'f1h4-z3k7', 'g5j2-m8l6', 'h3k9-n1p4', 'j8l7-o5q2'];

    it('relays the status of the second factor', async () => {
      coreApi.on('get', TF.status, { body: { enabled: true, backup_codes_remaining: 7 } });

      const response = await withSession(request(app).get('/settings/2fa'));

      expect(response.status).toBe(200);
      expect(response.body).toEqual({ enabled: true, backup_codes_remaining: 7 });
      expect(response.headers['cache-control']).toBe('no-store');
      expectBffContract('get', '/settings/2fa', response);
    });

    it('starts an enrolment and relays the secret and the otpauth URI', async () => {
      coreApi.on('post', TF.setup, { body: { secret: 'JBSWY3DPEHPK3PXP', otpauth_uri: 'otpauth://totp/Mairie%20360:a@b.fr?secret=JBSWY3DPEHPK3PXP' } });

      const response = await withSession(request(app).post('/settings/2fa/setup'));

      expect(response.status).toBe(200);
      expect(response.body.secret).toBe('JBSWY3DPEHPK3PXP');
      expect(upstreamSequence()).toEqual([called('POST', TF.setup)]);
      expectBffContract('post', '/settings/2fa/setup', response);
    });

    it('confirms with a code and relays the backup codes once', async () => {
      coreApi.on('post', TF.confirm, { body: { backup_codes: CODES } });

      const response = await withSession(request(app).post('/settings/2fa/confirm').send({ code: ' 492039 ' }));

      expect(response.status).toBe(200);
      expect(response.body).toEqual({ backup_codes: CODES });
      expect(coreApi.requests[0].body).toEqual({ code: '492039' });
      expectBffContract('post', '/settings/2fa/confirm', response);
    });

    it('disables it with the password and a code: 204 and an empty body', async () => {
      coreApi.on('post', TF.disable, { status: 204, raw: '', outOfContract: true });

      const response = await withSession(request(app).post('/settings/2fa/disable').send({ password: 'pw', code: '492039' }));

      expect(response.status).toBe(204);
      expect(response.text).toBe('');
      expect(coreApi.requests[0].body).toEqual({ password: 'pw', code: '492039' });
      expectBffContract('post', '/settings/2fa/disable', response);
    });

    it('regenerates the backup codes', async () => {
      coreApi.on('post', TF.codes, { body: { backup_codes: CODES } });

      const response = await withSession(request(app).post('/settings/2fa/backup-codes').send({ code: CODES[0] }));

      expect(response.status).toBe(200);
      expect(response.body.backup_codes).toHaveLength(10);
      expectBffContract('post', '/settings/2fa/backup-codes', response);
    });

    test.each([
      ['post', '/settings/2fa/confirm', TF.confirm, { code: '000000' }, 400],
      ['post', '/settings/2fa/confirm', TF.confirm, { code: '000000' }, 404],
      ['post', '/settings/2fa/disable', TF.disable, { password: 'x', code: '000000' }, 400],
      ['post', '/settings/2fa/disable', TF.disable, { password: 'x', code: '000000' }, 403],
      ['post', '/settings/2fa/disable', TF.disable, { password: 'x', code: '000000' }, 404],
      ['post', '/settings/2fa/backup-codes', TF.codes, { code: '000000' }, 400],
      ['post', '/settings/2fa/backup-codes', TF.codes, { code: '000000' }, 404],
      ['post', '/settings/2fa/setup', TF.setup, undefined, 409],
    ] as const)('%s %s keeps the Core %i', async (method, bffPath, corePath, body, status) => {
      coreApi.on('post', corePath, coreError(status));

      const response = await withSession(request(app).post(bffPath).send(body));

      expect(response.status).toBe(status);
      expect(response.body.error).toEqual(expect.objectContaining({ message: expect.any(String) }));
      expect(JSON.stringify(response.body)).not.toContain('database');
      expectBffContract(method, bffPath, response);
    });

    test.each([
      ['/settings/2fa/setup', TF.setup, undefined],
      ['/settings/2fa/confirm', TF.confirm, { code: '000000' }],
    ])('%s answers 502 when Core has no encryption key (its 503)', async (bffPath, corePath, body) => {
      coreApi.on('post', corePath, coreError(503, 'Two-factor authentication is not configured.'));

      const response = await withSession(request(app).post(bffPath).send(body));

      expect(response.status).toBe(502);
      expect(JSON.stringify(response.body)).not.toContain('not configured.');
      expectBffContract('post', bffPath, response);
    });

    it('relays the 429 of Core with its Retry-After', async () => {
      coreApi.on('post', TF.confirm, { status: 429, raw: 'Too many requests', contentType: 'text/plain', headers: { 'Retry-After': '30' }, outOfContract: true });

      const response = await withSession(request(app).post('/settings/2fa/confirm').send({ code: '000000' }));

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('30');
    });

    it('rejects a malformed body before any Core call', async () => {
      const confirm = await withSession(request(app).post('/settings/2fa/confirm').send({}));
      const disable = await withSession(request(app).post('/settings/2fa/disable').send({ code: '1' }));

      expect([confirm.status, disable.status]).toEqual([400, 400]);
      expect(coreApi.requests).toHaveLength(0);
    });
  });


  describe('MAIR-823 sessions and password routes', () => {
    const SID = '0b6f2a54-3c1d-4e0a-9f41-6d2b1c7e8a90';
    const OTHER = '7c1d2e3f-4a5b-4c6d-8e9f-0a1b2c3d4e5f';
    const CORE_SESSION = (id: string) => `/api/v1/sessions/${id}/`;
    const CORE_REVOKE_OTHERS = '/api/v1/sessions/revoke-others';
    const CORE_PASSWORD = '/api/v1/user/me/password';
    const ended = session(OTHER, { revoked_at: '2026-11-21T09:00:00Z' });

    test('the bootstrap names the session of the request and carries the history', async () => {
      const history = [session(SID), ended];
      coreApi.on('get', CORE.me, { body: meResponse() }).on('get', CORE.history, { body: sessionsResult(history) });

      const response = await withSession(request(app).get('/settings/bootstrap'), eddsaToken(7, { claims: { sid: SID } }));

      expect(response.status).toBe(200);
      expectBffContract('get', '/settings/bootstrap', response);
      expect(response.body.current_session_id).toBe(SID);
      expect(response.body.session_history).toEqual(history);
      expect(response.body.sources.session_history).toBe('available');
    });

    test('a failed history read only marks it unavailable', async () => {
      coreApi.on('get', CORE.me, { body: meResponse() }).on('get', CORE.history, coreError(500));

      const response = await withSession(request(app).get('/settings/bootstrap'));

      expect(response.status).toBe(200);
      expect(response.body.session_history).toEqual([]);
      expect(response.body.sources).toEqual({ ...ALL_AVAILABLE, session_history: 'unavailable' });
    });

    test('a sid that is not a session id is ignored', async () => {
      coreApi.on('get', CORE.me, { body: meResponse() });

      const response = await withSession(request(app).get('/settings/bootstrap'), eddsaToken(7, { claims: { sid: 'not-a-uuid' } }));

      expect(response.status).toBe(200);
      expect(response.body.current_session_id).toBeNull();
    });

    test('ends a session and answers the sessions read again from Core', async () => {
      coreApi
        .on('delete', '/api/v1/sessions/{sessionId}/', { status: 204, raw: '', outOfContract: true })
        .on('get', CORE.sessions, { body: sessionsResult([session(SID)]) })
        .on('get', CORE.history, { body: sessionsResult([session(SID), ended]) });

      const response = await withSession(request(app).delete(`/settings/sessions/${OTHER}`));

      expect(response.status).toBe(200);
      expectBffContract('delete', `/settings/sessions/${OTHER}`, response);
      expect(response.body).toEqual({ sessions: [session(SID)], session_history: [session(SID), ended] });
      expect(upstreamSequence()[0]).toBe(called('DELETE', CORE_SESSION(OTHER)));
    });

    test.each([404, 409])('keeps the Core %i of an ended session', async (status) => {
      coreApi.on('delete', '/api/v1/sessions/{sessionId}/', coreError(status, 'Session not found.'));

      const response = await withSession(request(app).delete(`/settings/sessions/${OTHER}`));

      expect(response.status).toBe(status);
      expect(JSON.stringify(response.body)).not.toContain('Session not found.');
      expectBffContract('delete', `/settings/sessions/${OTHER}`, response);
    });

    test('refuses an id that is not a session id before any Core call', async () => {
      const response = await withSession(request(app).delete('/settings/sessions/abc'));

      expect(response.status).toBe(400);
      expect(coreApi.requests).toHaveLength(0);
      expectBffContract('delete', '/settings/sessions/abc', response);
    });

    test('ends the other sessions and answers how many with the sessions read again', async () => {
      coreApi
        .on('post', CORE_REVOKE_OTHERS, { body: { revoked: 2 } })
        .on('get', CORE.sessions, { body: sessionsResult([session(SID)]) })
        .on('get', CORE.history, { body: sessionsResult([session(SID), ended]) });

      const response = await withSession(request(app).post('/settings/sessions/revoke-others'));

      expect(response.status).toBe(200);
      expectBffContract('post', '/settings/sessions/revoke-others', response);
      expect(response.body).toEqual({ revoked: 2, sessions: [session(SID)], session_history: [session(SID), ended] });
    });

    test('changes the password: 204, the body forwarded as is', async () => {
      coreApi.on('post', CORE_PASSWORD, { status: 204, raw: '', outOfContract: true });

      const response = await withSession(request(app).post('/settings/password').send({ current_password: 'old-password', new_password: 'New-password-2026' }));

      expect(response.status).toBe(204);
      expect(response.text).toBe('');
      expect(coreApi.requests[0].body).toEqual({ current_password: 'old-password', new_password: 'New-password-2026' });
      expectBffContract('post', '/settings/password', response);
    });

    test.each([400, 403])('keeps the Core %i of a refused password', async (status) => {
      coreApi.on('post', CORE_PASSWORD, coreError(status, 'The current password is incorrect.'));

      const response = await withSession(request(app).post('/settings/password').send({ current_password: 'wrong', new_password: 'New-password-2026' }));

      expect(response.status).toBe(status);
      expect(JSON.stringify(response.body)).not.toContain('incorrect');
      expectBffContract('post', '/settings/password', response);
    });

    test('relays the 429 of Core with its Retry-After', async () => {
      coreApi.on('post', CORE_PASSWORD, { status: 429, raw: 'Too many requests', contentType: 'text/plain', headers: { 'Retry-After': '120' }, outOfContract: true });

      const response = await withSession(request(app).post('/settings/password').send({ current_password: 'x', new_password: 'New-password-2026' }));

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('120');
    });

    test.each([
      ['a short new password', { current_password: 'x', new_password: 'short' }],
      ['a missing current password', { new_password: 'New-password-2026' }],
      ['an unknown field', { current_password: 'x', new_password: 'New-password-2026', admin: true }],
    ])('refuses %s before any Core call', async (_label, body) => {
      const response = await withSession(request(app).post('/settings/password').send(body));

      expect(response.status).toBe(400);
      expect(coreApi.requests).toHaveLength(0);
    });

    test('accepts the new settings fields and refuses a font outside the list', async () => {
      coreApi.on('patch', CORE.notifications, { body: notificationSettings({ system_updates: true, login_alerts: true }) });
      const notifications = await withSession(request(app).patch('/settings/notifications').send({ system_updates: true, login_alerts: true }));
      expect(notifications.status).toBe(200);
      expect(notifications.body).toEqual(expect.objectContaining({ system_updates: true, login_alerts: true }));

      const font = await withSession(request(app).patch('/settings/appearance').send({ font_family: 'Comic Sans' }));
      expect(font.status).toBe(400);
    });

    test('MAIR-1128: relays Lora, the fourth font of the closed list', async () => {
      coreApi.on('patch', CORE.preferences, { body: { ...preferences(), font_family: 'lora' } });
      const response = await withSession(request(app).patch('/settings/appearance').send({ font_family: 'lora' }));
      expect(response.status).toBe(200);
      expectBffContract('patch', '/settings/appearance', response);
      expect(response.body.font_family).toBe('lora');
      const [patch] = coreApi.calls(CORE.preferences, 'patch');
      expect(patch.body).toEqual({ font_family: 'lora' });
    });
  });
});
