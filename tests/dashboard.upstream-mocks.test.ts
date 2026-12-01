import path from 'node:path';
import { readFileSync } from 'node:fs';
import request from 'supertest';
import app from '../src/app';
import { ContractMockServer, unreachableUrl, type MockReply } from './support/contract-mock-server';
import { OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract } from './support/orval-contract';
import type { EventView } from '@mairie360/mairie360-api-openapi/model';
import type { CatalogFormation } from '@mairie360/mairie360-api-openapi/model';
import type { ProjectListItemView, TaskListItemView } from '@mairie360/mairie360-api-openapi/model';
import {
  calendarApiUrls, calendarResult, catalogFormation, catalogResult, coreApiUrls, coreMe, corePreferences, elearningApiUrls, eventView, projectApiUrls,
  projectListItem, projectsResult, sessionToken, taskListItem, taskListResult,
} from './support/dashboard-fixtures';
import { captureLogs } from './support/logs';

// /dashboard/bootstrap tested against real HTTP servers simulating Core API, Project API, Calendar API and ELearning API: the
// dashboard reads the APIs, never another BFF (MAIR-525). Their contracts are rebuilt from the installed
// @mairie360/*-api-openapi packages (versions pinned in package.json): each mock refuses the routes and parameters
// absent from the upstream contract and validates its success answers. Errors are not typed by orval: every
// simulated error answer is marked `outOfContract`. Simulated bodies are typed by the generated models and the
// expected paths come from the URL helpers of the generated clients.

