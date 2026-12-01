import path from 'node:path';
import type { Express } from 'express';
import request from 'supertest';

// Tous les services amont (Calendar API et l'annuaire de Core API) sont servis par de vrais serveurs locaux
// pilotés par les contrats reconstruits depuis leurs paquets @mairie360/*-openapi installés
// (tests/support/orval-contract.ts) : le BFF n'a plus d'accès direct à PostgreSQL. Les corps simulés sont typés par
// les modèles générés et les chemins attendus viennent des helpers d'URL des clients générés.

import { ContractMockServer } from './support/contract-mock-server';
import { OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract } from './support/orval-contract';
import type { EventView, GetEventResultView } from '@mairie360/mairie360-api-openapi/model';
import type { ListDirectoryUsersParams } from '@mairie360/mairie360-api-openapi/model';
import { parisDate } from '@mairie360/bffs-lib';
import { monthBounds, wallClockToUtc } from '../src/services/calendarTimeZone';
import { isCalendarDate } from '../src/calendar-registry';
import { clearDirectoryCache } from '../src/services/calendarAccessPolicy';
import {
  authorizationFor, calendarApiUrls, calendarResult, coreDirectory, directoryUsers, eventDetails, eventView, member,
  postEventResult,
} from './support/calendar-fixtures';
import { captureLogs } from './support/logs';
import { useSessionPublicKey } from './support/session-keys';

const { admin, alice, marie } = directoryUsers;

const calendarApi = new ContractMockServer('CALENDAR_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const coreApi = new ContractMockServer('CORE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const mocks = [calendarApi, coreApi];
// Gabarits des contrats amont (clés des mocks) ; les chemins concrets attendus viennent des helpers d'URL.
const CALENDAR = {
  calendar: '/api/v1/calendar',
  events: '/api/v1/events/',
  event: '/api/v1/events/{eventId}/',
  validation: '/api/v1/events/{eventId}/validation',
  participation: '/api/v1/events/{eventId}/participation',
  members: '/api/v1/events/{eventId}/members/',
  member: '/api/v1/events/{eventId}/members/{memberId}/',
  health: '/health',
} as const;
const CORE = { directory: '/api/v1/user/', health: '/health' } as const;
const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));

let app: Express;

beforeAll(async () => {
  await Promise.all(mocks.map((mock) => mock.start()));
  // The upstream URLs are read on each call (beforeEach sets <SERVICE>_URL / _PORT).
  ({ app } = await import('../src/app'));
});
afterAll(async () => { await Promise.all(mocks.map((mock) => mock.stop())); });

