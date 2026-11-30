import path from 'node:path';
import { readFileSync } from 'node:fs';
import type { Express } from 'express';
import request from 'supertest';
import type { GetUserResponseView } from '@mairie360/core-api-openapi/model';

// Toute l'application est testée contre un vrai serveur HTTP simulant Core API, piloté par le contrat
// reconstruit depuis le paquet @mairie360/core-api-openapi installé (tests/support/orval-contract.ts) :
// le BFF n'a plus d'accès direct à PostgreSQL ni à Redis. Les corps simulés sont typés par les modèles générés
// et les chemins attendus viennent des helpers d'URL du client généré.

import { ContractMockServer, unreachableUrl, type MockReply } from './support/contract-mock-server';
import { OpenApiContract } from './support/openapi-contract';
import {
  adminUsersPage, coreApiUrls, expiredToken, group, groupResult, groupsResult, historyResult, loadCoreApiContract,
  meResponse, postGroupResult, role, rolesResult, session, sessionToken, sessionsResult, useSessionPublicKey, userResponse,
} from './support/core-fixtures';
import { captureLogs } from './support/logs';
import { foreignKeyPair } from './support/session-keys';

const coreApi = new ContractMockServer('CORE_API', loadCoreApiContract());
// Gabarits du contrat Core API (clés des mocks) ; les chemins concrets attendus viennent de coreApiUrls.
const CORE = {
  me: '/api/v1/user/me/', user: '/api/v1/user/{id}/',
  adminUsers: '/api/v1/admin/users/', adminUser: '/api/v1/admin/users/{userId}/', adminUserRoles: '/api/v1/admin/users/{userId}/roles/',
  adminUserRole: '/api/v1/admin/users/{userId}/roles/{roleId}', adminRoles: '/api/v1/admin/roles/', adminRole: '/api/v1/admin/roles/{id}',
  groups: '/api/v1/groups/', group: '/api/v1/groups/{groupId}/',
  sessions: '/api/v1/sessions/', sessionsHistory: '/api/v1/sessions/history', sessionsRefresh: '/api/v1/sessions/refresh', sessionsRevoke: '/api/v1/sessions/revoke',
  myPasskeyOptions: '/api/v1/user/me/passkeys/options/', myPasskeys: '/api/v1/user/me/passkeys/', myPasskey: '/api/v1/user/me/passkeys/{id}/',
  adminServices: '/api/v1/admin/services/', adminService: '/api/v1/admin/services/{serviceId}', adminUserService: '/api/v1/admin/users/{userId}/service',
  securityAlerts: '/api/v1/admin/security-alerts/', connectionLogs: '/api/v1/admin/users/{userId}/connection-logs',
  sessionReport: '/api/v1/sessions/report', mySecurityAlert: '/api/v1/user/me/security-alert/', acknowledgeAlert: '/api/v1/user/me/security-alert/{alertId}/acknowledge/',
  health: '/health',
} as const;
const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));

const ADMIN_ID = 1;
const SESSION = sessionToken(ADMIN_ID);
const securityAlertOfAgent = { id: 12, level: 'possible', ip_address: '198.51.100.23', device_info: 'Firefox', created_at: '2026-11-23T08:12:00+00:00' };
const securityAlert = { ...securityAlertOfAgent, acknowledged_at: null, user: { id: 42, first_name: 'Camille', last_name: 'Martin' } };
const connectionLog = { action: 'SUSPICIOUS_IP_CHANGE', session_id: '4f7c2a9e-8d31-4c55-9a0b-3e1f6d2c8b70', ip_address: '198.51.100.23', device_info: 'Firefox', occurred_at: '2026-11-23T08:12:00+00:00' };

let app: Express;

beforeAll(async () => {
  await coreApi.start();
  // CORE_API_URL is read on every call (MAIR-431); beforeEach sets it again.
  process.env.CORE_API_URL = coreApi.url;
  delete process.env.CORE_API_PORT;
  useSessionPublicKey();
  ({ app } = await import('../src/app'));
});
afterAll(async () => { await coreApi.stop(); });

beforeEach(() => {
  jest.clearAllMocks();
  process.env.CORE_API_URL = coreApi.url;
  captureLogs();
  coreApi.reset();
  // Le rôle de l'appelant est lu dans Core API avant toute route d'administration.
  coreApi.on('get', CORE.me, { body: meResponse({ role: 'Admin' }) });
});

afterEach(() => {
  jest.restoreAllMocks();
  expect(coreApi.violations).toEqual([]);
});

function expectBffContract(method: string, pathname: string, response: request.Response) {
  const match = bffContract.match(method, pathname);
  expect(match?.template).toBeDefined();
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema && response.type === 'application/json') expect(bffContract.validate(schema, response.body)).toEqual([]);
}

/** Appels reçus par Core API, sous la forme `MÉTHODE chemin` (chemin tel que le construit le client généré). */
const upstreamSequence = () => coreApi.requests.map((call) => `${call.method} ${call.url.pathname}`);
const called = (method: string, url: string) => `${method} ${url}`;

/** Erreur Core API : actix renvoie un corps texte, et orval ne type pas les erreurs. */
const coreError = (status: number, message: string): MockReply => ({ status, raw: message, contentType: 'text/plain', outOfContract: true });