const coreApi = new ContractMockServer('CORE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const projectApi = new ContractMockServer('PROJECT_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const calendarApi = new ContractMockServer('CALENDAR_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const elearningApi = new ContractMockServer('ELEARNING_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const messageApi = new ContractMockServer('MESSAGE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const mocks = [coreApi, projectApi, calendarApi, elearningApi, messageApi];
// Templates of the upstream contracts (mock keys); the concrete expected paths come from the URL helpers.
const CORE = { me: '/api/v1/user/me/', preferences: '/api/v1/user/me/preferences/' } as const;
const PROJECT = { projects: '/api/v1/projects/', tasks: '/api/v1/tasks/' } as const;
const CALENDAR = { calendar: '/api/v1/calendar' } as const;
const ELEARNING = { catalog: '/api/v1/formations/catalog/' } as const;
const MESSAGE = { unread: '/api/v1/chats/unread/' } as const;
// Current contract of the BFF (documented statuses).
const dashboardContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));

// Session of user 2 signed with the test secret: verified by the BFF, forwarded unchanged upstream. It predates the
// `role` claim, so the roles come from Core's profile (read anyway for the first name).
const TOKEN = sessionToken(2);
const SESSION = `Bearer ${TOKEN}`;
const withClaims = (claims: object) => `Bearer ${sessionToken(2, undefined, undefined, claims)}`;
const DAY_MS = 86_400_000;
// Only Date is faked: the HTTP servers and supertest keep the real timers.
const REAL_TIMERS = ['nextTick', 'setImmediate', 'clearImmediate', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'queueMicrotask', 'hrtime', 'performance'] as const;
const at = (now: string) => jest.useFakeTimers({ now: new Date(now), doNotFake: [...REAL_TIMERS] });

beforeAll(async () => { await Promise.all(mocks.map((mock) => mock.start())); });
afterAll(async () => { await Promise.all(mocks.map((mock) => mock.stop())); });
beforeEach(() => {
  // The fixtures' events are in September 2026: the dashboard leaves out those already over (MAIR-563).
  at('2026-09-17T10:00:00Z');
  delete process.env.MAIRIE_NAME;
  for (const mock of mocks) {
    mock.reset();
    process.env[`${mock.service}_URL`] = mock.url;
    delete process.env[`${mock.service}_PORT`];
  }
});
afterEach(() => {
  jest.useRealTimers();
  expect(mocks.flatMap((mock) => mock.violations)).toEqual([]);
});

type Scenario = {
  projects?: ProjectListItemView[]; totalProjects?: number; tasks?: TaskListItemView[]; events?: EventView[];
  roles?: string[]; trainings?: CatalogFormation[]; unread?: number; onboarding?: boolean | null; delayMs?: number;
};
function mockUpstreams({ projects = [], totalProjects, tasks = [], events = [], roles = ['User'], trainings = [], unread = 0, onboarding = true, delayMs }: Scenario = {}) {
  coreApi.on('get', CORE.me, { body: coreMe({ roles, role: roles[0] ?? '' }), delayMs });
  coreApi.on('get', CORE.preferences, { body: corePreferences({ onboarding_completed: onboarding }), delayMs });
  // Like Core: the stored state after the update.
  coreApi.on('patch', CORE.preferences, ({ body }) => ({ body: corePreferences({ onboarding_completed: (body as { onboarding_completed?: boolean | null }).onboarding_completed ?? false }), delayMs }));
  projectApi.on('get', PROJECT.projects, { body: projectsResult(projects, totalProjects), delayMs });
  // Like Project API: the active tasks of every visible project (`tasks` holds those), `assigned_to` and `limit`.
  projectApi.on('get', PROJECT.tasks, ({ url }) => {
    const assignedTo = url.searchParams.get('assigned_to');
    const matching = tasks.filter((task) => assignedTo === null || task.assigned_to === Number(assignedTo));
    return { body: taskListResult(matching.slice(0, Number(url.searchParams.get('limit') ?? 100)), matching.length), delayMs };
  });
  calendarApi.on('get', CALENDAR.calendar, { body: calendarResult(events), delayMs });
  elearningApi.on('get', ELEARNING.catalog, { body: catalogResult(trainings), delayMs });
  messageApi.on('get', MESSAGE.unread, { body: { unread_count: unread, unread_chats: unread > 0 ? 1 : 0 }, delayMs });
}

const bootstrap = (authorization: string | null = SESSION) => {
  const call = request(app).get('/dashboard/bootstrap');
  return authorization === null ? call : call.set('Authorization', authorization);
};

function expectDashboardContract(response: request.Response) {
  const match = dashboardContract.match('get', '/dashboard/bootstrap')!;
  const { documented, schema } = dashboardContract.responseSchema(match, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema) expect(dashboardContract.validate(schema, response.body)).toEqual([]);
}

function expectOnboardingContract(response: request.Response) {
  const match = dashboardContract.match('put', '/dashboard/onboarding')!;
  const { documented, schema } = dashboardContract.responseSchema(match, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema) expect(dashboardContract.validate(schema, response.body)).toEqual([]);
}

const upstreamCalls = () => mocks.reduce((total, mock) => total + mock.requests.length, 0);
const textError = (status: number, raw = 'upstream detail'): MockReply => ({ status, raw, contentType: 'text/plain', outOfContract: true });
// The `start` / `end` of every Calendar API read, latest end last: the next 30 days always end on or after the month.
const calendarWindows = () => calendarApi.calls(CALENDAR.calendar)
  .map((call) => ({ start: call.url.searchParams.get('start')!, end: call.url.searchParams.get('end')! }))
  .sort((a, b) => a.end.localeCompare(b.end));

describe('GET /dashboard/bootstrap with contract-driven API mocks', () => {
  describe('nominal aggregation', () => {
    test('maps contract-valid API payloads to a response valid against the dashboard contract', async () => {
      const budget = projectListItem(42, { name: 'Budget participatif', status: 'Suspended', tasks_total: 4, tasks_completed: 2, due_date: '2026-12-01T00:00:00Z' });
      mockUpstreams({
        projects: [budget], totalProjects: 17,
        tasks: [taskListItem(2, { project_id: 7, project_name: 'Voirie', title: 'Validation', due_date: '2026-11-01T00:00:00Z', priority: 'Urgent', assigned_to: 2 })],
        // 07:00Z is 09:00 in Paris (CEST).
        events: [eventView(9, { name: 'Conseil', start: '2026-09-18T07:00:00Z', location: 'Mairie' })],
        trainings: [catalogFormation(5, 'InProgress', 1, 3, { name: 'Accueil du public' })],
        unread: 4,
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body).toEqual({
        userFirstName: 'Alice',
        projects: [{ id: 'project-42', title: 'Budget participatif', progress: 50, status: 'review', dueDate: '2026-12-01T00:00:00Z' }],
        // A task of a project beyond the shown ones keeps its own project.
        tasks: [{ id: 'task-2', title: 'Validation', dueDate: '2026-11-01T00:00:00Z', priority: 'high', completed: false, projectId: 'project-7' }],
        events: [{ id: 9, title: 'Conseil', date: '2026-09-18', startTime: '09:00', location: 'Mairie' }],
        // The fixture's event of 2026-09-18 is the only one of September (Calendar API answers both reads alike).
        metrics: { totalProjects: 17, eventsThisMonth: 1, eventsPeriod: { from: '2026-09-01', to: '2026-09-30' } },
        sources: { projects: 'available', tasks: 'available', calendar: 'available', trainings: 'available', messages: 'available' },
        userLastName: 'Martin',
        userRole: 'User',
        communeName: null,
        trainings: [{ id: 'training-5', title: 'Accueil du public', status: 'in-progress', completedModules: 1, totalModules: 3, progress: 33, dueDate: null }],
        unreadMessages: 4,
        onboardingCompleted: true,
      });
      expect(response.headers['cache-control']).toBe('no-store');
    });

    test('MAIR-525: calls only API operations, never another BFF, and forwards the session token', async () => {
      const project = projectListItem(1);
      mockUpstreams({ projects: [project] });

      await bootstrap();

      expect(coreApi.requests.map((call) => call.url.pathname).sort()).toEqual([coreApiUrls.getGetMeUrl(), coreApiUrls.getGetMyPreferencesUrl()].sort());
      expect(projectApi.requests.map((call) => call.url.pathname).sort())
        .toEqual([projectApiUrls.getGetProjectsUrl(), projectApiUrls.getGetTasksUrl()].sort());
      // The next 30 days and the current month.
      expect(calendarApi.requests.map((call) => call.url.pathname)).toEqual(Array(2).fill(calendarApiUrls.getGetCalendarUrl({ start: '', end: '' }).split('?')[0]));
      expect(elearningApi.requests.map((call) => call.url.pathname)).toEqual([elearningApiUrls.getGetMyCatalogUrl()]);
      for (const call of mocks.flatMap((mock) => mock.requests)) {
        expect(call.method).toBe('GET');
        expect(call.headers.authorization).toBe(SESSION);
        expect(call.headers.accept).toBe('application/json');
        expect(call.undeclaredQuery).toEqual([]);
      }

      const [page] = projectApi.calls(PROJECT.projects);
      expect(page.url.searchParams.get('limit')).toBe('6');
      // MAIR-557: the caller's first 8 active tasks; no status filter, so Project API leaves the completed ones out.
      const [tasks] = projectApi.calls(PROJECT.tasks);
      expect(Object.fromEntries(tasks.url.searchParams)).toEqual({ limit: '8', assigned_to: '2' });
      const windows = calendarWindows();
      const window = windows[windows.length - 1];
      const start = Date.parse(window.start);
      const end = Date.parse(window.end);
      // From 00:00:00 of today to 23:59:59 of today + 30, Paris time (a DST change shifts it by one hour).
      expect(Math.abs(end - start - (31 * DAY_MS - 1000))).toBeLessThanOrEqual(3_600_000);
    });

    test('MAIR-525/MAIR-557/MAIR-825/MAIR-1106/MAIR-1177/MAIR-1176: the profile, the projects, the tasks, the events, the month of events, the trainings, the unread total and the tour state start in one parallel wave', async () => {
      mockUpstreams({ projects: [projectListItem(1)] });
      // Each answer takes 80 ms: calls chained one after the other would arrive at least 80 ms apart.
      const arrivals: number[] = [];
      const slow = (body: unknown): MockReply => { arrivals.push(Date.now()); return { body, delayMs: 80 }; };
      coreApi.on('get', CORE.me, () => slow(coreMe()));
      projectApi.on('get', PROJECT.projects, () => slow(projectsResult([projectListItem(1)])));
      projectApi.on('get', PROJECT.tasks, () => slow(taskListResult([])));
      calendarApi.on('get', CALENDAR.calendar, () => slow(calendarResult([])));
      elearningApi.on('get', ELEARNING.catalog, () => slow(catalogResult([])));
      messageApi.on('get', MESSAGE.unread, () => slow({ unread_count: 0, unread_chats: 0 }));
      coreApi.on('get', CORE.preferences, () => slow(corePreferences()));

      // The role is in the token (MAIR-529): the tasks do not wait for Core's profile.
      const response = await bootstrap(withClaims({ role: 'User' }));

      expect(response.status).toBe(200);
      expect(arrivals).toHaveLength(8);
      expect(Math.max(...arrivals) - Math.min(...arrivals)).toBeLessThan(60);
    });

    test('MAIR-557: a token without the role claim reads the tasks once Core gave the roles', async () => {
      mockUpstreams({ roles: ['Responsable'], tasks: [taskListItem(1, { assigned_to: 3 })] });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      const [tasks] = projectApi.calls(PROJECT.tasks);
      expect(tasks.url.searchParams.has('assigned_to')).toBe(false);
      expect(response.body.tasks.map((task: { id: string }) => task.id)).toEqual(['task-1']);
    });

    test('MAIR-557: the number of API calls stays the same for 1, 6 and 100 visible projects', async () => {
      const count = async (visible: number) => {
        for (const mock of mocks) mock.reset();
        // Project API serves the first 6 (limit) and counts every visible project; each has 3 tasks of the caller.
        mockUpstreams({
          projects: Array.from({ length: Math.min(visible, 6) }, (_, i) => projectListItem(i + 1)), totalProjects: visible,
          tasks: Array.from({ length: visible * 3 }, (_, i) => taskListItem(i + 1, { project_id: Math.floor(i / 3) + 1, assigned_to: 2 })),
        });
        const response = await bootstrap();
        expect(response.body.metrics.totalProjects).toBe(visible);
        expect(response.body.tasks).toHaveLength(Math.min(visible * 3, 8));
        return upstreamCalls();
      };

      // Profile, projects, tasks, events, month of events, trainings, unread messages and tour state: one call each, whatever the number of projects.
      expect(await count(1)).toBe(8);
      expect(await count(6)).toBe(8);
      expect(await count(100)).toBe(8);
    });

    test.each([
      // 00:30 in Paris (CEST, UTC+2) is still 22:30 the day before in UTC; April ends on the 30th.
      ['summer time', '2026-03-31T22:30:00Z', '2026-03-31T22:00:00Z', '2026-05-01T21:59:59Z', '2026-04-30T21:59:59Z'],
      // 00:15 in Paris (CET, UTC+1) is still 23:15 the day before in UTC, across a year boundary: January has 31 days.
      ['winter time', '2026-12-31T23:15:00Z', '2026-12-31T23:00:00Z', '2027-01-31T22:59:59Z', '2027-01-31T22:59:59Z'],
    ])('asks Calendar API for the next 30 days and the current month of the Europe/Paris calendar (%s)', async (_label, now, start, end, monthEnd) => {
      at(now);
      try {
        mockUpstreams();

        const response = await bootstrap();

        expect(response.status).toBe(200);
        // On the 1st, the month and the next 30 days start together.
        expect(calendarWindows()).toEqual([{ start, end: monthEnd }, { start, end }]);
      } finally {
        jest.useRealTimers();
      }
    });

    test('MAIR-557: shows the tasks soonest due first, capped at 8, tagged with their project', async () => {
      const tasks = Array.from({ length: 10 }, (_, index) =>
        taskListItem(index + 1, { project_id: (index % 3) + 1, assigned_to: 2, due_date: `2026-10-${String(index + 10)}T00:00:00Z` }));
      mockUpstreams({ projects: [projectListItem(1)], tasks });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(projectApi.calls(PROJECT.tasks)).toHaveLength(1);
      expect(response.body.tasks.map((task: { id: string; projectId: string }) => `${task.projectId}:${task.id}`)).toEqual([
        'project-1:task-1', 'project-2:task-2', 'project-3:task-3', 'project-1:task-4', 'project-2:task-5', 'project-3:task-6',
        'project-1:task-7', 'project-2:task-8',
      ]);
    });

    test.each([
      ['an agent (roles from Core)', SESSION, ['User'], ['task-1']],
      ['a Responsable (roles from Core)', SESSION, ['Responsable'], ['task-1', 'task-2', 'task-3']],
      ['an admin (role in the token, MAIR-529)', withClaims({ role: 'admin' }), ['User'], ['task-1', 'task-2', 'task-3']],
      ['an agent (role in the token) whom Core calls admin', withClaims({ role: 'User' }), ['admin'], ['task-1']],
      ['an agent (empty role in the token, roles from Core)', withClaims({ role: '' }), ['User'], ['task-1']],
      ['an agent whose token only has a `roles` claim (ignored)', withClaims({ roles: ['admin'] }), ['User'], ['task-1']],
    ])('shows %s the tasks BFF Project would show them', async (_label, authorization, coreRoles, expected) => {
      const project = projectListItem(1);
      mockUpstreams({
        projects: [project], roles: coreRoles,
        tasks: [taskListItem(1, { assigned_to: 2 }), taskListItem(2, { assigned_to: 3 }), taskListItem(3)],
      });

      const response = await bootstrap(authorization);

      expect(response.status).toBe(200);
      expect(response.body.tasks.map((task: { id: string }) => task.id)).toEqual(expected);
    });

    test('MAIR-563: sorts the tasks of several projects by due date, those without one last', async () => {
      // Out of order on purpose: the dashboard sorts them whatever the order Project API answers.
      mockUpstreams({
        tasks: [
          taskListItem(1, { project_id: 1, assigned_to: 2, due_date: null }),
          taskListItem(2, { project_id: 2, assigned_to: 2, due_date: '2026-11-03T00:00:00Z' }),
          taskListItem(3, { project_id: 3, assigned_to: 2, due_date: '2026-10-01T00:00:00Z' }),
          taskListItem(4, { project_id: 1, assigned_to: 2, due_date: '2026-10-20T00:00:00Z' }),
        ],
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expect(response.body.tasks.map((task: { id: string; projectId: string }) => `${task.projectId}:${task.id}`))
        .toEqual(['project-3:task-3', 'project-1:task-4', 'project-2:task-2', 'project-1:task-1']);
    });

    test('MAIR-563: shows a weekly event started in the past at its next occurrence and leaves out finished events', async () => {
      at('2026-10-14T10:00:00Z'); // Wednesday, 12:00 in Paris
      mockUpstreams({
        events: [
          // Every Thursday since 2026-10-01, 09:00-10:00 in Paris: Calendar API lists it with its first day.
          eventView(1, { name: 'Permanence', start: '2026-10-01T07:00:00Z', end: '2026-10-01T08:00:00Z', recurrence: { frequency: 'weekly', interval: 1 } }),
          // One-off, this morning: over.
          eventView(2, { start: '2026-10-14T07:00:00Z', end: '2026-10-14T08:00:00Z' }),
          // One-off, this evening.
          eventView(3, { start: '2026-10-14T16:00:00Z', end: '2026-10-14T17:00:00Z' }),
          // Weekly series that ended yesterday.
          eventView(4, { start: '2026-09-01T07:00:00Z', end: '2026-09-01T08:00:00Z', recurrence: { frequency: 'weekly', interval: 1, ends_on: '2026-10-13' } }),
        ],
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.events).toEqual([
        { id: 3, title: 'Événement 3', date: '2026-10-14', startTime: '18:00' },
        { id: 1, title: 'Permanence', date: '2026-10-15', startTime: '09:00' },
      ]);
    });

    test('sorts events by Paris date then start time, caps them at 6', async () => {
      const events = [
        eventView(1, { start: '2026-09-25T12:00:00Z' }),
        eventView(2, { start: '2026-09-20T16:00:00Z' }),
        eventView(3, { start: '2026-09-19T22:30:00Z' }), // 00:30 on Sept 20 in Paris
        eventView(4, { start: '2026-09-20T06:30:00Z' }),
        eventView(5, { start: '2026-10-01T08:00:00Z' }),
        eventView(6, { start: '2026-09-22T07:00:00Z' }),
        eventView(7, { start: '2026-10-10T07:00:00Z' }),
      ];
      mockUpstreams({ events });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.events.map((event: { id: number }) => event.id)).toEqual([3, 4, 2, 6, 1, 5]);
      expect(response.body.events[0]).toMatchObject({ date: '2026-09-20', startTime: '00:30' });
    });

    test('an empty project page and no task yield available empty sections', async () => {
      mockUpstreams({ projects: [], totalProjects: 0 });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body).toMatchObject({ projects: [], tasks: [], events: [], metrics: { totalProjects: 0 } });
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'available', calendar: 'available', trainings: 'available', messages: 'available' });
    });
  });

  describe('MAIR-825 Dashboard V2: role, last name, commune and trainings', () => {
    test.each([
      ["the profile's role (Core, one role per user)", SESSION, 'Responsable', 'Responsable'],
      ["the profile's role, even when the token carries another one", withClaims({ role: 'User' }), 'Maire', 'Maire'],
      ["the token's role claim when the profile has none (MAIR-529)", withClaims({ role: 'Admin' }), '', 'Admin'],
      ['null when neither the profile nor the token has a role', SESSION, '', null],
      ['null when both roles are empty strings', withClaims({ role: '' }), '', null],
    ])('userRole is %s', async (_label, authorization, coreRole, expected) => {
      mockUpstreams();
      coreApi.on('get', CORE.me, { body: coreMe({ role: coreRole, roles: coreRole ? [coreRole] : [] }) });

      const response = await bootstrap(authorization);

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.userRole).toBe(expected);
    });

    test('userLastName is the last name of the Core profile, an empty string when it is empty', async () => {
      mockUpstreams();
      coreApi.on('get', CORE.me, { body: coreMe({ first_name: 'Jeanne', last_name: 'Dupont' }) });
      const named = await bootstrap();
      expect(named.status).toBe(200);
      expect({ first: named.body.userFirstName, last: named.body.userLastName }).toEqual({ first: 'Jeanne', last: 'Dupont' });

      coreApi.on('get', CORE.me, { body: coreMe({ last_name: '' }) });
      const unnamed = await bootstrap();
      expect(unnamed.status).toBe(200);
      expectDashboardContract(unnamed);
      expect(unnamed.body.userLastName).toBe('');
    });

    test.each([
      ['set', 'Saint-Denis', 'Saint-Denis'],
      ['set with spaces around (trimmed)', '  Mairie de Lyon  ', 'Mairie de Lyon'],
      ['empty', '', null],
      ['blank', '   ', null],
      ['unset', undefined, null],
    ])('communeName comes from MAIRIE_NAME (%s)', async (_label, value, expected) => {
      if (value !== undefined) process.env.MAIRIE_NAME = value;
      mockUpstreams();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.communeName).toBe(expected);
    });

    test('maps the ELearning catalog: unfinished first (in progress, then to do), then done, capped at 3', async () => {
      mockUpstreams({
        trainings: [
          catalogFormation(1, 'Completed', 2, 2, { name: 'RGPD' }),
          catalogFormation(2, 'NotStarted', 0, 4, { name: 'Accueil' }),
          catalogFormation(3, 'Error', 1, 2),
          catalogFormation(4, 'InProgress', 2, 3, { name: 'Urbanisme' }),
          catalogFormation(5, 'NotStarted', 0, 0, { name: 'Sans module' }),
          catalogFormation(6, 'InProgress', 0, 0, { name: 'En cours sans module' }),
        ],
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.sources.trainings).toBe('available');
      expect(response.body.trainings).toEqual([
        { id: 'training-4', title: 'Urbanisme', status: 'in-progress', completedModules: 2, totalModules: 3, progress: 67, dueDate: null },
        { id: 'training-6', title: 'En cours sans module', status: 'in-progress', completedModules: 0, totalModules: 0, progress: 0, dueDate: null },
        { id: 'training-2', title: 'Accueil', status: 'todo', completedModules: 0, totalModules: 4, progress: 0, dueDate: null },
      ]);
    });

    test('shows the done trainings after the others, at 100 %, and skips the `Error` ones', async () => {
      mockUpstreams({
        trainings: [
          catalogFormation(1, 'Completed', 1, 2, { name: 'Terminée' }),
          catalogFormation(2, 'Error', 0, 1),
          catalogFormation(3, 'NotStarted', 0, 1, { name: 'À faire' }),
        ],
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.trainings).toEqual([
        { id: 'training-3', title: 'À faire', status: 'todo', completedModules: 0, totalModules: 1, progress: 0, dueDate: null },
        { id: 'training-1', title: 'Terminée', status: 'done', completedModules: 1, totalModules: 2, progress: 100, dueDate: null },
      ]);
    });

    test('MAIR-1110: relays the deadline as dueDate and sorts each status group soonest due first, none last', async () => {
      mockUpstreams({
        trainings: [
          catalogFormation(1, 'InProgress', 1, 2, { name: 'Sans échéance' }),
          catalogFormation(2, 'InProgress', 1, 2, { name: 'Décembre', deadline: '2026-12-15' }),
          catalogFormation(3, 'InProgress', 1, 2, { name: 'Octobre', deadline: '2026-10-01' }),
          catalogFormation(4, 'NotStarted', 0, 2, { name: 'À faire bientôt', deadline: '2026-09-20' }),
        ],
      });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      // In progress before to do whatever the dates; inside, the soonest deadline first, none last; capped at 3.
      expect(response.body.trainings.map((t: { id: string; dueDate: string | null }) => [t.id, t.dueDate])).toEqual([
        ['training-3', '2026-10-01'],
        ['training-2', '2026-12-15'],
        ['training-1', null],
      ]);
    });

    test.each([['not-a-date'], ['2026-02-30'], ['15/12/2026'], ['2026-12-15T00:00:00Z'], ['']])(
      'MAIR-1110: an unusable deadline %p is relayed as no due date', async (deadline) => {
        mockUpstreams({ trainings: [catalogFormation(1, 'InProgress', 1, 2, { deadline })] });

        const response = await bootstrap();

        expect(response.status).toBe(200);
        expectDashboardContract(response);
        expect(response.body.trainings[0].dueDate).toBeNull();
      },
    );

    test('no training yields an available empty section', async () => {
      mockUpstreams();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expect(response.body.trainings).toEqual([]);
      expect(response.body.sources.trainings).toBe('available');
    });

    test.each<[string, () => Promise<void> | void]>([
      ['a 500', () => { elearningApi.on('get', ELEARNING.catalog, textError(500, 'Erreur serveur')); }],
      ['an undeclared 403', () => { elearningApi.on('get', ELEARNING.catalog, textError(403, 'Interdit')); }],
      ['a body without the formation list', () => { elearningApi.on('get', ELEARNING.catalog, { body: { total: 1 }, outOfContract: true }); }],
      ['an unreachable ELearning API', async () => { process.env.ELEARNING_API_URL = await unreachableUrl(); }],
      ['ELEARNING_API_URL not configured', () => { delete process.env.ELEARNING_API_URL; }],
      ['an invalid ELEARNING_API_URL', () => { process.env.ELEARNING_API_URL = 'http://bad host'; }],
    ])('%s from ELearning API marks only the trainings unavailable', async (_label, override) => {
      mockUpstreams({ projects: [projectListItem(1)], events: [eventView(1)], trainings: [catalogFormation(1, 'InProgress', 1, 2)] });
      await override();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.trainings).toEqual([]);
      expect(response.body.projects).toHaveLength(1);
      expect(response.body.events).toHaveLength(1);
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'available', calendar: 'available', trainings: 'unavailable', messages: 'available' });
    });

    test('ELEARNING_API_URL not configured calls no ELearning API and keeps the other calls', async () => {
      mockUpstreams();
      delete process.env.ELEARNING_API_URL;

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expect(elearningApi.requests).toHaveLength(0);
      expect(upstreamCalls()).toBe(7);
    });
  });

  describe('MAIR-1106 unread messages for the Messagerie badge', () => {
    test("relays the caller's unread total from Message API with the session", async () => {
      mockUpstreams({ unread: 12 });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.unreadMessages).toBe(12);
      expect(response.body.sources.messages).toBe('available');
      const [call] = messageApi.calls(MESSAGE.unread);
      expect(call.headers.authorization).toBe(SESSION);
    });

    test('no unread message is an available 0, not an unavailable badge', async () => {
      mockUpstreams();

      const response = await bootstrap();

      expect(response.body.unreadMessages).toBe(0);
      expect(response.body.sources.messages).toBe('available');
    });

    test.each([
      ['a 500', () => { messageApi.on('get', MESSAGE.unread, textError(500, 'Erreur serveur')); }],
      ['an undeclared 403', () => { messageApi.on('get', MESSAGE.unread, textError(403, 'Interdit')); }],
      ['a body without the count', () => { messageApi.on('get', MESSAGE.unread, { body: { total: 3 }, outOfContract: true }); }],
      ['a negative count', () => { messageApi.on('get', MESSAGE.unread, { body: { unread_count: -1, unread_chats: 0 }, outOfContract: true }); }],
      ['an unreachable Message API', async () => { process.env.MESSAGE_API_URL = await unreachableUrl(); }],
      ['MESSAGE_API_URL not configured', () => { delete process.env.MESSAGE_API_URL; }],
      ['an invalid MESSAGE_API_URL', () => { process.env.MESSAGE_API_URL = 'http://bad host'; }],
    ])('%s from Message API leaves the badge out and keeps every other section', async (_label, override) => {
      mockUpstreams({ projects: [projectListItem(1)], events: [eventView(1)], trainings: [catalogFormation(1, 'InProgress', 1, 2)], unread: 5 });
      await override();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.unreadMessages).toBeNull();
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'available', calendar: 'available', trainings: 'available', messages: 'unavailable' });
      expect(response.body.projects).toHaveLength(1);
      expect(response.body.trainings).toHaveLength(1);
    });
  });

  describe('MAIR-1176 welcome tour state', () => {
    test.each([
      ['a new account (false in Core)', false, false],
      ['a tour already done', true, true],
      ['an empty state', null, false],
    ])('relays %s as onboardingCompleted with the session', async (_label, stored, expected) => {
      mockUpstreams({ onboarding: stored });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.onboardingCompleted).toBe(expected);
      const [call] = coreApi.calls(CORE.preferences);
      expect(call.headers.authorization).toBe(SESSION);
    });

    test.each([
      ['a 500', () => { coreApi.on('get', CORE.preferences, textError(500, 'Erreur serveur')); }],
      ['a 429', () => { coreApi.on('get', CORE.preferences, { ...textError(429, 'Too many requests'), headers: { 'Retry-After': '30' } }); }],
      ['a body that is not JSON', () => { coreApi.on('get', CORE.preferences, { raw: '<html>proxy error</html>', outOfContract: true }); }],
      ['a tour state of the wrong type', () => { coreApi.on('get', CORE.preferences, { body: { onboarding_completed: 'yes' }, outOfContract: true }); }],
    ])('%s from Core preferences gives a null tour state, never a 502, and keeps every other section', async (_label, override) => {
      mockUpstreams({ projects: [projectListItem(1)], events: [eventView(1)], onboarding: false });
      override();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.onboardingCompleted).toBeNull();
      expect(response.body.userFirstName).toBe('Alice');
      expect(response.body.projects).toHaveLength(1);
      expect(response.body.sources.projects).toBe('available');
    });

    test('a 401 from Core preferences fails the whole answer like any refused session', async () => {
      mockUpstreams();
      coreApi.on('get', CORE.preferences, textError(401, 'Jeton expiré'));

      const response = await bootstrap();

      expect(response.status).toBe(401);
      expectDashboardContract(response);
    });

    test('PUT /dashboard/onboarding relays `true` to Core preferences with the session and answers 204', async () => {
      mockUpstreams({ onboarding: false });

      const response = await request(app).put('/dashboard/onboarding').set('Authorization', SESSION);

      expect(response.status).toBe(204);
      expect(response.text).toBe('');
      expectOnboardingContract(response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(coreApi.requests).toHaveLength(1);
      const [call] = coreApi.calls(CORE.preferences);
      expect(call.method).toBe('PATCH');
      expect(call.headers.authorization).toBe(SESSION);
      // Only the tour state: the other preferences stay as the user saved them.
      expect(call.body).toEqual({ onboarding_completed: true });
    });

    test('PUT /dashboard/onboarding twice answers 204 twice (idempotent)', async () => {
      mockUpstreams({ onboarding: false });

      const first = await request(app).put('/dashboard/onboarding').set('Authorization', SESSION);
      const second = await request(app).put('/dashboard/onboarding').set('Authorization', SESSION);

      expect([first.status, second.status]).toEqual([204, 204]);
      expect(coreApi.calls(CORE.preferences).map((call) => call.body)).toEqual([{ onboarding_completed: true }, { onboarding_completed: true }]);
    });

    test('PUT /dashboard/onboarding without a session is refused with 401 before calling Core', async () => {
      mockUpstreams();

      const response = await request(app).put('/dashboard/onboarding');

      expect(response.status).toBe(401);
      expectOnboardingContract(response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Invalid session.', details: [] } });
      expect(upstreamCalls()).toBe(0);
    });

    test.each<[string, () => Promise<void> | void, number]>([
      ['a refused session', () => { coreApi.on('patch', CORE.preferences, textError(401, 'Jeton expiré')); }, 401],
      ['a server error', () => { coreApi.on('patch', CORE.preferences, textError(500, 'Upstream secret detail')); }, 502],
      ['an unreachable Core API', async () => { process.env.CORE_API_URL = await unreachableUrl(); }, 502],
      ['Core API not configured', () => { delete process.env.CORE_API_URL; }, 503],
    ])('PUT /dashboard/onboarding maps %s to %i without relaying the upstream body', async (_label, override, status) => {
      mockUpstreams();
      await override();

      const response = await request(app).put('/dashboard/onboarding').set('Authorization', SESSION);

      expect(response.status).toBe(status);
      expectOnboardingContract(response);
      expect(JSON.stringify(response.body)).not.toMatch(/secret/);
    });
  });

  describe('session and upstream configuration', () => {
    test.each([
      ['no Authorization header', null],
      ['a non Bearer scheme', 'Basic dXNlcjpwYXNz'],
      ['an empty Bearer token', 'Bearer '],
    ])('rejects %s with 401 before calling any upstream', async (_label, authorization) => {
      mockUpstreams();

      const response = await bootstrap(authorization);

      expect(response.status).toBe(401);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Invalid session.', details: [] } });
      expect(upstreamCalls()).toBe(0);
    });

    test.each([
      ['an accessToken cookie', { Cookie: `accessToken=${TOKEN}` }],
      ['a session cookie', { Cookie: `session=${TOKEN}` }],
      ['an x-session-token header', { 'x-session-token': TOKEN }],
    ])('ignores %s: only the Bearer header is a session (401, no upstream call, not cached)', async (_label, headers) => {
      mockUpstreams();

      const response = await request(app).get('/dashboard/bootstrap').set(headers);

      expect(response.status).toBe(401);
      expectDashboardContract(response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(upstreamCalls()).toBe(0);
    });

    test('refuses an unknown /dashboard path without a session with 401 before routing', async () => {
      const response = await request(app).get('/dashboard/unknown');

      expect(response.status).toBe(401);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(upstreamCalls()).toBe(0);
    });

    test('forwards the token normalised to `Bearer <token>` whatever the scheme case and spacing', async () => {
      mockUpstreams();

      const response = await bootstrap(`bearer   ${TOKEN}`);

      expect(response.status).toBe(200);
      const forwarded = mocks.flatMap((mock) => mock.requests).map((call) => call.headers.authorization);
      expect(forwarded.length).toBeGreaterThan(0);
      expect(new Set(forwarded)).toEqual(new Set([SESSION]));
    });

    test.each([
      ['Core API', () => coreApi.on('get', CORE.me, textError(401, 'Jeton expiré'))],
      ['Project API', () => projectApi.on('get', PROJECT.projects, textError(401, 'Jeton expiré'))],
      ['the Project API task list', () => projectApi.on('get', PROJECT.tasks, textError(401, 'Jeton expiré'))],
      ['Calendar API', () => calendarApi.on('get', CALENDAR.calendar, textError(401, 'Jeton expiré'))],
      ['ELearning API (MAIR-825)', () => elearningApi.on('get', ELEARNING.catalog, textError(401, 'Jeton expiré'))],
      ['Message API (MAIR-1106)', () => messageApi.on('get', MESSAGE.unread, textError(401, 'Jeton expiré'))],
    ])('propagates a 401 from %s even when the other sources succeed', async (_label, override) => {
      mockUpstreams({ projects: [projectListItem(1)] });
      override();

      const response = await bootstrap();

      expect(response.status).toBe(401);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'UNAUTHORIZED', message: 'Authentication required', details: [] } });
    });

    test('returns 502 when Core API is unreachable', async () => {
      mockUpstreams();
      process.env.CORE_API_URL = await unreachableUrl();

      const response = await bootstrap();

      expect(response.status).toBe(502);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message: 'The CORE_API service is unavailable.', details: [] } });
    });

    test.each<[string, MockReply, string]>([
      ['a body that is not JSON', { raw: '<html>proxy error</html>', outOfContract: true }, 'The CORE_API answer is invalid.'],
      ['a profile without first name', { body: { unexpected: true }, outOfContract: true }, 'The CORE_API answer is invalid.'],
      ['a server error', textError(500, 'boom'), 'Upstream service error'],
      ['an undeclared 403', textError(403, 'Upstream secret detail'), 'Upstream service error'],
      ['an undeclared 404', textError(404, 'Upstream secret detail'), 'Upstream service error'],
    ])('maps %s from Core /user/me to 502 without relaying its body', async (_label, reply, message) => {
      mockUpstreams();
      coreApi.on('get', CORE.me, reply);

      const response = await bootstrap();

      expect(response.status).toBe(502);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'BAD_GATEWAY', message, details: [] } });
      expect(JSON.stringify(response.body)).not.toMatch(/boom|secret/);
    });

    // MAIR-290: the cause of an upstream 502 is the axios error, which holds the caller's Bearer token and the
    // upstream body. Whatever the BFF writes (JSON log lines on stdout, stderr, console) about the failure describes
    // it by its type and status, never by these values, nor by the query string of the request.
    test('MAIR-290 logs an upstream failure without the token, the query string or the upstream body', async () => {
      mockUpstreams();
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
      coreApi.on('get', CORE.me, textError(500, 'Profile of Jeanne Marker-290 failed'));

      const response = await request(app).get('/dashboard/bootstrap?search=jeanne.marker290%40example.org').set('Authorization', SESSION);

      expect(response.status).toBe(502);
      expectDashboardContract(response);
      const written = [...stdout.map((line) => JSON.stringify(line)), ...stderr].join('\n');
      expect(written).toContain('502');
      for (const value of [TOKEN, 'Marker-290', 'jeanne.marker290']) {
        expect(written).not.toContain(value);
      }
    });

    test('mair_562 a persistent Core 429 on /user/me is answered 429 with Retry-After, not 502', async () => {
      mockUpstreams();
      coreApi.on('get', CORE.me, { ...textError(429, 'Too many requests'), headers: { 'Retry-After': '30' } });

      const response = await bootstrap();

      expect(response.status).toBe(429);
      expect(response.headers['retry-after']).toBe('30');
      expectDashboardContract(response);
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

    test('returns 503 when Core API is not configured', async () => {
      mockUpstreams();
      delete process.env.CORE_API_URL;

      const response = await bootstrap();

      expect(response.status).toBe(503);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'SERVICE_UNAVAILABLE', message: 'The CORE_API service is not configured.', details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test.each([
      ['an invalid URL', { CORE_API_URL: 'http://bad host' }],
      ['an invalid port', { CORE_API_URL: 'core-api', CORE_API_PORT: '99999' }],
    ])('returns 503 when Core API has %s', async (_label, env) => {
      mockUpstreams();
      Object.assign(process.env, env);

      const response = await bootstrap();

      expect(response.status).toBe(503);
      expectDashboardContract(response);
      expect(response.body).toEqual({ error: { code: 'SERVICE_UNAVAILABLE', message: 'The CORE_API service is misconfigured.', details: [] } });
      expect(coreApi.requests).toHaveLength(0);
    });

    test('still answers 401 first when no upstream is configured', async () => {
      for (const mock of mocks) delete process.env[`${mock.service}_URL`];

      const response = await bootstrap(null);

      expect(response.status).toBe(401);
    });

    test('builds upstream URLs from a scheme-less host and the *_PORT variables', async () => {
      mockUpstreams();
      for (const mock of mocks) {
        const url = new URL(mock.url);
        process.env[`${mock.service}_URL`] = url.hostname;
        process.env[`${mock.service}_PORT`] = url.port;
      }

      const response = await bootstrap();

      expect(response.status).toBe(200);
      // Core: the profile and the welcome tour state; Calendar: the next 30 days and the month.
      expect(mocks.map((mock) => mock.requests.length)).toEqual([2, 2, 2, 1, 1]);
    });
  });

  describe('degraded sources', () => {
    test('MAIR-557: a 500 from Project API /projects marks only the projects unavailable', async () => {
      mockUpstreams({ events: [eventView(1)], tasks: [taskListItem(1, { assigned_to: 2 })] });
      projectApi.on('get', PROJECT.projects, textError(500, 'Erreur serveur'));

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body).toMatchObject({ projects: [], metrics: { totalProjects: null } });
      expect(response.body.tasks).toHaveLength(1);
      expect(response.body.events).toHaveLength(1);
      expect(response.body.sources).toEqual({ projects: 'unavailable', tasks: 'available', calendar: 'available', trainings: 'available', messages: 'available' });
    });

    test.each([500, 502])('a %i from Calendar API marks only the calendar unavailable', async (status) => {
      mockUpstreams({ projects: [projectListItem(1)], tasks: [taskListItem(1, { assigned_to: 2 })] });
      calendarApi.on('get', CALENDAR.calendar, textError(status));

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.events).toEqual([]);
      expect(response.body.metrics.eventsThisMonth).toBeNull();
      expect(response.body.projects).toHaveLength(1);
      expect(response.body.tasks).toHaveLength(1);
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'available', calendar: 'unavailable', trainings: 'available', messages: 'available' });
    });

    test('MAIR-537 an unreachable Project API degrades projects and tasks instead of failing', async () => {
      mockUpstreams({ events: [eventView(1)] });
      process.env.PROJECT_API_URL = await unreachableUrl();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.events).toHaveLength(1);
      expect(response.body.sources).toEqual({ projects: 'unavailable', tasks: 'unavailable', calendar: 'available', trainings: 'available', messages: 'available' });
    });

    test.each([
      ['PROJECT_API_URL', { projects: 'unavailable', tasks: 'unavailable', calendar: 'available', trainings: 'available', messages: 'available' }],
      ['CALENDAR_API_URL', { projects: 'available', tasks: 'available', calendar: 'unavailable', trainings: 'available', messages: 'available' }],
    ])('MAIR-537 %s not configured degrades only its sections, never an empty 200 pretending they are available', async (variable, sources) => {
      mockUpstreams({ projects: [projectListItem(1)] });
      delete process.env[variable];

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.sources).toEqual(sources);
    });

    test('an unreachable Calendar API degrades the calendar section instead of failing', async () => {
      mockUpstreams({ projects: [projectListItem(1)] });
      process.env.CALENDAR_API_URL = await unreachableUrl();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'available', calendar: 'unavailable', trainings: 'available', messages: 'available' });
    });

    test.each<[string, MockReply]>([
      ['a 500', textError(500, 'Erreur serveur')],
      ['a body without the task list', { body: { total: 3 }, outOfContract: true }],
    ])('MAIR-557: %s from Project API /tasks marks only the tasks unavailable', async (_label, reply) => {
      mockUpstreams({ projects: [projectListItem(1)], events: [eventView(1)] });
      projectApi.on('get', PROJECT.tasks, reply);

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.tasks).toEqual([]);
      expect(response.body.projects).toHaveLength(1);
      expect(response.body.sources).toEqual({ projects: 'available', tasks: 'unavailable', calendar: 'available', trainings: 'available', messages: 'available' });
    });

    test('a payload rejected by the dashboard parser degrades the section without inventing data', async () => {
      mockUpstreams();
      projectApi.on('get', PROJECT.projects, { body: { projects: [{ id: 42 }] }, outOfContract: true });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body).toMatchObject({ projects: [], tasks: [], metrics: { totalProjects: null } });
      expect(response.body.sources).toEqual({ projects: 'unavailable', tasks: 'available', calendar: 'available', trainings: 'available', messages: 'available' });
    });

    test('skips an unusable calendar event but keeps the calendar available', async () => {
      mockUpstreams();
      calendarApi.on('get', CALENDAR.calendar, { body: { events: [eventView(1), { name: 'Sans identifiant' }] }, outOfContract: true });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.events.map((event: { id: number }) => event.id)).toEqual([1]);
      expect(response.body.sources.calendar).toBe('available');
    });

    test('a calendar payload whose events field is not a list marks the calendar unavailable', async () => {
      mockUpstreams();
      calendarApi.on('get', CALENDAR.calendar, { body: { events: 'none' }, outOfContract: true });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.sources.calendar).toBe('unavailable');
    });
  });

  describe('MAIR-1177 events of the current month', () => {
    // 09:00-10:00 in Paris on `date` (`utc` is that hour in UTC: 08 in winter time, 07 in summer time).
    const at9 = (id: number, date: string, utc = '07', recurrence: EventView['recurrence'] = null) =>
      eventView(id, { start: `${date}T${utc}:00:00Z`, end: `${date}T${utc}:30:00Z`, recurrence });
    // Calendar API answers the month read (end on the last day of the month) with `month`, the next 30 days with `next`.
    const byWindow = (monthEnd: string, month: MockReply, next: MockReply = { body: calendarResult([]) }) =>
      calendarApi.on('get', CALENDAR.calendar, ({ url }) => (url.searchParams.get('end') === monthEnd ? month : next));

    test('MAIR-1177 counts the occurrences starting in the month, recurring ones expanded, past ones included', async () => {
      mockUpstreams();
      byWindow('2026-09-30T21:59:59Z', { body: calendarResult([
        // Past one-off event of the month: counted, like the month view of the calendar.
        at9(1, '2026-09-02'),
        // Every Monday since August: 7, 14, 21 and 28 September.
        at9(2, '2026-08-03', '07', { frequency: 'weekly', interval: 1 }),
        // Every 10 days from the 25th of August, up to the 24th of September: 4 and 14 September (24 is excluded by the ends_on of the 23rd).
        at9(3, '2026-08-25', '07', { frequency: 'daily', interval: 10, ends_on: '2026-09-23' }),
        // Monthly on the 31st: September has none.
        at9(4, '2026-08-31', '07', { frequency: 'monthly', interval: 1 }),
        // Started at the end of August, still running in September: its start is not in the month.
        eventView(5, { start: '2026-08-31T07:00:00Z', end: '2026-09-02T07:00:00Z' }),
        // Unusable events: skipped (no id, an end or a start that is not an instant).
        { name: 'Sans identifiant' } as unknown as EventView,
        { ...at9(6, '2026-09-10', '07', { frequency: 'monthly', interval: 1 }), end: 'invalid' },
        { ...at9(7, '2026-09-11'), start: 'not a date' },
      ]), outOfContract: true });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.metrics).toEqual({ totalProjects: 0, eventsThisMonth: 7, eventsPeriod: { from: '2026-09-01', to: '2026-09-30' } });
      expect(response.body.sources.calendar).toBe('available');
    });

    test.each([
      // Summer time starts on 29 March 2026: the month starts at 23:00Z the day before and ends at 21:59:59Z.
      ['a month starting in winter time and ending in summer time', '2026-03-15T12:00:00Z', '2026-02-28T23:00:00Z', '2026-03-31T21:59:59Z', '2026-03-01', '2026-03-31',
        // Mondays at 09:00 in Paris: 08:00Z in winter time, the series keeps 09:00 Paris after the change (2, 9, 16, 23, 30).
        [at9(1, '2026-03-02', '08', { frequency: 'weekly', interval: 1 }),
          // 00:30 in Paris on the 1st (23:30Z the day before) and 23:30 on the 31st (21:30Z): both in March.
          eventView(2, { start: '2026-02-28T23:30:00Z', end: '2026-02-28T23:45:00Z' }), eventView(3, { start: '2026-03-31T21:30:00Z', end: '2026-03-31T21:45:00Z' }),
          // 00:30 in Paris on 1 April (22:30Z on 31 March) and 23:30 on 28 February (22:30Z): outside March.
          eventView(4, { start: '2026-03-31T22:30:00Z', end: '2026-03-31T22:45:00Z' }), eventView(5, { start: '2026-02-28T22:30:00Z', end: '2026-02-28T22:45:00Z' })],
        7],
      // Winter time is back on 25 October 2026.
      ['a month starting in summer time and ending in winter time', '2026-10-31T22:30:00Z', '2026-09-30T22:00:00Z', '2026-10-31T22:59:59Z', '2026-10-01', '2026-10-31',
        // Every day of October at 09:00 in Paris.
        [at9(1, '2026-10-01', '07', { frequency: 'daily', interval: 1 })],
        31],
    ])('MAIR-1177 reads and counts the Europe/Paris month across a DST change: %s', async (_label, now, start, end, from, to, events, count) => {
      at(now);
      try {
        mockUpstreams();
        byWindow(end, { body: calendarResult(events) });

        const response = await bootstrap();

        expect(response.status).toBe(200);
        expectDashboardContract(response);
        expect(calendarWindows()[0]).toEqual({ start, end });
        expect(response.body.metrics).toMatchObject({ eventsThisMonth: count, eventsPeriod: { from, to } });
      } finally {
        jest.useRealTimers();
      }
    });

    test.each<[string, MockReply]>([
      ['a 500', textError(500, 'Erreur serveur')],
      ['a body without the event list', { body: { events: 'none' }, outOfContract: true }],
    ])('MAIR-1177 %s on the month read hides only the count, never a 502', async (_label, reply) => {
      mockUpstreams();
      byWindow('2026-09-30T21:59:59Z', reply, { body: calendarResult([eventView(1)]) });

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.metrics).toEqual({ totalProjects: 0, eventsThisMonth: null, eventsPeriod: { from: '2026-09-01', to: '2026-09-30' } });
      expect(response.body.events.map((event: { id: number }) => event.id)).toEqual([1]);
      expect(response.body.sources.calendar).toBe('available');
    });

    test('MAIR-1177 an unreachable Calendar API gives a null count with the period, never a 502', async () => {
      mockUpstreams({ projects: [projectListItem(1)], totalProjects: 3 });
      process.env.CALENDAR_API_URL = await unreachableUrl();

      const response = await bootstrap();

      expect(response.status).toBe(200);
      expectDashboardContract(response);
      expect(response.body.metrics).toEqual({ totalProjects: 3, eventsThisMonth: null, eventsPeriod: { from: '2026-09-01', to: '2026-09-30' } });
    });

    test('MAIR-1177 a 401 on the month read alone fails the whole answer', async () => {
      mockUpstreams();
      byWindow('2026-09-30T21:59:59Z', textError(401, 'Jeton expiré'));

      const response = await bootstrap();

      expect(response.status).toBe(401);
      expectDashboardContract(response);
    });
  });
});