beforeEach(() => {
  jest.clearAllMocks();
  useSessionPublicKey();
  captureLogs();
  for (const mock of mocks) mock.reset();
  // The directory reads are cached a short time per caller (MAIR-525): every test starts from an empty cache.
  clearDirectoryCache();
  for (const [service, mock] of [['CORE_API', coreApi], ['CALENDAR_API', calendarApi]] as const) {
    const url = new URL(mock.url);
    process.env[`${service}_URL`] = url.hostname;
    process.env[`${service}_PORT`] = url.port;
  }

  // Annuaire Core : la sélection par identifiants et par groupes est appliquée comme par Core API.
  const users = [admin, alice, marie];
  coreApi.on('get', CORE.directory, ({ url }) => {
    const params = Object.fromEntries(url.searchParams) as Pick<ListDirectoryUsersParams, 'ids' | 'group_ids'>;
    const ids = params.ids?.split(',').map(Number);
    const groupIds = params.group_ids?.split(',').map(Number);
    return {
      body: coreDirectory(users.filter((user) => (
        (!ids || ids.includes(user.id))
        && (!groupIds || user.groupIds.some((groupId) => groupIds.includes(groupId)))
      ))),
    };
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  expect(mocks.flatMap((mock) => mock.violations)).toEqual([]);
});

function mockCalendarApi({ list = [], details = [], createdId = 42 }: { list?: EventView[]; details?: GetEventResultView[]; createdId?: number } = {}) {
  calendarApi.on('get', CALENDAR.calendar, { body: calendarResult(list) });
  calendarApi.on('get', CALENDAR.event, ({ pathParams }) => {
    const found = details.find((event) => event.id === Number(pathParams.eventId));
    // 404 renvoyé par l'API réelle (GetEventError::UnknownEvent) ; les erreurs ne sont pas typées par orval.
    return found ? { body: found } : { status: 404, raw: 'Unknown event.', contentType: 'text/plain', outOfContract: true };
  });
  calendarApi.on('post', CALENDAR.events, { status: 201, body: postEventResult(createdId) });
  calendarApi.on('patch', CALENDAR.event, { status: 204 });
  calendarApi.on('patch', CALENDAR.validation, { status: 204 });
  calendarApi.on('put', CALENDAR.participation, { status: 204 });
  calendarApi.on('delete', CALENDAR.event, { status: 204 });
  calendarApi.on('post', CALENDAR.members, ({ body }) => ({ body: { user_id: (body as { user_id: number }).user_id } }));
  calendarApi.on('delete', CALENDAR.member, { status: 204 });
}

function expectBffContract(method: string, pathname: string, response: request.Response) {
  const match = bffContract.match(method, pathname);
  expect(match?.template).toBeDefined();
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema) expect(bffContract.validate(schema, response.body)).toEqual([]);
}

/** Appels reçus par Calendar API, sous la forme `MÉTHODE chemin` (chemin tel que le construit le client généré). */
const upstreamSequence = () => calendarApi.requests.map((call) => `${call.method} ${call.url.pathname}`);
const called = (method: string, url: string) => `${method} ${url}`;
const calendarListed = called('GET', CALENDAR.calendar);

describe('Calendar BFF with contract-driven Calendar API and Core API mocks', () => {
  describe('reads', () => {
    test('GET /calendar/events maps Calendar API events, member of them or not, and carries their metadata', async () => {
      mockCalendarApi({ list: [
        eventView(1, { start: '2026-09-16T09:00:00Z', end: '2026-09-16T10:30:00Z', category: 'meeting', location: 'Salle 1' }),
        // Owned but not assigned: Calendar API returns it with is_member false, and the caller may see it.
        eventView(2, { name: 'Non assigné', is_member: false }),
        eventView(3, {
          name: 'Permanence',
          start: '2026-09-20T18:00:00Z',
          end: '2026-09-21T01:00:00Z',
          recurrence: { frequency: 'weekly', interval: 1, days_of_week: [1], ends_on: '2026-12-31' },
        }),
      ] });

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/events', response);
      // Calendar API instants are UTC; the BFF answers wall-clock times in Europe/Paris (UTC+2 in September).
      expect(response.body).toEqual([
        { id: 1, title: 'Événement 1', date: '2026-09-16', category: 'meeting', location: 'Salle 1', startTime: '11:00', endTime: '12:30', visibility: 'private' },
        { id: 2, title: 'Non assigné', date: '2026-09-16', category: 'other', startTime: '11:00', endTime: '12:00', visibility: 'private' },
        {
          id: 3, title: 'Permanence', date: '2026-09-20', endDate: '2026-09-21', category: 'other',
          startTime: '20:00', endTime: '03:00', visibility: 'private',
          recurrence: { frequency: 'weekly', interval: 1, daysOfWeek: [1], endsOn: '2026-12-31' },
        },
      ]);
      const [calendar] = calendarApi.calls(CALENDAR.calendar);
      // The requested days are Paris days: their bounds are sent to Calendar API as UTC instants.
      expect(`${calendar.url.pathname}${calendar.url.search}`).toBe(calendarApiUrls.getGetCalendarUrl({ start: '2026-08-31T22:00:00Z', end: '2026-09-30T21:59:59Z' }));
      expect(calendar.headers.authorization).toBe(authorizationFor(admin.id));
      // La liste suffit : plus d'appel à l'annuaire ni de requête supplémentaire par événement.
      expect(upstreamSequence()).toEqual([calendarListed]);
    });

    test('GET /calendar/events reads a range wider than a year window by window, each event once', async () => {
      // The mock answers every window with the same events, as Calendar API does for a long or recurring event.
      mockCalendarApi({ list: [eventView(1), eventView(3, { recurrence: { frequency: 'weekly', interval: 1 } })] });

      const response = await request(app).get('/calendar/events?from=2025-01-01&to=2027-12-31').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/events', response);
      expect(response.body.map((event: { id: number }) => event.id)).toEqual([1, 3]);
      // Calendar API refuses a period wider than 366 days: three consecutive windows cover the three years.
      const windows = calendarApi.calls(CALENDAR.calendar).map((call) => ({
        start: call.url.searchParams.get('start'), end: call.url.searchParams.get('end'),
      }));
      expect(windows).toEqual([
        { start: '2024-12-31T23:00:00Z', end: '2025-12-31T22:59:59Z' },
        { start: '2025-12-31T23:00:00Z', end: '2026-12-31T22:59:59Z' },
        { start: '2026-12-31T23:00:00Z', end: '2027-12-31T22:59:59Z' },
      ]);
      for (const { start, end } of windows) {
        expect(Date.parse(end!) - Date.parse(start!)).toBeLessThanOrEqual(366 * 24 * 3600 * 1000);
      }
    });

    test.each([
      ['a missing to', '/calendar/events?from=2026-09-01'],
      ['an impossible date', '/calendar/events?from=2026-02-30&to=2026-03-01'],
      ['a DD-MM-YYYY date', '/calendar/events?from=01-09-2026&to=30-09-2026'],
      ['a bootstrap date that is not YYYY-MM-DD', '/calendar/bootstrap?from=septembre'],
      ['an assignees date that is not YYYY-MM-DD', '/calendar/assignees?to=2026-9-30'],
      ['a from date after the to date', '/calendar/events?from=2026-09-30&to=2026-09-01'],
      ['a range longer than three years', '/calendar/events?from=2026-01-01&to=2029-01-02'],
      ['a bootstrap range longer than three years', '/calendar/bootstrap?from=2020-01-01&to=2026-09-30'],
      ['an assignees range longer than three years', '/calendar/assignees?from=2020-01-01&to=2026-09-30'],
    ])('rejects %s with a documented 400 before calling Calendar API', async (_label, url) => {
      mockCalendarApi();

      const response = await request(app).get(url).set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(400);
      expectBffContract('get', url.split('?')[0], response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: expect.stringMatching(/from|to/), details: [] } });
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('accepts the three-year window BFF_Message requests for its business references', async () => {
      mockCalendarApi();

      const response = await request(app).get('/calendar/bootstrap?from=2025-01-01&to=2027-12-31').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      // One Calendar API call per window of at most 366 days.
      expect(upstreamSequence()).toEqual([calendarListed, calendarListed, calendarListed]);
    });

    test('MAIR-557: GET /calendar/bootstrap builds the events from the members of the list view, without any detail call', async () => {
      mockCalendarApi({
        list: [
          eventView(5, {
            name: 'Conseil municipal', category: 'ceremony', service: 'direction', location: 'Salle du conseil',
            members: [member(admin.id, 'validated'), member(alice.id, 'validated')],
          }),
          eventView(6, { members: [member(alice.id, 'pending')] }),
          eventView(7, { members: [member(admin.id, 'refused')] }),
        ],
      });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(bffContract.match('get', '/calendar/bootstrap')?.operation.parameters?.map((parameter) => parameter.name)).toEqual(['from', 'to']);
      // The listing only: no GET /api/v1/events/{id} per event.
      expect(upstreamSequence()).toEqual([calendarListed]);
      // Members of all the events are resolved by a single directory call, not one per event.
      expect(coreApi.calls(CORE.directory).filter((call) => call.url.searchParams.get('ids') === `${admin.id},${alice.id}`)).toHaveLength(1);
      // The rights, the creator and the description are only in GET /calendar/events/{id}, read when an event is opened.
      expect(response.body.events[0]).toEqual({
        id: 5, title: 'Conseil municipal', date: '2026-09-16', category: 'ceremony', service: 'direction', location: 'Salle du conseil',
        startTime: '11:00', endTime: '12:00', visibility: 'private',
        assigneeIds: ['user-1', 'user-7'],
        assignees: [
          { id: 'user-1', name: 'Admin Mairie', email: 'admin@mairie.test', role: 'Admin' },
          { id: 'user-7', name: 'Alice Martin', email: 'alice@mairie.test', role: 'User' },
        ],
        approvalStatus: 'approved',
      });
      // The approval Calendar API repeats on every member, in the BFF vocabulary.
      expect(response.body.events.map((event: { approvalStatus: string }) => event.approvalStatus)).toEqual(['approved', 'pending', 'rejected']);
      expect(response.body).toMatchObject({
        currentUser: { id: 'user-1', name: 'Admin Mairie', email: 'admin@mairie.test', role: 'Admin', groupIds: [1] },
        assigneeScope: 'all',
      });
      expect(response.body.assignees).toHaveLength(3);
    });

    test('MAIR-557: GET /calendar/events/:id still answers the rights, the creator and the description of the opened event', async () => {
      mockCalendarApi({ details: [eventDetails(5, { members: [member(admin.id), member(alice.id)] })] });

      const response = await request(app).get('/calendar/events/5').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/events/{id}', response);
      expect(response.body).toMatchObject({
        id: 5, description: 'Description 5', assigneeIds: ['user-1', 'user-7'],
        approvalStatus: 'approved', createdById: 'user-1', canValidate: false, canEdit: true, canDelete: true,
      });
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(5))]);
    });

    test.each([
      ['an unknown event', 404, 'Unknown event.'],
      ['an event the caller is not assigned to', 403, 'Forbidden'],
    ] as const)('MAIR-557: GET /calendar/events/:id relays %s as a documented %i', async (_label, status, raw) => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.event, { status, raw, contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/events/5').set('Authorization', authorizationFor(alice.id));

      expect(response.status).toBe(status);
      expectBffContract('get', '/calendar/events/{id}', response);
      expect(JSON.stringify(response.body)).not.toContain(raw);
      expect(coreApi.calls(CORE.directory).filter((call) => call.url.searchParams.has('ids') && call.url.searchParams.get('ids') !== String(alice.id))).toHaveLength(0);
    });

    test.each([
      ['/calendar/bootstrap'],
      ['/calendar/period'],
    ])('MAIR-557: GET %s makes the same number of upstream calls for 1 and 100 events', async (route) => {
      const count = async (events: number) => {
        for (const mock of mocks) mock.reset();
        clearDirectoryCache();
        const users = [admin, alice, marie];
        coreApi.on('get', CORE.directory, ({ url }) => {
          const ids = url.searchParams.get('ids')?.split(',').map(Number);
          return { body: coreDirectory(users.filter((user) => !ids || ids.includes(user.id))) };
        });
        mockCalendarApi({ list: Array.from({ length: events }, (_, index) => eventView(index + 1, { members: [member(users[index % 3].id)] })) });
        const response = await request(app).get(`${route}?from=2026-09-01&to=2026-09-30`).set('Authorization', authorizationFor(admin.id));
        expect(response.status).toBe(200);
        expect(response.body.events).toHaveLength(events);
        return { calendar: calendarApi.requests.length, core: coreApi.requests.length };
      };

      const one = await count(1);
      const hundred = await count(100);

      expect(hundred).toEqual(one);
      expect(one.calendar).toBe(1);
    });

    test('MAIR-525: GET /calendar/bootstrap indexes the people once in `users` and still embeds them (deprecated)', async () => {
      mockCalendarApi({
        list: [
          eventView(5, { members: [member(admin.id), member(alice.id)] }),
          eventView(6, { members: [member(alice.id, 'pending')] }),
        ],
      });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(Object.keys(response.body.users).sort()).toEqual(['user-1', 'user-3', 'user-7']);
      expect(response.body.users['user-7']).toEqual({ id: 'user-7', name: 'Alice Martin', email: 'alice@mairie.test', role: 'User' });
      expect(response.body.events[1]).toMatchObject({ assigneeIds: ['user-7'], assignees: [response.body.users['user-7']] });
    });

    test('MAIR-525: GET /calendar/bootstrap reads the events and the caller\'s directory entry together', async () => {
      mockCalendarApi({ list: [eventView(5)] });
      const arrivals: Record<string, number> = {};
      calendarApi.on('get', CALENDAR.calendar, () => { arrivals.events = Date.now(); return { body: calendarResult([eventView(5)]), delayMs: 80 }; });
      const directory = coreDirectory([admin, alice, marie]);
      coreApi.on('get', CORE.directory, ({ url }) => {
        if (url.searchParams.get('ids') === String(admin.id) && arrivals.me === undefined) arrivals.me = Date.now();
        const ids = url.searchParams.get('ids')?.split(',').map(Number);
        return { body: { ...directory, users: directory.users.filter((user) => !ids || ids.includes(user.id)) }, delayMs: 80 };
      });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      // Read one after the other, the second call would start at least 80 ms after the first.
      expect(Math.abs(arrivals.events - arrivals.me)).toBeLessThan(60);
    });

    test('MAIR-525: the directory reads are cached per caller between two bootstraps, then cleared by a write', async () => {
      // Event 5's only member is Marie: the members' directory call (not cached) never asks for the caller.
      mockCalendarApi({ list: [eventView(5, { members: [member(marie.id)] })], details: [eventDetails(5, { members: [member(marie.id)] })] });
      const read = () => request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));
      const callerReads = () => coreApi.calls(CORE.directory).filter((call) => call.url.searchParams.get('ids') === String(admin.id)).length;
      const assignableReads = () => coreApi.calls(CORE.directory).filter((call) => call.url.search === '').length;

      await read();
      await read();
      expect({ caller: callerReads(), assignable: assignableReads() }).toEqual({ caller: 1, assignable: 1 });

      // Another caller never gets the cached answer.
      await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(alice.id));
      expect(coreApi.calls(CORE.directory).filter((call) => call.url.searchParams.get('ids') === String(alice.id))).toHaveLength(1);

      const deleted = await request(app).delete('/calendar/events/5').set('Authorization', authorizationFor(admin.id));
      expect(deleted.status).toBe(204);
      await read();
      expect({ caller: callerReads(), assignable: assignableReads() }).toEqual({ caller: 2, assignable: 2 });
    });

    test('MAIR-525: a write authorizes its assignees on fresh directory data, not on the cache', async () => {
      mockCalendarApi({ details: [eventDetails(42, { members: [{ id: alice.id, validation_status: 'pending', participation: 'pending' }] })] });
      await request(app).get('/calendar/assignees').set('Authorization', authorizationFor(alice.id));
      const before = coreApi.calls(CORE.directory).length;

      const created = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Réunion', date: '2026-09-20', startTime: '10:00', endTime: '11:00' });

      expect(created.status).toBe(201);
      // The caller and the people of their groups are read again before the write.
      expect(coreApi.calls(CORE.directory).slice(before).map((call) => call.url.search)).toEqual(expect.arrayContaining([`?ids=${alice.id}`, '?group_ids=1']));
    });

    test('MAIR-525: GET /calendar/period answers the events only, normalized, without the assignable people', async () => {
      mockCalendarApi({
        list: [
          eventView(5, { members: [member(admin.id), member(alice.id)] }),
          eventView(6, { members: [member(alice.id, 'pending')] }),
        ],
      });

      const response = await request(app).get('/calendar/period?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/period', response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(response.body.events.map((event: { id: number; assigneeIds: string[] }) => [event.id, event.assigneeIds])).toEqual([
        [5, ['user-1', 'user-7']], [6, ['user-7']],
      ]);
      expect(response.body.events.every((event: object) => !('assignees' in event))).toBe(true);
      expect(Object.keys(response.body.users).sort()).toEqual(['user-1', 'user-7']);
      // Only the members' directory call: neither the caller's entry nor the assignable people, nor any event detail.
      expect(coreApi.calls(CORE.directory).map((call) => call.url.search)).toEqual([`?ids=${admin.id},${alice.id}`]);
      expect(upstreamSequence()).toEqual([calendarListed]);
    });

    test.each([
      ['no range', ''],
      ['a reversed range', '?from=2026-09-30&to=2026-09-01'],
      ['a malformed date', '?from=2026-9-1&to=2026-09-30'],
    ])('MAIR-525: GET /calendar/period refuses %s with 400 before any upstream call', async (_label, query) => {
      const response = await request(app).get(`/calendar/period${query}`).set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(400);
      expectBffContract('get', '/calendar/period', response);
      expect(mocks.flatMap((mock) => mock.requests)).toHaveLength(0);
    });

    test('GET /calendar/bootstrap without from/to uses the current Paris month', async () => {
      mockCalendarApi();
      const { from, to } = monthBounds(parisDate());

      const response = await request(app).get('/calendar/bootstrap').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      const [calendar] = calendarApi.calls(CALENDAR.calendar);
      expect(`${calendar.url.pathname}${calendar.url.search}`)
        .toBe(calendarApiUrls.getGetCalendarUrl({ start: wallClockToUtc(from, '00:00:00'), end: wallClockToUtc(to, '23:59:59') }));
    });

    test('GET /calendar/assignees returns the group scope from the directory alone (MAIR-525: no events read)', async () => {
      mockCalendarApi();

      const response = await request(app).get('/calendar/assignees?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(alice.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/calendar/assignees', response);
      // Core API checks the session (and its revocation) on the directory call: the events never changed the answer.
      expect(upstreamSequence()).toEqual([]);
      // Alice n'est ni Admin ni Maire : l'annuaire est restreint à ses groupes.
      expect(coreApi.calls(CORE.directory).map((call) => call.url.searchParams.get('group_ids'))).toContain('1');
      expect(response.body.map((assignee: { id: string }) => assignee.id)).toEqual(['user-1', 'user-7', 'user-3']);
    });
  });

  describe('writes', () => {
    test('POST /calendar/events sends contract-valid bodies to Calendar API and returns the created event', async () => {
      mockCalendarApi({ createdId: 42, details: [eventDetails(42, {
        name: 'Atelier',
        events_start_time: '2026-09-20T12:00:00Z',
        events_end_time: '2026-09-20T14:00:00Z',
        category: 'activity',
        location: 'Salle 2',
        recurrence: { frequency: 'weekly', interval: 2, ends_on: '2026-12-31' },
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'pending', participation: 'pending' }, { id: marie.id, validation_status: 'pending', participation: 'pending' }],
        approval_status: 'pending',
        permissions: { can_edit: true, can_delete: true, can_validate: false, can_respond: true },
      })] });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id)).send({
        title: 'Atelier', date: '20-09-2026', startTime: '14:00', endTime: '16:00', category: 'activity', location: 'Salle 2',
        assigneeIds: ['user-3'], recurrence: { frequency: 'weekly', interval: 2, endsOn: '2026-12-31' },
      });

      expect(response.status).toBe(201);
      expectBffContract('post', '/calendar/events', response);
      // One creation call carrying the members (MAIR-562), then the read of the created event.
      expect(upstreamSequence()).toEqual([called('POST', calendarApiUrls.getCreateEventUrl()), called('GET', calendarApiUrls.getGetEventUrl(42))]);
      // 14:00-16:00 typed in Paris (UTC+2 in September) is stored as 12:00Z-14:00Z.
      const { members, ...created } = calendarApi.calls(CALENDAR.events, 'POST')[0].body as { members: number[] };
      expect(created).toEqual({
        name: 'Atelier', description: null,
        events_start_time: '2026-09-20T12:00:00Z', events_end_time: '2026-09-20T14:00:00Z',
        category: 'activity', service: null, location: 'Salle 2',
        recurrence: { frequency: 'weekly', interval: 2, ends_on: '2026-12-31' },
        visibility: 'Public',
      });
      expect([...members].sort((a, b) => a - b)).toEqual([alice.id, marie.id].sort((a, b) => a - b));
      expect(calendarApi.calls(CALENDAR.members, 'POST')).toHaveLength(0);
      expect(response.body).toMatchObject({
        id: 42, title: 'Atelier', startTime: '14:00', endTime: '16:00', approvalStatus: 'pending', canDelete: true,
        recurrence: { frequency: 'weekly', interval: 2, endsOn: '2026-12-31' },
      });
    });

    test('POST /calendar/events rejects an invalid body before calling Calendar API', async () => {
      mockCalendarApi();

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send({ date: '2026-09-20' });

      expect(response.status).toBe(400);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test.each([
      { title: '<script>alert(1)</script>', date: '2026-09-20' },
      { title: 'Atelier', date: '2026-09-20', description: '<img src=x onerror=alert(1)>' },
      { title: 'Atelier', date: '2026-09-20', location: '<b>Mairie</b>' },
      { title: 'Atelier', date: '2026-09-20', service: '<i>culture</i>' },
    ])('POST /calendar/events refuses markup in a stored text before calling Calendar API (%#)', async (body) => {
      mockCalendarApi();

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send(body);

      expect(response.status).toBe(400);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test.each(['1 AND 1=2', 'x-1', 'user-1 ', '01x1'])('POST /calendar/events refuses the malformed assignee id %p with a 400', async (assigneeId) => {
      mockCalendarApi();

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Atelier', date: '2026-09-20', assigneeIds: [assigneeId] });

      expect(response.status).toBe(400);
      expectBffContract('post', '/calendar/events', response);
      expect(response.body.error.message).toBe('An assignee has an invalid id.');
      expect(calendarApi.requests).toHaveLength(0);
    });

    // MAIR-474: an unchecked date reached the time zone conversion, which threw, and the BFF answered 502.
    test.each([
      ['date', 'ZAP'], ['date', '2026-02-30'], ['date', '31-04-2026'], ['date', '0099-01-01'], ['date', '2026-09-20T10:00'],
      ['endDate', 'tomorrow'], ['startTime', '24:00'], ['endTime', '09:60'], ['startTime', '9:00'],
    ])('POST and PATCH /calendar/events refuse the %s %p with a 400 before any upstream call', async (field, value) => {
      mockCalendarApi();
      const body = { title: 'Atelier', date: '2026-09-20', [field]: value };

      const created = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id)).send(body);
      const patched = await request(app).patch('/calendar/events/101').set('Authorization', authorizationFor(alice.id)).send({ [field]: value });

      expect([created.status, patched.status]).toEqual([400, 400]);
      expectBffContract('post', '/calendar/events', created);
      expect(calendarApi.requests).toHaveLength(0);
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each(['2026-09-20', '20-09-2026', '20/09/2026', '2028-02-29'])('isCalendarDate accepts the real day %p', (value) => {
      expect(isCalendarDate(value)).toBe(true);
    });

    test('POST /calendar/events refuses an assignee outside the user scope without creating the event', async () => {
      mockCalendarApi();

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Atelier', date: '2026-09-20', assigneeIds: ['user-99'] });

      expect(response.status).toBe(403);
      expectBffContract('post', '/calendar/events', response);
      expect(response.body).toEqual({ error: { code: 'FORBIDDEN', message: 'This person is outside your assignment scope.', details: [] } });
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('PATCH /calendar/events/:id patches Calendar API then synchronizes members', async () => {
      mockCalendarApi({ details: [eventDetails(5, { members: [{ id: admin.id, validation_status: 'validated', participation: 'pending' }, { id: alice.id, validation_status: 'validated', participation: 'pending' }] })] });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(admin.id))
        .send({ title: 'Conseil municipal', startTime: '18:30', endTime: '20:00', assigneeIds: ['user-3'] });

      expect(response.status).toBe(200);
      expectBffContract('patch', '/calendar/events/5', response);
      const [patch] = calendarApi.calls(CALENDAR.event, 'PATCH');
      // Calendar API's PATCH names the dates events_start_time / events_end_time, like creation, and they are UTC.
      expect(patch.body).toEqual({
        name: 'Conseil municipal', description: 'Description 5',
        events_start_time: '2026-09-16T16:30:00Z', events_end_time: '2026-09-16T18:00:00Z',
        category: 'other', service: null, location: null, recurrence: null,
      });
      expect(calendarApi.calls(CALENDAR.member, 'DELETE').map((call) => call.url.pathname))
        .toEqual([calendarApiUrls.getRemoveEventMemberUrl(5, alice.id)]);
      expect(calendarApi.calls(CALENDAR.members, 'POST').map((call) => call.body)).toEqual([{ user_id: marie.id }]);
    });

    test('PATCH /calendar/events/:id forbids a user Calendar API does not allow to edit', async () => {
      mockCalendarApi({ details: [eventDetails(5, {
        created_by: admin.id,
        members: [{ id: admin.id, validation_status: 'validated', participation: 'pending' }, { id: alice.id, validation_status: 'validated', participation: 'pending' }],
        permissions: { can_edit: false, can_delete: false, can_validate: false, can_respond: true },
      })] });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(alice.id)).send({ title: 'Renommé' });

      expect(response.status).toBe(403);
      expectBffContract('patch', '/calendar/events/5', response);
      expect(response.body.error.code).toBe('FORBIDDEN');
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(5))]);
    });

    test('PATCH /calendar/events/:id refuses an assignee outside the user scope without modifying the event', async () => {
      mockCalendarApi({ details: [eventDetails(5, {
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'validated', participation: 'pending' }],
        permissions: { can_edit: true, can_delete: true, can_validate: false, can_respond: true },
      })] });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Renommé', startTime: '08:00', assigneeIds: ['user-99'] });

      expect(response.status).toBe(403);
      expectBffContract('patch', '/calendar/events/5', response);
      expect(response.body).toEqual({ error: { code: 'FORBIDDEN', message: 'This person is outside your assignment scope.', details: [] } });
      // Only the read that checked the rights: no PATCH, no member change.
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(5))]);
    });

    test('mair_562 POST /calendar/events relays a refused creation without any compensating DELETE', async () => {
      mockCalendarApi({ createdId: 42 });
      // Calendar API writes the event and its members in one transaction: a refused member creates nothing.
      calendarApi.on('post', CALENDAR.events, { status: 403, raw: 'Forbidden.', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Atelier', date: '2026-09-20', startTime: '14:00', endTime: '16:00', assigneeIds: ['user-3'] });

      expect(response.status).toBe(403);
      expectBffContract('post', '/calendar/events', response);
      expect(upstreamSequence()).toEqual([called('POST', calendarApiUrls.getCreateEventUrl())]);
    });

    test('mair_562 POST /calendar/events retries a rate-limited creation after its Retry-After', async () => {
      mockCalendarApi({ createdId: 42, details: [eventDetails(42, { created_by: alice.id })] });
      let attempts = 0;
      calendarApi.on('post', CALENDAR.events, () => (++attempts === 1
        ? { status: 429, raw: 'Too many requests', contentType: 'text/plain', headers: { 'Retry-After': '0' }, outOfContract: true }
        : { status: 201, body: postEventResult(42) }));

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Atelier', date: '2026-09-20', startTime: '14:00', endTime: '16:00' });

      expect(response.status).toBe(201);
      expect(attempts).toBe(2);
      expect(calendarApi.calls(CALENDAR.event, 'DELETE')).toHaveLength(0);
    });

    test('mair_562 a persistent Calendar API 429 is answered 429 with Retry-After, not 502', async () => {
      mockCalendarApi({ createdId: 42 });
      calendarApi.on('post', CALENDAR.events, { status: 429, raw: 'Too many requests', contentType: 'text/plain', headers: { 'Retry-After': '30' }, outOfContract: true });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(alice.id))
        .send({ title: 'Atelier', date: '2026-09-20', startTime: '14:00', endTime: '16:00' });

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('30');
      expectBffContract('post', '/calendar/events', response);
      // A Retry-After beyond the lib's 2 s budget is not waited for: one attempt, no event left to undo.
      expect(upstreamSequence()).toEqual([called('POST', calendarApiUrls.getCreateEventUrl())]);
    });

    // MAIR-290: the cause of an upstream 502 is the axios error, which holds the caller's Bearer token and the
    // request and response bodies. Whatever the BFF writes about the failure (JSON log lines on stdout, stderr,
    // console) describes it by its type and status, never by these values.
    test('MAIR-290 logs a Calendar API failure without the token, the event sent or the upstream body', async () => {
      mockCalendarApi();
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
      const authorization = authorizationFor(alice.id);
      calendarApi.on('post', CALENDAR.events, { status: 500, raw: 'Insert failed for jeanne.marker290@example.org', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/calendar/events').set('Authorization', authorization)
        .send({ title: 'Meet Jeanne Marker-290', description: 'Call 06 12 34 56 78', date: '2026-09-20', startTime: '14:00', endTime: '16:00', assigneeIds: ['user-3'] });

      expect(response.status).toBe(502);
      const written = [...stdout.map((line) => JSON.stringify(line)), ...stderr].join('\n');
      expect(written).toContain('502');
      for (const value of [authorization.replace(/^Bearer /, ''), 'Marker-290', '06 12 34 56 78', 'jeanne.marker290@example.org']) {
        expect(written).not.toContain(value);
      }
    });

    test.each(['abc', '1.5', '0', '-3'])('rejects the event id %s with 400 before calling Calendar API', async (id) => {
      mockCalendarApi();

      const responses = await Promise.all([
        request(app).patch(`/calendar/events/${id}`).set('Authorization', authorizationFor(admin.id)).send({ title: 'x' }),
        request(app).patch(`/calendar/events/${id}/approval`).set('Authorization', authorizationFor(admin.id)).send({ approvalStatus: 'approved' }),
        request(app).delete(`/calendar/events/${id}`).set('Authorization', authorizationFor(admin.id)),
      ]);

      expect(responses.map((response) => response.status)).toEqual([400, 400, 400]);
      expect(responses[0].body).toEqual({ error: { code: 'BAD_REQUEST', message: 'The event id must be a positive integer.', details: [] } });
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('PATCH /calendar/events/:id/approval lets the assigned responsible approve a pending event', async () => {
      mockCalendarApi({ details: [eventDetails(8, {
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'pending', participation: 'pending' }, { id: marie.id, validation_status: 'pending', participation: 'pending' }],
        approval_status: 'pending',
        permissions: { can_edit: true, can_delete: false, can_validate: true, can_respond: true },
      })] });

      const response = await request(app).patch('/calendar/events/8/approval').set('Authorization', authorizationFor(marie.id)).send({ approvalStatus: 'approved' });

      expect(response.status).toBe(200);
      expectBffContract('patch', '/calendar/events/8/approval', response);
      expect(calendarApi.calls(CALENDAR.validation, 'PATCH')[0].body).toEqual({ status: 'approved' });
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(8)), called('PATCH', calendarApiUrls.getUpdateEventValidationUrl(8)), called('GET', calendarApiUrls.getGetEventUrl(8))]);
    });

    // MAIR-537
    test('MAIR-537 PATCH /calendar/events/:id/approval forbids a caller who is not an assigned manager, without calling Calendar API to validate', async () => {
      mockCalendarApi({ details: [eventDetails(8, {
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'pending', participation: 'pending' }, { id: marie.id, validation_status: 'pending', participation: 'pending' }],
        approval_status: 'pending',
        permissions: { can_edit: true, can_delete: false, can_validate: false, can_respond: true },
      })] });

      const response = await request(app).patch('/calendar/events/8/approval').set('Authorization', authorizationFor(alice.id)).send({ approvalStatus: 'approved' });

      expect(response.status).toBe(403);
      expectBffContract('patch', '/calendar/events/8/approval', response);
      expect(response.body).toEqual({ error: { code: 'FORBIDDEN', message: 'Only an assigned manager of the group can approve this event.', details: [] } });
      expect(calendarApi.calls(CALENDAR.validation, 'PATCH')).toHaveLength(0);
    });

    test('MAIR-537 PATCH /calendar/events/:id/approval returns 404 for an event unknown to Calendar API', async () => {
      mockCalendarApi();

      const response = await request(app).patch('/calendar/events/404/approval').set('Authorization', authorizationFor(admin.id)).send({ approvalStatus: 'approved' });

      expect(response.status).toBe(404);
      expectBffContract('patch', '/calendar/events/404/approval', response);
      expect(calendarApi.calls(CALENDAR.validation, 'PATCH')).toHaveLength(0);
    });

    test.each([
      [500, 502, 'BAD_GATEWAY'],
      [403, 403, 'FORBIDDEN'],
      [404, 404, 'NOT_FOUND'],
      [409, 502, 'BAD_GATEWAY'],
    ])('MAIR-537 PATCH /calendar/events/:id/approval maps a Calendar API %i on the validation to %i, once and without its body', async (calendarStatus, status, code) => {
      mockCalendarApi({ details: [eventDetails(8, {
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'pending', participation: 'pending' }, { id: marie.id, validation_status: 'pending', participation: 'pending' }],
        approval_status: 'pending',
        permissions: { can_edit: true, can_delete: false, can_validate: true, can_respond: true },
      })] });
      calendarApi.on('patch', CALENDAR.validation, { status: calendarStatus, raw: 'internal detail event_members', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).patch('/calendar/events/8/approval').set('Authorization', authorizationFor(marie.id)).send({ approvalStatus: 'approved' });

      expect(response.status).toBe(status);
      expect(response.body.error.code).toBe(code);
      expect(JSON.stringify(response.body)).not.toContain('event_members');
      expect(calendarApi.calls(CALENDAR.validation, 'PATCH')).toHaveLength(1);
    });

    test('MAIR-1122 PUT /calendar/events/:id/participation records the answer and returns the event read again', async () => {
      mockCalendarApi({ details: [eventDetails(8, {
        created_by: alice.id,
        members: [member(alice.id, 'validated', 'accepted'), member(marie.id, 'validated', 'declined')],
        my_participation: 'declined',
      })] });

      const response = await request(app).put('/calendar/events/8/participation').set('Authorization', authorizationFor(marie.id)).send({ status: 'declined' });

      expect(response.status).toBe(200);
      expectBffContract('put', '/calendar/events/{id}/participation', response);
      expect(calendarApi.calls(CALENDAR.participation, 'PUT')[0].body).toEqual({ status: 'declined' });
      expect(calendarApi.calls(CALENDAR.participation, 'PUT')[0].headers.authorization).toBe(authorizationFor(marie.id));
      expect(upstreamSequence()).toEqual([called('PUT', calendarApiUrls.getUpdateParticipationUrl(8)), called('GET', calendarApiUrls.getGetEventUrl(8))]);
      expect(response.body).toMatchObject({ id: 8, myParticipation: 'declined', canRespond: true });
    });

    test('MAIR-1122 GET /calendar/events/:id and the period list carry the answer of the current user', async () => {
      mockCalendarApi({
        details: [eventDetails(5, { my_participation: 'pending' })],
        list: [eventView(5, { members: [member(admin.id, 'validated', 'pending')], my_participation: 'pending' }), eventView(6, { members: [] })],
      });

      const detail = await request(app).get('/calendar/events/5').set('Authorization', authorizationFor(admin.id));
      const list = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(detail.body).toMatchObject({ myParticipation: 'pending', canRespond: true });
      expect(list.status).toBe(200);
      expect(list.body.find((event: { id: number }) => event.id === 5)).toMatchObject({ myParticipation: 'pending' });
    });

    test('mair_1179 POST /calendar/events without visibility creates a public event', async () => {
      mockCalendarApi({ createdId: 42, details: [eventDetails(42, { visibility: 'Public' })] });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id))
        .send({ title: 'Atelier', date: '2026-09-20', startTime: '14:00', endTime: '16:00' });

      expect(response.status).toBe(201);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.calls(CALENDAR.events, 'POST')[0].body).toMatchObject({ visibility: 'Public' });
      expect(response.body.visibility).toBe('public');
    });

    test('mair_1179 POST /calendar/events with visibility private sends Private and answers the event private', async () => {
      mockCalendarApi({ createdId: 42, details: [eventDetails(42, { visibility: 'Private' })] });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id))
        .send({ title: 'Atelier', date: '2026-09-20', startTime: '14:00', endTime: '16:00', visibility: 'private' });

      expect(response.status).toBe(201);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.calls(CALENDAR.events, 'POST')[0].body).toMatchObject({ visibility: 'Private' });
      expect(response.body.visibility).toBe('private');
    });

    test.each([
      ['private', 'Public', 'Private'],
      ['public', 'Private', 'Public'],
    ] as const)('mair_1179 PATCH /calendar/events/:id switches the visibility to %s', async (visibility, current, sent) => {
      mockCalendarApi({ details: [eventDetails(5, { visibility: current })] });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(admin.id)).send({ visibility });

      expect(response.status).toBe(200);
      expectBffContract('patch', '/calendar/events/5', response);
      expect(calendarApi.calls(CALENDAR.event, 'PATCH')[0].body).toMatchObject({ visibility: sent });
    });

    test('mair_1179 PATCH /calendar/events/:id without visibility keeps the current one', async () => {
      mockCalendarApi({ details: [eventDetails(5, { visibility: 'Private' })] });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(admin.id)).send({ title: 'Renommé' });

      expect(response.status).toBe(200);
      // Absent, Calendar API keeps the stored visibility: the value read before the write is never sent back.
      const body = calendarApi.calls(CALENDAR.event, 'PATCH')[0].body as Record<string, unknown>;
      expect(body).toMatchObject({ name: 'Renommé' });
      expect(body).not.toHaveProperty('visibility');
      expect(response.body.visibility).toBe('private');
    });

    test.each([['secret'], ['Private'], [null]])('mair_1179 POST and PATCH /calendar/events refuse the visibility %p with a 400 before any upstream call', async (visibility) => {
      mockCalendarApi();

      const created = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id))
        .send({ title: 'Atelier', date: '2026-09-20', visibility });
      const patched = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(admin.id)).send({ visibility });

      expect([created.status, patched.status]).toEqual([400, 400]);
      expectBffContract('post', '/calendar/events', created);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('mair_1179 the detail, the list, the period and the bootstrap carry the visibility of each event', async () => {
      mockCalendarApi({
        details: [eventDetails(5, { visibility: 'Private' })],
        list: [eventView(5, { visibility: 'Private', members: [member(admin.id)] }), eventView(6, { visibility: 'Public', members: [member(admin.id)] })],
      });
      const auth = authorizationFor(admin.id);

      const detail = await request(app).get('/calendar/events/5').set('Authorization', auth);
      const list = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', auth);
      const period = await request(app).get('/calendar/period?from=2026-09-01&to=2026-09-30').set('Authorization', auth);
      const bootstrap = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', auth);

      expect(detail.body.visibility).toBe('private');
      const visibilities = (events: { id: number; visibility: string }[]) => events.map((event) => [event.id, event.visibility]);
      expect(visibilities(list.body)).toEqual([[5, 'private'], [6, 'public']]);
      expect(visibilities(period.body.events)).toEqual([[5, 'private'], [6, 'public']]);
      expect(visibilities(bootstrap.body.events)).toEqual([[5, 'private'], [6, 'public']]);
    });

    test('mair_1179 a public event lists in the calendar of an agent who is not invited, without any participation', async () => {
      // Calendar API answers the public events of the others with is_member false: they are visible to every agent.
      mockCalendarApi({ list: [
        eventView(7, { name: 'Cérémonie publique', visibility: 'Public', is_member: false, members: [member(admin.id)] }),
        eventView(8, { name: 'Ma réunion', visibility: 'Private', members: [member(alice.id)] }),
      ] });
      const auth = authorizationFor(alice.id);

      const list = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', auth);
      const period = await request(app).get('/calendar/period?from=2026-09-01&to=2026-09-30').set('Authorization', auth);
      const bootstrap = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', auth);

      for (const [response, route] of [[list, '/calendar/events'], [period, '/calendar/period'], [bootstrap, '/calendar/bootstrap']] as const) {
        expect(response.status).toBe(200);
        expectBffContract('get', route, response);
      }
      const listed = (events: { id: number; visibility: string; myParticipation?: string }[]) =>
        events.map((event) => [event.id, event.visibility, event.myParticipation ?? null]);
      expect(listed(list.body)).toEqual([[7, 'public', null], [8, 'private', null]]);
      expect(listed(period.body.events)).toEqual([[7, 'public', null], [8, 'private', null]]);
      expect(listed(bootstrap.body.events)).toEqual([[7, 'public', null], [8, 'private', null]]);
    });

    test('mair_1179 GET /calendar/events/:id relays the 403 Calendar API answers for a private event of someone else', async () => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.event, { status: 403, raw: 'Forbidden.', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/events/5').set('Authorization', authorizationFor(alice.id));

      expect(response.status).toBe(403);
      expectBffContract('get', '/calendar/events/{id}', response);
      expect(response.body.error.code).toBe('FORBIDDEN');
    });

    test('mair_1179 the BFF contract publishes visibility as public or private on events and write bodies', () => {
      const schemas = bffContract.document.components?.schemas ?? {};
      for (const name of ['CalendarEvent', 'CreateCalendarEventBody', 'UpdateCalendarEventBody']) {
        const { properties, required = [] } = schemas[name] as { properties: Record<string, { enum?: string[] }>; required?: string[] };
        expect(properties.visibility.enum).toEqual(['public', 'private']);
        // Optional on writes: public on creation, unchanged on update.
        expect(required).not.toContain('visibility');
      }
    });

    test.each([
      [{ status: 'maybe' }],
      [{ status: 'pending' }],
      [{ status: 'accepted', extra: true }],
      [{}],
    ])('MAIR-1122 PUT /calendar/events/:id/participation refuses %j without any upstream call', async (body) => {
      mockCalendarApi();

      const response = await request(app).put('/calendar/events/8/participation').set('Authorization', authorizationFor(marie.id)).send(body);

      expect(response.status).toBe(400);
      expectBffContract('put', '/calendar/events/{id}/participation', response);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test.each([
      [403, 403, 'FORBIDDEN'],
      [404, 404, 'NOT_FOUND'],
      [500, 502, 'BAD_GATEWAY'],
    ])('MAIR-1122 PUT /calendar/events/:id/participation maps a Calendar API %i to %i without its body', async (calendarStatus, status, code) => {
      mockCalendarApi({ details: [eventDetails(8)] });
      calendarApi.on('put', CALENDAR.participation, { status: calendarStatus, raw: 'internal detail event_members', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).put('/calendar/events/8/participation').set('Authorization', authorizationFor(alice.id)).send({ status: 'accepted' });

      expect(response.status).toBe(status);
      expect(response.body.error.code).toBe(code);
      expect(JSON.stringify(response.body)).not.toContain('event_members');
      expect(calendarApi.calls(CALENDAR.participation, 'PUT')).toHaveLength(1);
      expect(calendarApi.calls(CALENDAR.event, 'GET')).toHaveLength(0);
    });

    test('DELETE /calendar/events/:id lets the creator delete after Calendar API validated the session', async () => {
      mockCalendarApi({ details: [eventDetails(5)] });

      const response = await request(app).delete('/calendar/events/5').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(204);
      expectBffContract('delete', '/calendar/events/5', response);
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(5)), called('DELETE', calendarApiUrls.getDeleteEventUrl(5))]);
      expect(calendarApi.calls(CALENDAR.event, 'DELETE')[0].headers.authorization).toBe(authorizationFor(admin.id));
    });

    test('DELETE /calendar/events/:id forbids an assigned responsible who did not create the event', async () => {
      mockCalendarApi({ details: [eventDetails(5, {
        created_by: alice.id,
        members: [{ id: alice.id, validation_status: 'validated', participation: 'pending' }, { id: marie.id, validation_status: 'validated', participation: 'pending' }],
        permissions: { can_edit: true, can_delete: false, can_validate: false, can_respond: true },
      })] });

      const response = await request(app).delete('/calendar/events/5').set('Authorization', authorizationFor(marie.id));

      expect(response.status).toBe(403);
      expectBffContract('delete', '/calendar/events/5', response);
      expect(response.body.error.code).toBe('FORBIDDEN');
      expect(calendarApi.calls(CALENDAR.event, 'DELETE')).toHaveLength(0);
    });

    test('DELETE /calendar/events/:id returns 404 for an event unknown to Calendar API without deleting', async () => {
      mockCalendarApi();

      const response = await request(app).delete('/calendar/events/404').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(404);
      expectBffContract('delete', '/calendar/events/404', response);
      expect(response.body).toEqual({ error: { code: 'NOT_FOUND', message: 'Resource not found', details: [] } });
      expect(upstreamSequence()).toEqual([called('GET', calendarApiUrls.getGetEventUrl(404))]);
    });
  });

  describe('upstream failures', () => {
    test('propagates a Calendar API JWT rejection as 401, even when the directory read alongside succeeds', async () => {
      mockCalendarApi();
      // 401 produit par le JwtMiddleware de mairie360_api_lib (erreurs non typées par orval).
      calendarApi.on('get', CALENDAR.calendar, { status: 401, raw: 'Unauthorized', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(401);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Authentication required', details: [] } });
    });

    test.each([
      ['get', '/calendar/events?from=2026-09-01&to=2026-09-30', undefined],
      ['get', '/calendar/bootstrap', undefined],
      ['get', '/calendar/events/5', 'Bearer not-a-jwt'],
      ['get', '/calendar/assignees', undefined],
      ['post', '/calendar/events', 'Bearer not-a-jwt'],
      ['patch', '/calendar/events/5', 'Basic dXNlcjpwYXNz'],
      ['patch', '/calendar/events/5/approval', 'Bearer'],
      ['delete', '/calendar/events/5', undefined],
    ] as const)('answers %s %s without a usable session token with 401 before any upstream call', async (method, url, authorization) => {
      mockCalendarApi({ details: [eventDetails(5)] });

      let call = request(app)[method](url);
      if (authorization) call = call.set('Authorization', authorization);
      const response = await (method === 'get' || method === 'delete' ? call : call.send({ title: 'Atelier', date: '2026-09-20' }));

      expect(response.status).toBe(401);
      expectBffContract(method, url.split('?')[0], response);
      expect(response.body.error.code).toBe('UNAUTHORIZED');
      expect(calendarApi.requests).toHaveLength(0);
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each([
      ['/calendar/events?from=2026-09-01&to=2026-09-30', 401],
      ['/calendar/bootstrap', 401],
      ['/calendar/assignees', 401],
      ['/calendar/events/5', 401],
    ] as const)('never lets GET %s be cached, even when refused', async (url, status) => {
      const response = await request(app).get(url);

      expect(response.status).toBe(status);
      expect(response.headers['cache-control']).toBe('no-store');
    });

    test('forwards the caller session normalised to "Bearer <token>", whatever the scheme case', async () => {
      mockCalendarApi({ list: [] });
      const token = authorizationFor(admin.id).replace(/^Bearer /, '');

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', `bearer   ${token}`);

      expect(response.status).toBe(200);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(calendarApi.calls(CALENDAR.calendar, 'GET')[0].headers.authorization).toBe(`Bearer ${token}`);
    });

    test('refuses a Bearer token it cannot verify with a 401, without calling an upstream', async () => {
      mockCalendarApi();

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', 'Bearer not-a-jwt');

      expect(response.status).toBe(401);
      expectBffContract('get', '/calendar/events', response);
      expect(calendarApi.requests).toHaveLength(0);
      expect(coreApi.requests).toHaveLength(0);
    });

    test('relays the 401 of Calendar API for a well-signed token it refuses (revoked session)', async () => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.calendar, { status: 401, raw: 'Unauthorized', contentType: 'text/plain', outOfContract: true });

      const session = authorizationFor(admin.id);
      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', session);

      expect(response.status).toBe(401);
      expectBffContract('get', '/calendar/events', response);
      expect(calendarApi.calls(CALENDAR.calendar, 'GET')[0].headers.authorization).toBe(session);
    });

    test('ignores the accessToken cookie: only the Authorization header carries the session', async () => {
      mockCalendarApi();

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30')
        .set('Cookie', `accessToken=${authorizationFor(admin.id).replace(/^Bearer /, '')}`);

      expect(response.status).toBe(401);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('keeps the static categories and services public', async () => {
      const responses = await Promise.all([request(app).get('/calendar/categories'), request(app).get('/calendar/services')]);

      expect(responses.map((response) => response.status)).toEqual([200, 200]);
    });

    test('maps a Calendar API 400 to 400 without leaking the upstream body', async () => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.calendar, { status: 400, raw: 'Bad parameters', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(400);
      expectBffContract('get', '/calendar/events', response);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Invalid request', details: [] } });
    });

    test('maps a Calendar API 500 to 502 without leaking the upstream message', async () => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.calendar, { status: 500, raw: 'An error occurred while accessing the database.', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(502);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });

    test('maps a dropped Calendar API connection to 502', async () => {
      mockCalendarApi();
      calendarApi.on('post', CALENDAR.events, { dropConnection: true });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send({ title: 'Atelier', date: '2026-09-20' });

      expect(response.status).toBe(502);
      expectBffContract('post', '/calendar/events', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CALENDAR_API service is unavailable.', details: [] } });
    });

    test('names Core API when its connection drops', async () => {
      mockCalendarApi({ list: [eventView(5)], details: [eventDetails(5)] });
      captureLogs();
      coreApi.on('get', CORE.directory, { dropConnection: true });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(502);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CORE_API service is unavailable.', details: [] } });
    });

    test('retries an idempotent Calendar API read once after a transient 503', async () => {
      mockCalendarApi();
      let attempts = 0;
      calendarApi.on('get', CALENDAR.calendar, () => (++attempts === 1
        ? { status: 503, raw: 'Unavailable', contentType: 'text/plain', outOfContract: true }
        : { body: calendarResult([]) }));

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(200);
      expect(calendarApi.calls(CALENDAR.calendar, 'GET')).toHaveLength(2);
    });

    test('never retries a Calendar API write', async () => {
      mockCalendarApi();
      captureLogs();
      calendarApi.on('post', CALENDAR.events, { status: 503, raw: 'Unavailable', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send({ title: 'Atelier', date: '2026-09-20' });

      expect(response.status).toBe(502);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.calls(CALENDAR.events, 'POST')).toHaveLength(1);
    });

    test('maps a Core API directory failure to 502 without leaking its body', async () => {
      mockCalendarApi({ list: [eventView(5)], details: [eventDetails(5)] });
      captureLogs();
      coreApi.on('get', CORE.directory, {
        status: 500,
        raw: 'An error occurred while accessing the database.',
        contentType: 'text/plain',
        outOfContract: true,
      });

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(502);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
      expect(JSON.stringify(response.body)).not.toContain('database');
    });
  });

  describe('undeclared upstream statuses and the error envelope', () => {
    test.each([403, 404, 409])('maps a Calendar API %i that GET /calendar/events does not declare to 502', async (status) => {
      mockCalendarApi();
      calendarApi.on('get', CALENDAR.calendar, { status, raw: 'Refused', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(502);
      expectBffContract('get', '/calendar/events', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });

    test('maps a Calendar API 409 on PATCH /calendar/events/:id to 502', async () => {
      mockCalendarApi({ details: [eventDetails(5)] });
      calendarApi.on('patch', CALENDAR.event, { status: 409, raw: 'Conflict', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).patch('/calendar/events/5').set('Authorization', authorizationFor(admin.id)).send({ title: 'x' });

      expect(response.status).toBe(502);
      expectBffContract('patch', '/calendar/events/5', response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'Upstream service error', details: [] } });
    });

    test('keeps a declared Calendar API 403 on DELETE /calendar/events/:id with a generic message', async () => {
      mockCalendarApi({ details: [eventDetails(5)] });
      calendarApi.on('delete', CALENDAR.event, { status: 403, raw: 'Forbidden by policy', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).delete('/calendar/events/5').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(403);
      expectBffContract('delete', '/calendar/events/5', response);
      expect(response.body).toEqual({ error: { code: 'FORBIDDEN', message: 'Access denied', details: [] } });
    });

    test('answers the validation issues of an invalid body as details', async () => {
      mockCalendarApi();

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send({ date: '2026-09-20' });

      expect(response.status).toBe(400);
      expectBffContract('post', '/calendar/events', response);
      expect(response.body.error).toMatchObject({ code: 'BAD_REQUEST', message: 'Validation failed' });
      expect(response.body.error.details).toEqual(expect.arrayContaining([{ path: 'body.title', message: expect.any(String) }]));
    });

    test('answers an unexpected failure with a generic 500 that leaks nothing', async () => {
      mockCalendarApi();
      const logs = captureLogs();
      // A list without its events array makes the mapping throw a TypeError: a bug, not an upstream status.
      calendarApi.on('get', CALENDAR.calendar, { body: { events: null }, outOfContract: true });

      const response = await request(app).get('/calendar/events?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(500);
      expectBffContract('get', '/calendar/events', response);
      expect(response.body).toEqual({ error: { code: 'INTERNAL_ERROR', message: 'Internal server error', details: [] } });
      expect(logs).toEqual(
        expect.arrayContaining([
          expect.objectContaining({ level: 'ERROR', target: 'bff-mairie360', message: 'request failed', status: 500, request_id: response.headers['x-request-id'] }),
        ]),
      );
    });

    test('answers an unknown route with a 404 envelope', async () => {
      const response = await request(app).get('/calendar/unknown/route');

      expect(response.status).toBe(404);
      expect(response.body).toEqual({ error: { code: 'NOT_FOUND', message: 'Route not found', details: [] } });
    });

    test('answers an unparsable JSON body with a 400 envelope', async () => {
      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id))
        .set('Content-Type', 'application/json').send('{"title"');

      expect(response.status).toBe(400);
      expect(response.body).toEqual({ error: { code: 'BAD_REQUEST', message: 'Invalid request', details: [] } });
      expect(calendarApi.requests).toHaveLength(0);
    });
  });

  describe('upstream configuration', () => {
    afterEach(() => { jest.restoreAllMocks(); });

    test.each(['CALENDAR_API', 'CORE_API'])('answers 503 without calling the API whose %s_URL is missing', async (service) => {
      mockCalendarApi({ list: [eventView(5)], details: [eventDetails(5)] });
      captureLogs();
      delete process.env[`${service}_URL`];

      const response = await request(app).get('/calendar/bootstrap?from=2026-09-01&to=2026-09-30').set('Authorization', authorizationFor(admin.id));

      expect(response.status).toBe(503);
      expectBffContract('get', '/calendar/bootstrap', response);
      expect(response.body).toEqual({ error: { code: 'SERVICE_UNAVAILABLE', message: `The ${service} service is not configured.`, details: [] } });
      expect((service === 'CORE_API' ? coreApi : calendarApi).requests).toHaveLength(0);
    });

    test('never falls back to localhost: only the port configured, no URL, is a 503', async () => {
      mockCalendarApi();
      captureLogs();
      // The mock listens on localhost at CALENDAR_API_PORT: without CALENDAR_API_URL it must not be reached.
      delete process.env.CALENDAR_API_URL;

      const response = await request(app).post('/calendar/events').set('Authorization', authorizationFor(admin.id)).send({ title: 'Atelier', date: '2026-09-20' });

      expect(response.status).toBe(503);
      expectBffContract('post', '/calendar/events', response);
      expect(calendarApi.requests).toHaveLength(0);
    });

    test('answers 401 before 503 when the caller has no session', async () => {
      delete process.env.CALENDAR_API_URL;
      delete process.env.CORE_API_URL;

      const response = await request(app).delete('/calendar/events/5');

      expect(response.status).toBe(401);
      expectBffContract('delete', '/calendar/events/5', response);
    });
  });
});