describe('Mairie360 BFF with a contract-driven Core API mock', () => {
  describe('MAIR-810 passkey creation of a signed-in agent', () => {
    const credential = { id: 'k3m9x7p2', rawId: 'k3m9x7p2', type: 'public-key', response: { attestationObject: 'o2Nmb', clientDataJSON: 'eyJ0eXBl' } };
    const creation = { publicKey: { challenge: 'q1w2e3', authenticatorSelection: { residentKey: 'required', userVerification: 'required' } } };
    const stored = { id: 7, label: 'Google Password Manager', provider: 'Google Password Manager', created_at: '2026-11-19T09:12:00Z', last_used_at: null };

    test('with the session: forwards the Bearer header to the challenge and answers its options only', async () => {
      coreApi.on('post', CORE.myPasskeyOptions, { body: { options: creation } });

      const response = await request(app).post('/user/me/passkeys/options').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expect(response.body).toEqual({ options: creation });
      expect(coreApi.calls(CORE.myPasskeyOptions)[0].headers.authorization).toBe(`Bearer ${SESSION}`);
      expectBffContract('post', '/user/me/passkeys/options', response);
    });

    test('with the session: a Core challenge without options is a 502, not an empty 200', async () => {
      coreApi.on('post', CORE.myPasskeyOptions, { body: {} as never, outOfContract: true });

      const response = await request(app).post('/user/me/passkeys/options').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(502);
    });

    test('with the session: stores the passkey under its label and returns the manager name Core deduced', async () => {
      coreApi.on('post', CORE.myPasskeys, { status: 201, body: { ...stored, secret: 'never relayed' } });

      const response = await request(app).post('/user/me/passkeys').set('Authorization', `Bearer ${SESSION}`).send({ label: stored.label, credential, role: 'Admin' });

      expect(response.status).toBe(201);
      expect(response.body).toEqual(stored);
      const [call] = coreApi.calls(CORE.myPasskeys);
      expect(call.body).toEqual({ label: stored.label, credential });
      expect(call.headers.authorization).toBe(`Bearer ${SESSION}`);
      expectBffContract('post', '/user/me/passkeys', response);
    });

    test('with the session: a manager Core does not know comes back as null', async () => {
      coreApi.on('post', CORE.myPasskeys, { status: 201, body: { ...stored, provider: null } });

      const response = await request(app).post('/user/me/passkeys').set('Authorization', `Bearer ${SESSION}`).send({ label: 'My key', credential });

      expect(response.body.provider).toBeNull();
      expectBffContract('post', '/user/me/passkeys', response);
    });

    test('without a session: 401 before Core API is called', async () => {
      const options = await request(app).post('/user/me/passkeys/options');
      const register = await request(app).post('/user/me/passkeys').send({ label: 'x', credential });

      expect([options.status, register.status]).toEqual([401, 401]);
      expect(coreApi.requests.filter((call) => call.path.includes('passkeys'))).toHaveLength(0);
    });

    test.each([400, 403, 409, 429])('with the session: keeps the Core %i of the creation', async (status) => {
      coreApi.on('post', CORE.myPasskeys, coreError(status, 'refused'));

      const response = await request(app).post('/user/me/passkeys').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x', credential });

      expect(response.status).toBe(status);
      expectBffContract('post', '/user/me/passkeys', response);
    });

    test('with the session: 503 on both routes when Core has no WebAuthn configuration', async () => {
      coreApi.on('post', CORE.myPasskeyOptions, coreError(503, 'Passkeys are not configured.'));
      coreApi.on('post', CORE.myPasskeys, coreError(503, 'Passkeys are not configured.'));

      const options = await request(app).post('/user/me/passkeys/options').set('Authorization', `Bearer ${SESSION}`);
      const register = await request(app).post('/user/me/passkeys').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x', credential });

      expect([options.status, register.status]).toEqual([503, 503]);
    });

    test('with the session: rejects a label that is empty or too long before calling Core API', async () => {
      for (const label of ['', 'x'.repeat(101)]) {
        const response = await request(app).post('/user/me/passkeys').set('Authorization', `Bearer ${SESSION}`).send({ label, credential });
        expect(response.status).toBe(400);
      }
      expect(coreApi.calls(CORE.myPasskeys)).toHaveLength(0);
    });

    // MAIR-773: the front proxies report a use of the session, the Login screen reads and acknowledges the alert.
    test('MAIR-773 relays the report of a session with the caller\'s session, never more than the contract', async () => {
      coreApi.on('post', CORE.sessionReport, { body: { revoked: true, internal: 'never relayed' } });

      const response = await request(app).post('/user/me/sessions/report').set('Authorization', `Bearer ${SESSION}`)
        .send({ level: 'possible', ip_address: '198.51.100.23', device_info: 'Firefox', user_id: 2 });

      expect(response.status).toBe(200);
      expect(response.body).toEqual({ revoked: true });
      const [call] = coreApi.calls(CORE.sessionReport);
      expect(call.body).toEqual({ level: 'possible', ip_address: '198.51.100.23', device_info: 'Firefox' });
      expect(call.headers.authorization).toBe(`Bearer ${SESSION}`);
      expectBffContract('post', '/user/me/sessions/report', response);
    });

    test('MAIR-773 rejects an invalid report, and one without session, before calling Core API', async () => {
      const refused = await Promise.all([
        request(app).post('/user/me/sessions/report').set('Authorization', `Bearer ${SESSION}`).send({ level: 'stolen', ip_address: '198.51.100.23' }),
        request(app).post('/user/me/sessions/report').set('Authorization', `Bearer ${SESSION}`).send({ level: 'possible', ip_address: 'not-an-address' }),
        request(app).post('/user/me/sessions/report').set('Authorization', `Bearer ${SESSION}`).send({ level: 'possible', ip_address: '198.51.100.23', device_info: 'x'.repeat(256) }),
        request(app).post('/user/me/sessions/report').send({ level: 'possible', ip_address: '198.51.100.23' }),
      ]);

      expect(refused.map((response) => response.status)).toEqual([400, 400, 400, 401]);
      expect(coreApi.calls(CORE.sessionReport)).toHaveLength(0);
    });

    test('MAIR-773 keeps the Core 400 of a report (JWT without session id)', async () => {
      coreApi.on('post', CORE.sessionReport, coreError(400, 'The JWT carries no session id.'));

      const response = await request(app).post('/user/me/sessions/report').set('Authorization', `Bearer ${SESSION}`).send({ level: 'possible', ip_address: '198.51.100.23' });

      expect(response.status).toBe(400);
      expect(JSON.stringify(response.body)).not.toContain('session id');
    });

    test('MAIR-773 relays the pending alert, and 204 when there is none', async () => {
      coreApi.on('get', CORE.mySecurityAlert, { body: { ...securityAlertOfAgent, internal: 'never relayed' } });
      const pending = await request(app).get('/user/me/security-alert').set('Authorization', `Bearer ${SESSION}`);
      expect(pending.status).toBe(200);
      expect(pending.body).toEqual(securityAlertOfAgent);
      expectBffContract('get', '/user/me/security-alert', pending);

      coreApi.on('get', CORE.mySecurityAlert, { status: 204 });
      const none = await request(app).get('/user/me/security-alert').set('Authorization', `Bearer ${SESSION}`);
      expect(none.status).toBe(204);
    });

    test('MAIR-773 acknowledges the alert, keeps the Core 404 and rejects an invalid id', async () => {
      coreApi.on('post', CORE.acknowledgeAlert, { status: 204 });
      const acknowledged = await request(app).post('/user/me/security-alert/12/acknowledge').set('Authorization', `Bearer ${SESSION}`);
      expect(acknowledged.status).toBe(204);
      const [call] = coreApi.calls(CORE.acknowledgeAlert);
      expect(call.url.pathname).toBe('/api/v1/user/me/security-alert/12/acknowledge/');

      coreApi.on('post', CORE.acknowledgeAlert, coreError(404, 'Unknown alert'));
      const unknown = await request(app).post('/user/me/security-alert/13/acknowledge').set('Authorization', `Bearer ${SESSION}`);
      expect(unknown.status).toBe(404);
      expectBffContract('post', '/user/me/security-alert/{alertId}/acknowledge', unknown);

      const invalid = await request(app).post('/user/me/security-alert/abc/acknowledge').set('Authorization', `Bearer ${SESSION}`);
      expect(invalid.status).toBe(400);
    });

    // MAIR-811: the name the agent keeps after the creation (the manager Core deduced, by default).
    test('MAIR-811 with the session: renames the passkey and answers the stored passkey only', async () => {
      coreApi.on('patch', CORE.myPasskey, { body: { ...stored, label: 'Ordinateur de la mairie', secret: 'never relayed' } });

      const response = await request(app).patch(`/user/me/passkeys/${stored.id}`).set('Authorization', `Bearer ${SESSION}`).send({ label: 'Ordinateur de la mairie', role: 'Admin' });

      expect(response.status).toBe(200);
      expect(response.body).toEqual({ ...stored, label: 'Ordinateur de la mairie' });
      const [call] = coreApi.calls(CORE.myPasskey);
      expect(call.url.pathname).toBe(`/api/v1/user/me/passkeys/${stored.id}/`);
      expect(call.body).toEqual({ label: 'Ordinateur de la mairie' });
      expect(call.headers.authorization).toBe(`Bearer ${SESSION}`);
      expectBffContract('patch', '/user/me/passkeys/{passkeyId}', response);
    });

    test.each([400, 404])('MAIR-811 with the session: keeps the Core %i of the rename', async (status) => {
      coreApi.on('patch', CORE.myPasskey, coreError(status, 'Passkey not found.'));

      const response = await request(app).patch('/user/me/passkeys/7').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x' });

      expect(response.status).toBe(status);
      expect(JSON.stringify(response.body)).not.toContain('Passkey not found.');
      expectBffContract('patch', '/user/me/passkeys/{passkeyId}', response);
    });

    test('MAIR-811 a Core failure of the rename is a 502', async () => {
      coreApi.on('patch', CORE.myPasskey, coreError(500, 'boom'));

      const response = await request(app).patch('/user/me/passkeys/7').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x' });

      expect(response.status).toBe(502);
    });

    test('MAIR-811 rejects an invalid id or label, and no session, before calling Core API', async () => {
      const refused = await Promise.all([
        request(app).patch('/user/me/passkeys/abc').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x' }),
        request(app).patch('/user/me/passkeys/0').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x' }),
        request(app).patch('/user/me/passkeys/7').set('Authorization', `Bearer ${SESSION}`).send({ label: '' }),
        request(app).patch('/user/me/passkeys/7').set('Authorization', `Bearer ${SESSION}`).send({ label: 'x'.repeat(101) }),
        request(app).patch('/user/me/passkeys/7').send({ label: 'x' }),
      ]);

      expect(refused.map((response) => response.status)).toEqual([400, 400, 400, 400, 401]);
      expect(coreApi.calls(CORE.myPasskey)).toHaveLength(0);
    });
  });

  describe('MAIR-1234 the login routes are not served by the merged BFF', () => {
    test.each([
      ['post', '/auth/login'], ['post', '/auth/login/2fa'], ['post', '/auth/passkey/options'], ['post', '/auth/passkey'],
      ['post', '/auth/passkey/setup/options'], ['post', '/auth/passkey/setup'], ['post', '/auth/2fa/setup'], ['post', '/auth/2fa/confirm'],
      ['post', '/auth/force_change_password'], ['post', '/auth/forgot_password'], ['post', '/auth/reset_password'],
      ['post', '/auth/refresh'], ['post', '/auth/logout'], ['post', '/auth/register'],
    ] as const)('%s %s answers the JSON 404 envelope and never reaches Core API', async (method, route) => {
      const response = await request(app)[method](route)
        .set('Authorization', `Bearer ${SESSION}`)
        .send({ email: 'alice@mairie.test', password: 'MotDePasse123', refresh_token: 'opaque' });

      expect(response.status).toBe(404);
      expect(response.body).toEqual({ error: { code: 'NOT_FOUND', message: 'Route not found', details: [] } });
      expect(response.headers['set-cookie']).toBeUndefined();
      expect(coreApi.requests).toHaveLength(0);
    });

    test('the contract documents no /auth path', () => {
      const paths = Object.keys(JSON.parse(readFileSync(path.join(__dirname, '..', 'contracts', 'openapi.json'), 'utf8')).paths);

      expect(paths.filter((route) => route.startsWith('/auth'))).toEqual([]);
    });
  });

  describe('GET /session/me and /me', () => {
    beforeEach(() => {
      coreApi.on('get', CORE.me, { body: meResponse({ role: 'Responsable' }) });
      coreApi.on('get', CORE.groups, { body: groupsResult([group(1), group(2, { description: null })]) });
    });

    test.each([
      ['/session/me'],
      ['/me'],
    ])('%s reads the session from the Authorization header and aggregates Core user and groups', async (pathname) => {
      const response = await request(app).get(pathname).set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expectBffContract('get', pathname, response);
      // Contract fields only: the groups nested in Core's /user/me answer are not relayed under `user`.
      const user: Partial<ReturnType<typeof meResponse>> = { ...meResponse({ role: 'Responsable' }) };
      delete user.groups;
      delete user.roles;
      delete user.modules;
      // The photo flag of Core is not part of this BFF's session answer.
      delete user.has_photo;
      expect(response.body).toEqual({
        user,
        groups: [group(1), group(2, { description: null })],
        roles: ['Responsable'],
        modules: ['dashboard'],
      });
      expect(upstreamSequence().sort()).toEqual([called('GET', coreApiUrls.getGetGroupsUrl()), called('GET', coreApiUrls.getGetMeUrl())]);
      for (const call of coreApi.requests) expect(call.headers.authorization).toBe(`Bearer ${SESSION}`);
    });

    test.each([
      ['no credential', (call: request.Test) => call],
      ['the accessToken cookie', (call: request.Test) => call.set('Cookie', `accessToken=${SESSION}`)],
      ['the x-session-token header', (call: request.Test) => call.set('x-session-token', SESSION)],
    ])('rejects a request with %s before calling Core API', async (_label, prepare) => {
      const response = await prepare(request(app).get('/session/me'));

      expect(response.status).toBe(401);
      expectBffContract('get', '/session/me', response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(coreApi.requests).toHaveLength(0);
    });

    test('relays a session rejected by Core API as 401', async () => {
      coreApi.on('get', CORE.me, coreError(401, 'Unauthorized'));

      const response = await request(app).get('/me').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(401);
      expectBffContract('get', '/me', response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Authentication required', details: [] } });
    });
  });

  describe('GET /user/:userId/about', () => {
    test('forwards the session to GET /api/v1/user/{id}/ and only returns public fields', async () => {
      coreApi.on('get', CORE.user, { body: userResponse({ is_archived: true }) });

      const response = await request(app).get('/user/7/about').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expectBffContract('get', '/user/7/about', response);
      expect(response.body).toEqual({ email: 'alice@mairie.test', first_name: 'Alice', last_name: 'Martin', phone: '+33123456789', status: 'active' });
      expect(coreApi.calls(CORE.user)[0]).toMatchObject({ url: expect.objectContaining({ pathname: coreApiUrls.getGetUserUrl(7) }), headers: { authorization: `Bearer ${SESSION}` } });
    });

    test.each([
      ['null', null],
      ['absent', undefined],
    ])('returns phone null when Core API sends it %s', async (_label, phone) => {
      const user: Partial<GetUserResponseView> = userResponse({ phone });
      if (phone === undefined) delete user.phone;
      coreApi.on('get', CORE.user, { body: user });

      const response = await request(app).get('/user/7/about').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expectBffContract('get', '/user/7/about', response);
      expect(response.body.phone).toBeNull();
    });

    test.each([
      ['a non numeric user id', '/user/abc/about', `Bearer ${SESSION}`, 400],
      ['a request without session', '/user/7/about', undefined, 401],
      ['an invalid user id without session (401 first)', '/user/abc/about', undefined, 401],
      ['a session in another scheme', '/user/7/about', `Token ${SESSION}`, 401],
    ])('rejects %s before calling Core API', async (_label, url, authorization, status) => {
      const call = request(app).get(url);
      const response = await (authorization ? call.set('Authorization', authorization) : call);

      expect(response.status).toBe(status);
      expectBffContract('get', url, response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each([
      [401, 401],
      [404, 404],
      [403, 502],
      [409, 502],
    ])('answers a Core API %i with %i', async (coreStatus, status) => {
      coreApi.on('get', CORE.user, coreError(coreStatus, 'Unknown user 7 in table users'));

      const response = await request(app).get('/user/7/about').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(status);
      expectBffContract('get', '/user/7/about', response);
      expect(JSON.stringify(response.body)).not.toContain('table users');
    });
  });

  describe('/admin routes proxied to Core API', () => {
    type ProxyCase = {
      route: string; body?: object;
      upstream: string; template: string; reply: MockReply;
      status: number; responseBody?: unknown;
    };
    const cases: ProxyCase[] = [
      {
        route: 'POST /admin/users', body: { email: 'bob@mairie.test', first_name: 'Bob', last_name: 'Durand', password: 'MotDePasse123' },
        upstream: called('POST', coreApiUrls.getAdminPostUserUrl()), template: CORE.adminUsers, reply: { status: 201, body: { id: 12, message: 'User created successfully!' } },
        status: 201, responseBody: { id: 12, message: 'User created successfully!' },
      },
      // Core API (MAIR-480): a national number with its country, as typed, or an E.164 one.
      {
        route: 'POST /admin/users', body: { email: 'bob@mairie.test', first_name: 'Bob', last_name: 'Durand', password: 'MotDePasse123', phone_number: '06 12 34 56 78', phone_country: 'FR' },
        upstream: called('POST', coreApiUrls.getAdminPostUserUrl()), template: CORE.adminUsers, reply: { status: 201, body: { id: 12, message: 'User created successfully!' } },
        status: 201, responseBody: { id: 12, message: 'User created successfully!' },
      },
      { route: 'PATCH /admin/users/7', body: { phone_number: '+262692123456' }, upstream: called('PATCH', coreApiUrls.getAdminPatchUserUrl(7)), template: CORE.adminUser, reply: { status: 200 }, status: 200 },
      { route: 'PATCH /admin/users/7', body: { first_name: 'Alicia', phone_number: null }, upstream: called('PATCH', coreApiUrls.getAdminPatchUserUrl(7)), template: CORE.adminUser, reply: { status: 200 }, status: 200 },
      { route: 'POST /admin/users/7/roles', body: { user_id: 7, role_id: 3 }, upstream: called('POST', coreApiUrls.getAdminAddRoleToUserUrl(7)), template: CORE.adminUserRoles, reply: { status: 200 }, status: 200 },
      { route: 'DELETE /admin/users/7/roles/3', upstream: called('DELETE', coreApiUrls.getAdminDeleteUserRoleUrl(7, 3)), template: CORE.adminUserRole, reply: { status: 204 }, status: 204 },
      { route: 'GET /admin/roles', upstream: called('GET', coreApiUrls.getAdminGetRoleUrl()), template: CORE.adminRoles, reply: { body: rolesResult([role(1), role(3)]) }, status: 200, responseBody: rolesResult([role(1), role(3)]) },
      { route: 'POST /admin/roles', body: { name: 'Agent', description: 'Agent municipal' }, upstream: called('POST', coreApiUrls.getAdminPostRoleUrl()), template: CORE.adminRoles, reply: { status: 200 }, status: 200 },
      { route: 'PUT /admin/roles/3', body: { name: 'Agent', description: 'Agent municipal', can_be_deleted: true }, upstream: called('PUT', coreApiUrls.getAdminPutRoleUrl(3)), template: CORE.adminRole, reply: { status: 200 }, status: 200 },
      { route: 'PATCH /admin/roles/3', body: { description: 'Agent de mairie' }, upstream: called('PATCH', coreApiUrls.getAdminPatchRoleUrl(3)), template: CORE.adminRole, reply: { status: 200 }, status: 200 },
      { route: 'DELETE /admin/roles/3', upstream: called('DELETE', coreApiUrls.getAdminDeleteRoleUrl(3)), template: CORE.adminRole, reply: { status: 204 }, status: 204 },
      { route: 'GET /admin/groups', upstream: called('GET', coreApiUrls.getGetGroupsUrl()), template: CORE.groups, reply: { body: groupsResult([group(1)]) }, status: 200, responseBody: groupsResult([group(1)]) },
      { route: 'POST /admin/groups', body: { name: 'Culture', description: 'Service culture' }, upstream: called('POST', coreApiUrls.getPostGroupUrl()), template: CORE.groups, reply: { body: postGroupResult(5) }, status: 200, responseBody: postGroupResult(5) },
      { route: 'GET /admin/groups/5', upstream: called('GET', coreApiUrls.getGetGroupUrl(5)), template: CORE.group, reply: { body: groupResult(group(5)) }, status: 200, responseBody: groupResult(group(5)) },
      { route: 'DELETE /admin/groups/5', upstream: called('DELETE', coreApiUrls.getDeleteGroupUrl(5)), template: CORE.group, reply: { status: 204 }, status: 204 },
      { route: 'GET /admin/sessions', upstream: called('GET', coreApiUrls.getGetActiveSessionsUrl()), template: CORE.sessions, reply: { body: sessionsResult([session('s-1')]) }, status: 200, responseBody: sessionsResult([session('s-1')]) },
      {
        route: 'GET /admin/sessions/history', upstream: called('GET', coreApiUrls.getHistoryUrl()), template: CORE.sessionsHistory,
        reply: { body: historyResult([session('s-1', { revoked_at: '2026-09-16T08:00:00Z' })]) }, status: 200, responseBody: historyResult([session('s-1', { revoked_at: '2026-09-16T08:00:00Z' })]),
      },
      // MAIR-537: the two routes of the table that used to be tested with a mocked client only.
      { route: 'PATCH /admin/groups/5', body: { name: 'Culture' }, upstream: called('PATCH', coreApiUrls.getPatchGroupUrl(5)), template: CORE.group, reply: { body: group(5) }, status: 200, responseBody: { group: group(5) } },
      { route: 'POST /admin/sessions/revoke', body: { refresh_token: 'opaque-refresh-token' }, upstream: called('POST', coreApiUrls.getRevokeUrl()), template: CORE.sessionsRevoke, reply: { status: 200 }, status: 200 },
      // MAIR-916: the modules of a role are relayed; MAIR-923: services, service of an agent, colour of a group.
      { route: 'POST /admin/roles', body: { name: 'Agent', description: 'Agent municipal', modules: ['dashboard', 'calendar'] }, upstream: called('POST', coreApiUrls.getAdminPostRoleUrl()), template: CORE.adminRoles, reply: { status: 200 }, status: 200 },
      { route: 'GET /admin/services', upstream: called('GET', coreApiUrls.getAdminListServicesUrl()), template: CORE.adminServices, reply: { body: { services: [{ id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 }] } }, status: 200, responseBody: { services: [{ id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 }] } },
      { route: 'POST /admin/services', body: { name: 'Voirie' }, upstream: called('POST', coreApiUrls.getAdminCreateServiceUrl()), template: CORE.adminServices, reply: { status: 201, body: { id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 } }, status: 201, responseBody: { id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 } },
      { route: 'PATCH /admin/services/3', body: { name: 'Voirie' }, upstream: called('PATCH', coreApiUrls.getAdminUpdateServiceUrl(3)), template: CORE.adminService, reply: { body: { id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 } }, status: 200, responseBody: { id: 3, name: 'Voirie', created_at: '2026-11-20T08:00:00Z', agents: 2 } },
      { route: 'DELETE /admin/services/3', upstream: called('DELETE', coreApiUrls.getAdminDeleteServiceUrl(3)), template: CORE.adminService, reply: { status: 204 }, status: 204 },
      { route: 'PUT /admin/users/7/service', body: { service_id: 3 }, upstream: called('PUT', coreApiUrls.getAdminSetUserServiceUrl(7)), template: CORE.adminUserService, reply: { status: 204 }, status: 204 },
      { route: 'PUT /admin/users/7/service', body: { service_id: null }, upstream: called('PUT', coreApiUrls.getAdminSetUserServiceUrl(7)), template: CORE.adminUserService, reply: { status: 204 }, status: 204 },
      { route: 'PATCH /admin/groups/5', body: { color: 'teal' }, upstream: called('PATCH', coreApiUrls.getPatchGroupUrl(5)), template: CORE.group, reply: { body: group(5, { color: 'teal', project_count: 2 }) }, status: 200, responseBody: { group: group(5, { color: 'teal', project_count: 2 }) } },
      // MAIR-773: the stolen-session alerts of the instance and the sign-in journal of an agent.
      { route: 'GET /admin/security-alerts', upstream: called('GET', coreApiUrls.getListSecurityAlertsUrl()), template: CORE.securityAlerts, reply: { body: [securityAlert] }, status: 200, responseBody: [securityAlert] },
      { route: 'GET /admin/users/7/connection-logs', upstream: called('GET', coreApiUrls.getAdminGetUserConnectionLogsUrl(7)), template: CORE.connectionLogs, reply: { body: [connectionLog] }, status: 200, responseBody: [connectionLog] },
    ];

    test.each(cases)('$route checks the admin role then calls $upstream with the session', async ({ route, body, upstream, template, reply, status, responseBody }) => {
      const [method, pathname] = route.split(' ');
      coreApi.on(upstream.split(' ')[0], template, reply);
      let call = request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${SESSION}`);
      if (body) call = call.send(body);

      const response = await call;

      expect(response.status).toBe(status);
      expectBffContract(method, pathname, response);
      if (responseBody !== undefined) expect(response.body).toEqual(responseBody);
      // Le rôle est lu dans Core API avant l'appel proxifié.
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl()), upstream]);
      const proxied = coreApi.requests[1];
      expect(proxied.headers.authorization).toBe(`Bearer ${SESSION}`);
      if (body) expect(proxied.body).toEqual(body);
    });

    test.each(cases)('$route is refused to a non-admin session, whose role is the only Core API call', async ({ route, body }) => {
      const [method, pathname] = route.split(' ');
      coreApi.on('get', CORE.me, { body: meResponse({ role: 'User' }) });
      let call = request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${sessionToken(7)}`);
      if (body) call = call.send(body);

      const response = await call;

      expect(response.status).toBe(403);
      expectBffContract(method, pathname, response);
      expect(response.body).toEqual({ error: { code: 'FORBIDDEN', message: 'Administrator role required', details: [] } });
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl())]);
    });

    // MAIR-241: every proxied admin route, not only one, hides a Core failure behind a documented 502 and makes a
    // single call to Core (a write is never replayed; only the idempotent GETs are retried once, on a dropped connection).
    test.each(cases)('$route maps a Core API 500 to a documented 502 without leaking it, in a single upstream call', async ({ route, body, template }) => {
      const [method, pathname] = route.split(' ');
      coreApi.on(method.toLowerCase() as 'get', template, coreError(500, 'An error occurred while accessing the table users.'));
      let call = request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${SESSION}`);
      if (body) call = call.send(body);

      const response = await call;

      expect(response.status).toBe(502);
      expectBffContract(method, pathname, response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
      expect(JSON.stringify(response.body)).not.toContain('table users');
      expect(coreApi.requests).toHaveLength(2);
    });

    test.each(cases)('$route answers 502 when the Core connection drops', async ({ route, body, template }) => {
      const [method, pathname] = route.split(' ');
      coreApi.on(method.toLowerCase() as 'get', template, { dropConnection: true });
      let call = request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${SESSION}`);
      if (body) call = call.send(body);

      const response = await call;

      expect(response.status).toBe(502);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CORE_API service is unavailable.', details: [] } });
      // A dropped connection never replays a write (one attempt). An idempotent GET is retried once by design
      // (`retry: true` of callUpstream): exactly two attempts, so a third one or the loss of the retry shows.
      expect(coreApi.calls(template, method)).toHaveLength(method === 'GET' ? 2 : 1);
    });

    // MAIR-537: adding / removing a group member reads the members first, then writes: two Core calls through the
    // contract mock (a Core error on either one ends in the documented status, a write is never replayed).
    describe('MAIR-537 group members through the contract mock', () => {
      const MEMBERS = '/api/v1/groups/{groupId}/users/';
      const MEMBER = '/api/v1/groups/{groupId}/users/{userId}/';
      const members = (users: number[]) => ({ users });
      const as = (call: request.Test) => call.set('Authorization', `Bearer ${SESSION}`);

      it('POST /admin/groups/5/users adds a user that is not a member yet (201) after reading the members', async () => {
        coreApi.on('get', MEMBERS, { body: members([1]) });
        coreApi.on('post', MEMBERS, { status: 200 });

        const response = await as(request(app).post('/admin/groups/5/users')).send({ user_id: 7 });

        expect(response.status).toBe(201);
        expect(response.body).toEqual({ created: true });
        expectBffContract('post', '/admin/groups/5/users', response);
        expect(upstreamSequence()).toEqual([
          called('GET', coreApiUrls.getGetMeUrl()),
          called('GET', coreApiUrls.getGetGroupMembersUrl(5, { limit: 500 })).split('?')[0],
          called('POST', coreApiUrls.getAddUserToGroupUrl(5)),
        ]);
      });

      it('POST /admin/groups/5/users does not write when the user already belongs to the group (200, created false)', async () => {
        coreApi.on('get', MEMBERS, { body: members([1, 7]) });

        const response = await as(request(app).post('/admin/groups/5/users')).send({ user_id: 7 });

        expect(response.status).toBe(200);
        expect(response.body).toEqual({ created: false });
        expect(coreApi.calls(MEMBERS, 'POST')).toHaveLength(0);
      });

      it('DELETE /admin/groups/5/users/7 removes a member (204) after reading the members', async () => {
        coreApi.on('get', MEMBERS, { body: members([1, 7]) });
        coreApi.on('delete', MEMBER, { status: 204 });

        const response = await as(request(app).delete('/admin/groups/5/users/7'));

        expect(response.status).toBe(204);
        expect(coreApi.calls(MEMBER, 'DELETE')).toHaveLength(1);
        expect(coreApi.requests[1].headers.authorization).toBe(`Bearer ${SESSION}`);
      });

      it('DELETE /admin/groups/5/users/7 answers 404 for a user who is not a member, without deleting anything', async () => {
        coreApi.on('get', MEMBERS, { body: members([1]) });

        const response = await as(request(app).delete('/admin/groups/5/users/7'));

        expect(response.status).toBe(404);
        expect(response.body.error.message).toBe('Unknown group member');
        expect(coreApi.calls(MEMBER, 'DELETE')).toHaveLength(0);
      });

      it.each([
        ['POST', '/admin/groups/5/users', 'post', MEMBERS],
        ['DELETE', '/admin/groups/5/users/7', 'delete', MEMBER],
      ] as const)('%s %s maps a Core 500 on the write to a documented 502 and never replays it', async (method, pathname, verb, template) => {
        coreApi.on('get', MEMBERS, { body: members(verb === 'post' ? [1] : [1, 7]) });
        coreApi.on(verb, template, coreError(500, 'An error occurred while accessing the table group_members.'));

        const response = await as(request(app)[verb](pathname)).send({ user_id: 7 });

        expect(response.status).toBe(502);
        expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
        expect(JSON.stringify(response.body)).not.toContain('group_members');
        expect(coreApi.calls(template, verb.toUpperCase())).toHaveLength(1);
      });

      it.each([['post', '/admin/groups/5/users'], ['delete', '/admin/groups/5/users/7']] as const)(
        '%s %s answers 404 when Core does not know the group', async (verb, pathname) => {
          coreApi.on('get', MEMBERS, coreError(404, 'Group not found'));

          const response = await as(request(app)[verb](pathname)).send({ user_id: 7 });

          expect(response.status).toBe(404);
          expect(coreApi.calls(MEMBERS, 'GET')).toHaveLength(1);
        });
    });

    test('POST /admin/sessions/refresh is no longer served and never reaches Core API', async () => {
      const response = await request(app).post('/admin/sessions/refresh').set('Authorization', `Bearer ${SESSION}`).send({ refresh_token: 'opaque-refresh-token' });

      expect(response.status).toBe(404);
      expect(coreApi.calls(CORE.sessionsRefresh)).toHaveLength(0);
      expect(response.headers['set-cookie']).toBeUndefined();
    });

    test.each([
      ['Bearer', `Bearer ${SESSION}`],
      ['bearer  (lower case, extra space)', `bearer  ${SESSION}`],
    ])('forwards the Authorization header (%s) to Core API as a normalised Bearer token', async (_label, header) => {
      coreApi.on('get', CORE.groups, { body: groupsResult([]) });

      const response = await request(app).get('/admin/groups').set('Authorization', header);

      expect(response.status).toBe(200);
      expect(coreApi.requests[0].headers.authorization).toBe(`Bearer ${SESSION}`);
    });

    test.each([
      ['the accessToken cookie', (call: request.Test) => call.set('Cookie', `accessToken=${SESSION}`)],
      ['the x-session-token header', (call: request.Test) => call.set('x-session-token', SESSION)],
      ['the legacy session cookie', (call: request.Test) => call.set('Cookie', `session=${SESSION}`)],
      ['an Authorization header with another scheme', (call: request.Test) => call.set('Authorization', `Token ${SESSION}`)],
    ])('ignores %s: 401 without calling Core API', async (_source, authenticate) => {
      const response = await authenticate(request(app).get('/admin/groups'));

      expect(response.status).toBe(401);
      expect(coreApi.requests).toHaveLength(0);
    });

    test('drops the fields Core API adds beyond the contract on a read route', async () => {
      coreApi.on('get', CORE.groups, { body: groupsResult([{ ...group(1), internal_note: 'not for the fronts' } as ReturnType<typeof group>]) });

      const response = await request(app).get('/admin/groups').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expectBffContract('get', '/admin/groups', response);
      expect(Object.keys(response.body.groups[0]).sort()).toEqual(['description', 'id', 'name', 'owner_id']);
    });

    test.each([
      ['/admin/groups', 'getGetGroupsUrl', CORE.groups, () => groupsResult([group(1)])],
      ['/admin/sessions/history', 'getHistoryUrl', CORE.sessionsHistory, () => sessionsResult([])],
    ] as const)('GET %s forwards the page the front asks for to Core API', async (route, urlOf, template, body) => {
      coreApi.on('get', template, { body: body() });

      const response = await request(app).get(`${route}?limit=500&offset=40`).set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(200);
      expectBffContract('get', route, response);
      const forwarded = coreApi.requests.map((call) => `${call.method} ${call.url.pathname}${call.url.search}`);
      expect(forwarded).toContain(called('GET', coreApiUrls[urlOf]({ limit: 500, offset: 40 })));
    });

    test.each([
      ['a limit of 0', 'limit=0'],
      ['a limit above the Core maximum', 'limit=501'],
      ['a negative offset', 'offset=-1'],
      ['an offset above the Core maximum', 'offset=1000001'],
      ['a decimal limit', 'limit=1.5'],
      ['an unknown parameter', 'page=2'],
    ])('GET /admin/groups refuses %s with 400 before calling Core API for the groups', async (_label, query) => {
      const response = await request(app).get(`/admin/groups?${query}`).set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(400);
      expectBffContract('get', '/admin/groups', response);
      expect(upstreamSequence()).not.toContain(called('GET', CORE.groups));
    });

    test.each([
      ['no credential', undefined],
      ['an unsigned token', 'Bearer eyJhbGciOiJub25lIn0.eyJzdWIiOiIxIn0.'],
      ['a malformed token', 'Bearer not-a-jwt'],
      ['an expired token', `Bearer ${expiredToken(ADMIN_ID)}`],
    ])('answers %s with a generic 401 and never calls Core API', async (_label, authorization) => {
      const call = request(app).get('/admin/groups');
      const response = await (authorization ? call.set('Authorization', authorization) : call);

      expect(response.status).toBe(401);
      expectBffContract('get', '/admin/groups', response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: expect.stringMatching(/^Invalid (session\.|or expired session token\.)$/), details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each([
      ['PUT /admin/roles/abc', 'roleId'],
      ['DELETE /admin/users/7/roles/0', 'roleId'],
      ['GET /admin/groups/-1', 'groupId'],
      ['PATCH /admin/users/1.5', 'userId'],
    ])('%s is rejected with 400 before calling Core API', async (route, name) => {
      const [method, pathname] = route.split(' ');

      const response = await request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${SESSION}`).send({});

      expect(response.status).toBe(400);
      expectBffContract(method, pathname, response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Validation failed', details: [{ path: `params.${name}`, message: expect.any(String) }] } });
      // The role is checked before the parameters, so nothing is revealed to an unauthorized caller.
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl())]);
    });

    // MAIR-1203: ZAP created services named after path traversal payloads (Path Traversal [6] on the 201).
    test.each([
      ['POST /admin/services', '../../etc/passwd'],
      ['POST /admin/services', 'Voirie/Propreté'],
      ['POST /admin/services', 'C:\\Windows\\system.ini'],
      ['POST /admin/services', 'Voirie..'],
      ['PATCH /admin/services/3', 'WEB-INF/web.xml'],
    ])('MAIR-1203 %s refuses the service name %j with 400 before calling Core API', async (route, name) => {
      const [method, pathname] = route.split(' ');

      const response = await request(app)[method.toLowerCase() as 'post'](pathname).set('Authorization', `Bearer ${SESSION}`).send({ name });

      expect(response.status).toBe(400);
      expectBffContract(method, pathname, response);
      expect(new Set(response.body.error.details.map((detail: { path: string }) => detail.path))).toEqual(new Set(['body.name']));
      expect(coreApi.calls(CORE.adminServices, 'POST')).toHaveLength(0);
      expect(coreApi.calls(CORE.adminService, 'PATCH')).toHaveLength(0);
    });

    test.each(['Voirie', 'Espaces verts - Propreté', "État civil", 'Service n°2. Urbanisme'])('MAIR-1203 POST /admin/services still accepts the name %j', async (name) => {
      coreApi.on('post', CORE.adminServices, { status: 201, body: { id: 3, name, created_at: '2026-11-20T08:00:00Z', agents: 0 } });

      const response = await request(app).post('/admin/services').set('Authorization', `Bearer ${SESSION}`).send({ name });

      expect(response.status).toBe(201);
      expect(coreApi.calls(CORE.adminServices, 'POST')[0].body).toEqual({ name });
    });
  });

  describe('DELETE /admin/users/:userId', () => {
    test('checks the admin role locally, then deletes the user in Core API', async () => {
      coreApi.on('delete', CORE.adminUser, { status: 204 });

      const response = await request(app).delete('/admin/users/7').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(204);
      expectBffContract('delete', '/admin/users/7', response);
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl()), called('DELETE', coreApiUrls.getAdminDeleteUserUrl(7))]);
      expect(coreApi.requests[0].headers.authorization).toBe(`Bearer ${SESSION}`);
    });

    test('refuses a non-admin user after reading their role, without deleting anything', async () => {
      coreApi.on('get', CORE.me, { body: meResponse({ role: 'User' }) });

      const response = await request(app).delete('/admin/users/7').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(403);
      expectBffContract('delete', '/admin/users/7', response);
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getGetMeUrl())]);
    });

    test('refuses a token signed with a key Core does not hold without calling Core API', async () => {
      const response = await request(app).delete('/admin/users/7')
        .set('Authorization', `Bearer ${sessionToken(ADMIN_ID, { privateKey: foreignKeyPair.privateKey })}`);

      expect(response.status).toBe(401);
      expectBffContract('delete', '/admin/users/7', response);
      expect(coreApi.requests).toHaveLength(0);
    });
  });

  test.each([
    ['GET /admin/users?page=2&page_size=5', { page: 2, page_size: 5 }],
    ['GET /admin/groups/5/users', { group_id: 5, page_size: 500 }],
  ])('%s is served by the Core API administration listing', async (route, query) => {
    coreApi.on('get', CORE.adminUsers, { body: adminUsersPage([], { page: 2, page_size: 5, total: 5, total_pages: 1 }) });
    const [, url] = route.split(' ');

    const response = await request(app).get(url).set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(200);
    expectBffContract('get', url.split('?')[0], response);
    expect(`${coreApi.requests[1].url.pathname}${coreApi.requests[1].url.search}`).toBe(coreApiUrls.getAdminListUsersUrl(query));
  });

  describe('Core API failures', () => {
    test.each([
      ['400', coreError(400, 'Bad request'), 400, { error: { code: 'BAD_REQUEST', message: 'Invalid request', details: [] } }],
      ['403', coreError(403, 'Forbidden: User is not an admin.'), 403, { error: { code: 'FORBIDDEN', message: 'Access denied', details: [] } }],
      ['404', coreError(404, 'Not found'), 404, { error: { code: 'NOT_FOUND', message: 'Resource not found', details: [] } }],
      ['409 (not declared by a read)', coreError(409, 'duplicate key'), 502, { error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } }],
      ['500', coreError(500, 'An error occurred while accessing the database.'), 502, { error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } }],
      ['dropped connection', { dropConnection: true }, 502, { error: { code: 'BAD_GATEWAY', message: 'The CORE_API service is unavailable.', details: [] } }],
    ] as Array<[string, MockReply, number, object]>)('maps a Core API %s on an admin proxy route without leaking upstream details', async (_label, reply, status, body) => {
      captureLogs();
      coreApi.on('get', CORE.group, reply);

      const response = await request(app).get('/admin/groups/5').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(status);
      expectBffContract('get', '/admin/groups/5', response);
      expect(response.body).toEqual(body);
    });

    test.each([
      ['GET /user/7/about', CORE.user, undefined],
      ['GET /me', CORE.me, undefined],
    ])('%s maps a Core API 500 to a documented 502', async (route, template, body) => {
      captureLogs();
      const [method, pathname] = route.split(' ');
      coreApi.on(body ? 'post' : 'get', template, coreError(500, 'An error occurred while accessing the database.'));
      if (pathname === '/me') coreApi.on('get', CORE.groups, { body: groupsResult([]) });

      let call = request(app)[method.toLowerCase() as 'get'](pathname).set('Authorization', `Bearer ${SESSION}`);
      if (body) call = call.send(body);
      const response = await call;

      expect(response.status).toBe(502);
      expectBffContract(method, pathname, response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });

    test('hides the details of a Core API failure on the administration listing', async () => {
      const logs = captureLogs();
      coreApi.on('get', CORE.adminUsers, coreError(500, 'An error occurred while accessing the database.'));

      const response = await request(app).get('/admin/users').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(502);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
      expect(logs).toEqual(
        expect.arrayContaining([
          expect.objectContaining({ level: 'ERROR', target: 'bff-mairie360', message: 'request failed', status: 502, request_id: response.headers['x-request-id'] }),
          expect.objectContaining({ message: 'request completed', method: 'GET', path: '/admin/users', status: 502 }),
        ]),
      );
    });

    // MAIR-290: the cause of an upstream 502 is the axios error, which holds the caller's Bearer token and the
    // request and response bodies. Whatever the BFF writes about the failure (JSON log lines on stdout, stderr,
    // console) describes it by its type and status, never by these values.
    test.each([
      ['POST /admin/users', 'post', CORE.adminUsers, '/admin/users', {
        first_name: 'Jeanne', last_name: 'Marker-290', email: 'jeanne.marker290@example.org', password: 'Marker-290-Secret!', phone_number: '06 12 34 56 78',
      }],
    ] as const)('MAIR-290 logs a Core API failure on %s without the token, the body sent or the upstream body', async (_route, method, template, pathname, body) => {
      const written: string[] = [];
      const keep = (chunk: string | Uint8Array) => {
        written.push(String(chunk));
        return true;
      };
      jest.spyOn(process.stdout, 'write').mockImplementation(keep as typeof process.stdout.write);
      jest.spyOn(process.stderr, 'write').mockImplementation(keep as typeof process.stderr.write);
      for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) {
        jest.spyOn(console, level).mockImplementation((...args: unknown[]) => {
          written.push(args.map((arg) => (arg instanceof Error ? `${arg.stack} ${JSON.stringify(arg)}` : typeof arg === 'string' ? arg : JSON.stringify(arg))).join(' '));
        });
      }
      coreApi.on(method, template, coreError(500, 'Insert failed for jeanne.marker290@example.org (06 12 34 56 78)'));

      const response = await request(app)[method](pathname).set('Authorization', `Bearer ${SESSION}`).send(body);

      expect(response.status).toBe(502);
      const logs = written.join('\n');
      expect(logs).toContain('502');
      for (const value of [SESSION, 'Marker-290', 'jeanne.marker290@example.org', '06 12 34 56 78']) {
        expect(logs).not.toContain(value);
      }
    });

    test('mair_562 a persistent Core 429 on the administration listing is answered 429 with Retry-After, not 502', async () => {
      coreApi.on('get', CORE.adminUsers, { ...coreError(429, 'Too many requests'), headers: { 'Retry-After': '30' } });

      const response = await request(app).get('/admin/users').set('Authorization', `Bearer ${SESSION}`);

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('30');
      expectBffContract('get', '/admin/users', response);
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
  });

  describe('GET /check_apis', () => {
    test('reports Core API connected through its /health operation', async () => {
      coreApi.on('get', CORE.health, { raw: 'OK', contentType: 'text/plain' });

      const response = await request(app).get('/check_apis');

      expect(response.status).toBe(200);
      expectBffContract('get', '/check_apis', response);
      expect(response.body).toEqual({ status: 'OK', core_api: 'Connected' });
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getHealthUrl())]);
    });

    test('builds the health URL from CORE_API_URL and CORE_API_PORT like the Core client', async () => {
      coreApi.on('get', CORE.health, { raw: 'OK', contentType: 'text/plain' });
      const { hostname, port } = new URL(coreApi.url);
      process.env.CORE_API_URL = hostname;
      process.env.CORE_API_PORT = port;

      const response = await request(app).get('/check_apis');
      delete process.env.CORE_API_PORT;

      expect(response.status).toBe(200);
      expect(upstreamSequence()).toEqual([called('GET', coreApiUrls.getHealthUrl())]);
    });

    test.each([
      ['/health fails', async () => { coreApi.on('get', CORE.health, coreError(500, 'KO')); }],
      ['nothing listens on CORE_API_URL', async () => { process.env.CORE_API_URL = await unreachableUrl(); }],
      ['CORE_API_URL is not set', async () => { delete process.env.CORE_API_URL; }],
    ])('reports Core API unreachable without leaking network details when %s', async (_label, arrange) => {
      const logs = captureLogs();
      await arrange();

      const response = await request(app).get('/check_apis');

      expect(response.status).toBe(502);
      expectBffContract('get', '/check_apis', response);
      expect(response.body).toEqual({ status: 'Error', core_api: 'Unreachable' });
      // The cause is only logged server side.
      expect(logs).toEqual(expect.arrayContaining([expect.objectContaining({ level: 'WARN', message: 'upstream unreachable', upstream: 'core_api' })]));
    });
  });

  describe('Core API configuration (MAIR-431)', () => {
    test.each([
      ['GET /me', undefined, `Bearer ${SESSION}`],
      ['GET /user/7/about', undefined, `Bearer ${SESSION}`],
      ['GET /admin/groups', undefined, `Bearer ${SESSION}`],
    ])('%s answers a declared 503 without any call when CORE_API_URL is not set', async (route, body, authorization) => {
      delete process.env.CORE_API_URL;
      const [method, pathname] = route.split(' ');
      let call = request(app)[method.toLowerCase() as 'get'](pathname);
      if (authorization) call = call.set('Authorization', authorization);
      if (body) call = call.send(body);

      const response = await call;

      expect(response.status).toBe(503);
      expectBffContract(method, pathname, response);
      expect(response.body).toEqual({ error: { code: 'SERVICE_UNAVAILABLE', message: 'The CORE_API service is not configured.', details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test('follows a CORE_API_URL changed after the app was imported (no URL frozen at import)', async () => {
      process.env.CORE_API_URL = await unreachableUrl();
      const unreachable = await request(app).get('/me').set('Authorization', `Bearer ${SESSION}`);

      process.env.CORE_API_URL = coreApi.url;
      coreApi.on('get', CORE.groups, { body: groupsResult([]) });
      const reachable = await request(app).get('/me').set('Authorization', `Bearer ${SESSION}`);

      expect(unreachable.status).toBe(502);
      expect(reachable.status).toBe(200);
    });
  });
});
