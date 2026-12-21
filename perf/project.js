import http from 'k6/http';
import { check } from 'k6';
import { jwtOf } from '/perf/tokens.js';

// ---------------------------------------------------------------------------
// Project module of the k6 load test: one handler per operation of /projects, /projects-page, /project-templates and
// /project-groups, composed by /load-test.js (which owns the coverage gate, the scenarios and the thresholds).
//
// Each `crud` iteration works on a project, a task, a milestone and a template of its own (`prepare`, removed by
// `cleanup`); the GET handlers read the volume seeded by init-perf.sql, as seeded agents and Responsables.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the handlers build their URLs with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// The tokens of the seeded callers come from /perf/tokens.js (one shared copy for the whole run).
const ADMIN_ID = __ENV.PERF_ADMIN_ID || '1';
const DUE_DATE = '2030-12-31T00:00:00Z';

// Rows of init-perf.sql.
const AGENTS = { first: 100001, count: 2000 };
// Projects 1000..5999 of init-perf.sql, all visible to the Admin.
const SEEDED_PROJECTS = 5000;
const MANAGERS = { first: 103001, count: 100 };
// Responsables whose team (agents 100001..100300) belongs to the hot project 12.
const HOT_MANAGERS = 15;
const HOT_PROJECT_ID = 'project-12';
const HOT_TASK_ID = 'task-87';
// Seeded agents of init-perf.sql added to the working project (MAIR-1088): one by prepare(), whose role PATCH
// changes, one by POST .../members, removed by DELETE .../members/{userId}.
const WORKING_MEMBER_ID = AGENTS.first;
const DISPOSABLE_MEMBER_ID = AGENTS.first + 1;

// State of the current `crud` iteration (module scope is per VU in k6).
let state = {};

function bearer(token) {
  return { Authorization: `Bearer ${token}` };
}

const randomInt = (max) => Math.floor(Math.random() * max);
const callerTokens = {};

/**
 * `Authorization` header of seeded user `id` (one token per user and VU), with the role init-perf.sql gives them:
 * the BFF reads the caller's role from the token (MAIR-529), as Core signs it.
 */
function callerAuth(id) {
  if (!callerTokens[id]) callerTokens[id] = bearer(jwtOf(id));
  return callerTokens[id];
}

const randomAgent = () => callerAuth(AGENTS.first + randomInt(AGENTS.count));
const randomManager = () => callerAuth(MANAGERS.first + randomInt(MANAGERS.count));
const randomHotManager = () => callerAuth(MANAGERS.first + randomInt(HOT_MANAGERS));

function unique(prefix) {
  return `${prefix} ${__VU}-${__ITER}-${Date.now()}`;
}

function need(value, what) {
  if (value === undefined || value === null) {
    throw new Error(`${what} is missing, an earlier step of this iteration failed`);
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

function projectBody(title) {
  return {
    title,
    description: 'Project created by the k6 load test',
    status: 'todo',
    priority: 'medium',
    responsibleId: `user-${ADMIN_ID}`,
    assigneeIds: [`user-${ADMIN_ID}`],
    labels: ['perf'],
    dueDate: DUE_DATE,
    // Group 4 of init-test.sql, the administrator alone: every project needs a group.
    groupId: 'group-4',
  };
}

function taskBody(title) {
  return {
    title,
    status: 'todo',
    priority: 'low',
    responsibleId: `user-${ADMIN_ID}`,
    assigneeIds: [`user-${ADMIN_ID}`],
    labels: ['perf'],
    dueDate: DUE_DATE,
  };
}

/** Every category of a status holds at least one status (Project API keeps one per category). */
function coversEveryCategory(statuses) {
  return ['todo', 'in-progress', 'done'].every((category) => (statuses || []).some((s) => s.category === category));
}

function templateBody(name) {
  return {
    name,
    description: 'Template created by the k6 load test',
    statuses: [
      { name: 'À faire', color: '#64748B', category: 'todo' },
      { name: 'En cours', color: '#D97706', category: 'in-progress' },
      { name: 'Terminé', color: '#16A34A', category: 'done' },
    ],
  };
}

export const handlers = {
  // --- Projects (writes as admin: only Admin/Maire/Responsable manage projects) ---
  // `review`, not `done`: Project API makes a closed project read-only (409), and the handlers after this one write to the
  // working project.
  'PATCH /projects/{projectId}/close': ({ request, data }) =>
    check(request({ path: { projectId: need(state.projectId, 'working project') }, body: { status: 'review' }, headers: data.admin }), {
      'close project 200': (r) => r.status === 200,
    }),
  // Disposable project, removed by DELETE /projects/{projectId}.
  'POST /projects': ({ request, data }) => {
    const res = request({ body: projectBody(unique('k6 disposable project')), headers: data.admin });
    check(res, { 'create project 201': (r) => r.status === 201 });
    state.disposableProjectId = ((json(res) || {}).project || {}).id;
  },
  // Disposable task of the working project, removed by DELETE /projects/{projectId}/tasks/{taskId}.
  'POST /projects/{projectId}/tasks': ({ request, data }) => {
    const res = request({
      path: { projectId: need(state.projectId, 'working project') },
      body: taskBody(unique('k6 disposable task')),
      headers: data.admin,
    });
    check(res, { 'create task 201': (r) => r.status === 201 });
    state.disposableTaskId = (json(res) || {}).id;
  },
  // The hot project, read by a Responsable who sees it through their team.
  // The hot project lists its active tasks only; its 1 800 archived ones count as done (MAIR-502).
  'GET /projects/{projectId}': ({ request }) =>
    check(request({ path: { projectId: HOT_PROJECT_ID }, headers: randomHotManager() }), {
      'project 200': (r) => r.status === 200,
      'project reads the hot project tasks': (r) =>
        r.status === 200 && r.json('taskItems').length > 0 && r.json('project.tasks.total') >= 2000
        && r.json('project.tasks.completed') >= 1800,
    }),
  'GET /projects/{projectId}/archived-tasks': ({ request }) =>
    check(request({
      path: { projectId: HOT_PROJECT_ID },
      query: { page: 1 + Math.floor(Math.random() * 90), limit: 20 },
      headers: randomHotManager(),
    }), {
      'archived tasks 200': (r) => r.status === 200,
      'archived tasks read the hot project': (r) =>
        r.status === 200 && r.json('pagination.total') >= 1800 && r.json('tasks').length === 20,
    }),
  'DELETE /projects/{projectId}': ({ request, data }) =>
    check(request({ path: { projectId: need(state.disposableProjectId, 'disposable project') }, headers: data.admin }), {
      'delete project 204': (r) => r.status === 204,
    }),
  'PATCH /projects/{projectId}': ({ request, data }) =>
    check(
      request({
        path: { projectId: need(state.projectId, 'working project') },
        // MAIR-1085: the budget, in cents of euro, is part of the update.
        body: { title: unique('k6 patched project'), priority: 'high', budgetVoted: 1250000, budgetCommitted: 430000 },
        headers: data.admin,
      }),
      {
        'patch project 200': (r) => r.status === 200,
        'patch project stores the budget': (r) => r.status === 200 && r.json('project.budgetVoted') === 1250000,
      },
    ),
  'DELETE /projects/{projectId}/tasks/{taskId}': ({ request, data }) =>
    check(
      request({
        path: { projectId: need(state.projectId, 'working project'), taskId: need(state.disposableTaskId, 'disposable task') },
        headers: data.admin,
      }),
      { 'delete task 204': (r) => r.status === 204 },
    ),
  'PATCH /projects/{projectId}/tasks/{taskId}': ({ request, data }) =>
    check(
      request({
        path: { projectId: need(state.projectId, 'working project'), taskId: need(state.taskId, 'working task') },
        // MAIR-1087: the start date, before the due date of taskBody().
        body: { title: unique('k6 patched task'), priority: 'high', startDate: '2030-12-01' },
        headers: data.admin,
      }),
      {
        'patch task 200': (r) => r.status === 200,
        'patch task plans its start': (r) => r.status === 200 && String(r.json('startDate')).startsWith('2030-12-01'),
      },
    ),
  // The duplicate is deleted by cleanup().
  'POST /projects/{projectId}/duplicate': ({ request, data }) => {
    const res = request({ path: { projectId: need(state.projectId, 'working project') }, headers: data.admin });
    check(res, { 'duplicate project 201': (r) => r.status === 201 });
    state.duplicateProjectId = ((json(res) || {}).project || {}).id;
  },
  'PATCH /projects/{projectId}/tasks/{taskId}/status': ({ request, data }) =>
    check(
      request({
        path: { projectId: need(state.projectId, 'working project'), taskId: need(state.taskId, 'working task') },
        body: { status: 'in-progress' },
        headers: data.admin,
      }),
      { 'task status 200': (r) => r.status === 200 },
    ),
  // A third of the calls each as the Admin (any page of the 5 000 projects), a Responsable and an agent.
  // As the Admin (any of the 250 pages of 20 of the 5 000 seeded projects, or the high-priority projects in
  // progress matching a search), a Responsable or an agent. Project API filters, pages and counts (MAIR-474):
  // the summary, the Kanban counts and the pagination must agree.
  'GET /projects-page': ({ request, data }) => {
    const caller = randomInt(3);
    const filtered = caller === 0 && randomInt(2) === 0;
    const query = filtered
      ? { view: 'kanban', page: 1, limit: 20, status: 'in-progress', priority: 'high', q: `perf project ${randomInt(50)}` }
      : { view: 'kanban', page: caller === 0 ? 1 + randomInt(250) : 1, limit: 20 };
    const res = request({ query, headers: caller === 0 ? data.admin : caller === 1 ? randomManager() : randomAgent() });
    check(res, {
      'projects-page 200': (r) => r.status === 200,
      'projects-page reads the seed': (r) =>
        r.status === 200 && r.json('projects').length > 0
        && (caller !== 0 || filtered || r.json('pagination.total') >= SEEDED_PROJECTS),
      'projects-page counts agree': (r) => r.status === 200 && consistentPage(r.json()),
    });
  },
  // MAIR-1495: the pending tasks across projects, as a Responsable (every task of the visible projects) or an agent
  // (their own). Project API pages and counts them: the page never holds more than the limit.
  'GET /projects-tasks': ({ request }) =>
    check(request({ query: { page: 1, limit: 20 }, headers: randomInt(2) === 0 ? randomManager() : randomAgent() }), {
      'projects-tasks 200': (r) => r.status === 200,
      'projects-tasks page agrees with its pagination': (r) =>
        r.status === 200 && r.json('tasks').length <= 20 && r.json('pagination.total') >= r.json('tasks').length,
    }),
  // Admin token: user 2 is a member of project-1 but Project API only shows a task's
  // collaboration to its assignees and to the global roles.
  'GET /projects/{projectId}/tasks/{taskId}/collaboration': ({ request, data }) =>
    check(request({ path: { projectId: HOT_PROJECT_ID, taskId: HOT_TASK_ID }, headers: data.admin }), {
      'collaboration 200': (r) => r.status === 200,
      'collaboration reads the hot feeds': (r) =>
        r.status === 200 && r.json('comments').length > 0 && r.json('history').length > 0,
    }),
  'POST /projects/{projectId}/tasks/{taskId}/comments': ({ request, data }) =>
    check(
      request({
        path: { projectId: need(state.projectId, 'working project'), taskId: need(state.taskId, 'working task') },
        body: { message: 'Comment posted by the k6 load test' },
        headers: data.admin,
      }),
      { 'comment 201': (r) => r.status === 201 },
    ),

  // --- Task statuses of a project (MAIR-566) ---
  // The hot project's statuses, copied from the default template: one per category at least, and every one of its
  // 2 000 tasks (archived ones included) counted in a status.
  'GET /projects/{projectId}/statuses': ({ request }) =>
    check(request({ path: { projectId: HOT_PROJECT_ID }, headers: randomHotManager() }), {
      'statuses 200': (r) => r.status === 200,
      'statuses read the hot project': (r) => r.status === 200 && coversEveryCategory(r.json('statuses'))
        && r.json('statuses').reduce((total, s) => total + s.taskCount, 0) >= 2000,
    }),
  // Disposable status of the working project (no task), removed by DELETE .../statuses/{statusId}. The answer lists
  // every status of the project: one of the template's is kept as the working status PATCH renames.
  'POST /projects/{projectId}/statuses': ({ request, data }) => {
    const name = unique('k6 disposable status');
    const res = request({
      path: { projectId: need(state.projectId, 'working project') },
      body: { name, color: '#2563EB', category: 'todo' },
      headers: data.admin,
    });
    const statuses = (json(res) || {}).statuses || [];
    const created = statuses.find((s) => s.name === name);
    check(res, {
      'create status 201': (r) => r.status === 201,
      'create status lists it': () => created !== undefined,
    });
    state.disposableStatusId = (created || {}).id;
    state.statusId = (statuses.find((s) => created === undefined || s.id !== created.id) || {}).id;
  },
  // The disposable status holds no task and its category keeps the template's status: no moveTo, no 409.
  'DELETE /projects/{projectId}/statuses/{statusId}': ({ request, data }) => {
    const statusId = need(state.disposableStatusId, 'disposable status');
    check(request({ path: { projectId: need(state.projectId, 'working project'), statusId }, headers: data.admin }), {
      'delete status 200': (r) => r.status === 200,
      'delete status removes it': (r) => r.status === 200 && r.json('statuses').every((s) => s.id !== statusId),
    });
  },
  // Renames and recolours a status of the working project, deleted with it by cleanup().
  'PATCH /projects/{projectId}/statuses/{statusId}': ({ request, data }) => {
    const name = unique('k6 renamed status');
    const statusId = need(state.statusId, 'working status');
    check(request({
      path: { projectId: need(state.projectId, 'working project'), statusId },
      body: { name, color: '#16A34A' },
      headers: data.admin,
    }), {
      'patch status 200': (r) => r.status === 200,
      'patch status renames it': (r) => r.status === 200
        && r.json('statuses').some((s) => s.id === statusId && s.name === name && s.color.toUpperCase() === '#16A34A'),
    });
  },

  // --- Activity, comments and bulk deletion (MAIR-1089) ---
  // The hot project's activity: the 1 000 history entries of its task 87 at least, read by a Responsable who sees it.
  'GET /projects/{projectId}/activity': ({ request }) =>
    check(request({ path: { projectId: HOT_PROJECT_ID }, query: { page: 1 + randomInt(10), limit: 50 }, headers: randomHotManager() }), {
      'activity 200': (r) => r.status === 200,
      'activity reads the hot project': (r) => r.status === 200 && r.json('items').length === 50 && r.json('pagination.total') >= 1000,
    }),
  'POST /projects/{projectId}/comments': ({ request, data }) =>
    check(request({
      path: { projectId: need(state.projectId, 'working project') },
      body: { message: 'Project comment posted by the k6 load test' },
      headers: data.admin,
    }), {
      'project comment 201': (r) => r.status === 201,
      'project comment is a comment entry': (r) => r.status === 201 && r.json('kind') === 'comment',
    }),
  // A project of its own, created here and deleted by the bulk deletion. It stays tracked in `state` until the answer
  // confirms its deletion, so that cleanup() deletes it when the bulk deletion did not.
  'POST /projects/bulk-delete': ({ request, data }) => {
    const created = http.post(coverage.url('POST /projects'), JSON.stringify(projectBody(unique('k6 bulk-deleted project'))), {
      headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin),
      tags: { op: 'POST /projects' },
    });
    const projectId = need(((json(created) || {}).project || {}).id, 'project to bulk-delete');
    state.bulkDeletedProjectId = projectId;
    const res = request({ body: { projectIds: [projectId] }, headers: data.admin });
    // Field by field: k6's response.json() does not keep the key order, so a JSON.stringify comparison failed at random.
    const results = (json(res) || {}).results;
    const deleted = res.status === 200 && Array.isArray(results) && results.length === 1
      && results[0].projectId === projectId && results[0].status === 'deleted';
    if (deleted) state.bulkDeletedProjectId = undefined;
    check(res, {
      'bulk delete 200': (r) => r.status === 200,
      'bulk delete deletes it': () => deleted,
    });
  },

  // --- Members of a project and their role (MAIR-1088) ---
  // Disposable member of the working project (a seeded agent), removed by DELETE .../members/{userId}.
  'POST /projects/{projectId}/members': ({ request, data }) => {
    const res = request({
      path: { projectId: need(state.projectId, 'working project') },
      body: { userId: `user-${DISPOSABLE_MEMBER_ID}`, role: 'reader' },
      headers: data.admin,
    });
    check(res, {
      'add member 201': (r) => r.status === 201,
      'add member lists them as a reader': (r) => r.status === 201
        && r.json('members').some((m) => m.id === `user-${DISPOSABLE_MEMBER_ID}` && m.role === 'reader'),
    });
  },
  'DELETE /projects/{projectId}/members/{userId}': ({ request, data }) =>
    check(request({
      path: { projectId: need(state.projectId, 'working project'), userId: `user-${DISPOSABLE_MEMBER_ID}` },
      headers: data.admin,
    }), { 'remove member 204': (r) => r.status === 204 }),
  // The working member added by prepare() becomes a manager of the working project.
  'PATCH /projects/{projectId}/members/{userId}': ({ request, data }) =>
    check(request({
      path: { projectId: need(state.projectId, 'working project'), userId: `user-${WORKING_MEMBER_ID}` },
      body: { role: 'manager' },
      headers: data.admin,
    }), {
      'member role 200': (r) => r.status === 200,
      'member role is manager': (r) => r.status === 200
        && r.json('members').some((m) => m.id === `user-${WORKING_MEMBER_ID}` && m.role === 'manager'),
    }),

  // --- Milestones of a project (MAIR-1086) ---
  // The hot project's milestones, read by a Responsable who sees it (the volume seed has none: an empty page).
  'GET /projects/{projectId}/milestones': ({ request }) =>
    check(request({ path: { projectId: HOT_PROJECT_ID }, query: { page: 1, limit: 20 }, headers: randomHotManager() }), {
      'milestones 200': (r) => r.status === 200,
      'milestones are a page': (r) => r.status === 200 && Array.isArray(r.json('milestones'))
        && r.json('pagination.total') === r.json('milestones').length,
    }),
  // Disposable milestone of the working project, removed by DELETE .../milestones/{milestoneId}.
  'POST /projects/{projectId}/milestones': ({ request, data }) => {
    const res = request({
      path: { projectId: need(state.projectId, 'working project') },
      body: { title: unique('k6 disposable milestone'), dueDate: '2030-06-30' },
      headers: data.admin,
    });
    check(res, { 'create milestone 201': (r) => r.status === 201 });
    state.disposableMilestoneId = (json(res) || {}).id;
  },
  'DELETE /projects/{projectId}/milestones/{milestoneId}': ({ request, data }) =>
    check(request({
      path: { projectId: need(state.projectId, 'working project'), milestoneId: need(state.disposableMilestoneId, 'disposable milestone') },
      headers: data.admin,
    }), { 'delete milestone 204': (r) => r.status === 204 }),
  // The working milestone created by prepare(), deleted with the working project by cleanup().
  'PATCH /projects/{projectId}/milestones/{milestoneId}': ({ request, data }) =>
    check(request({
      path: { projectId: need(state.projectId, 'working project'), milestoneId: need(state.milestoneId, 'working milestone') },
      body: { reached: true },
      headers: data.admin,
    }), {
      'patch milestone 200': (r) => r.status === 200,
      'patch milestone reaches it': (r) => r.status === 200 && r.json('reached') === true,
    }),

  // --- Groups a project can be linked to: the agent's own groups (possibly none), read by any agent ---
  'GET /project-groups': ({ request }) =>
    check(request({ headers: randomAgent() }), {
      'project groups 200': (r) => r.status === 200,
      'project groups are a list': (r) => r.status === 200 && Array.isArray(r.json('groups')),
    }),

  // --- Projects without a group: the administrator's list (the seeded projects have none); an agent gets 403, which
  // must not count as a failed request ---
  'GET /project-groups/projects-without-group': ({ request, data }) => {
    const admin = randomInt(2) === 0;
    const res = admin
      ? request({ headers: data.admin })
      : request({ headers: randomAgent(), params: { responseCallback: http.expectedStatuses(403) } });
    check(res, {
      'projects without group 200 for the administrator': (r) => !admin || (r.status === 200 && r.json('projects').length > 0),
      'projects without group 403 for an agent': (r) => admin || r.status === 403,
    });
  },

  // --- Project templates (MAIR-566; written by the Responsable and Admin roles only) ---
  // The templates seeded by the Database (Simple, the default one, and the three others), read by any agent.
  'GET /project-templates': ({ request }) =>
    check(request({ headers: randomAgent() }), {
      'templates 200': (r) => r.status === 200,
      'templates read the seeded ones': (r) => r.status === 200 && r.json('templates').length >= 4
        && r.json('templates').some((t) => t.isDefault) && r.json('templates').every((t) => coversEveryCategory(t.statuses)),
    }),
  // Disposable template, removed by DELETE /project-templates/{templateId}.
  'POST /project-templates': ({ request, data }) => {
    const res = request({ body: templateBody(unique('k6 disposable template')), headers: data.admin });
    check(res, { 'create template 201': (r) => r.status === 201 });
    state.disposableTemplateId = (json(res) || {}).id;
  },
  'DELETE /project-templates/{templateId}': ({ request, data }) =>
    check(request({ path: { templateId: need(state.disposableTemplateId, 'disposable template') }, headers: data.admin }), {
      'delete template 204': (r) => r.status === 204,
    }),
  // The working template created by prepare(), deleted by cleanup().
  'PATCH /project-templates/{templateId}': ({ request, data }) => {
    const name = unique('k6 patched template');
    check(request({
      path: { templateId: need(state.templateId, 'working template') },
      body: { name, description: 'Template patched by the k6 load test' },
      headers: data.admin,
    }), {
      'patch template 200': (r) => r.status === 200,
      'patch template renames it': (r) => r.status === 200 && r.json('name') === name,
    });
  },
};

/** A new `crud` iteration: forgets the resources of the previous one. */
export function reset() {
  state = {};
}

// Creates the working project (with one task and one milestone) and the working template of a `crud` iteration. The created tasks come back
// in the top-level `taskItems` of the answer.
export function prepare(data) {
  const body = projectBody(unique('k6 working project'));
  body.taskItems = [taskBody(unique('k6 working task'))];
  // The working member whose role PATCH /projects/{projectId}/members/{userId} changes (MAIR-1088).
  body.assigneeIds = body.assigneeIds.concat(`user-${WORKING_MEMBER_ID}`);
  const res = http.post(coverage.url('POST /projects'), JSON.stringify(body), {
    headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin),
    tags: { op: 'POST /projects' },
  });
  const created = json(res) || {};
  state.projectId = (created.project || {}).id;
  state.taskId = ((created.taskItems || [])[0] || {}).id;
  // The working template PATCH /project-templates/{templateId} updates (MAIR-566).
  const template = http.post(coverage.url('POST /project-templates'), JSON.stringify(templateBody(unique('k6 working template'))), {
    headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin),
    tags: { op: 'POST /project-templates' },
  });
  state.templateId = (json(template) || {}).id;
  // The working milestone PATCH /projects/{projectId}/milestones/{milestoneId} updates (MAIR-1086).
  if (state.projectId) {
    const milestone = http.post(
      coverage.url('POST /projects/{projectId}/milestones', { projectId: state.projectId }),
      JSON.stringify({ title: unique('k6 working milestone'), dueDate: '2030-06-30' }),
      { headers: Object.assign({ 'Content-Type': 'application/json' }, data.admin), tags: { op: 'POST /projects/{projectId}/milestones' } },
    );
    state.milestoneId = (json(milestone) || {}).id;
  }
}

// Deletes the working project, its duplicate and a project the bulk deletion left (their tasks and statuses go with
// them), and the working template.
export function cleanup(data) {
  // The bulk-deleted project is still there only when its bulk deletion was not confirmed.
  for (const projectId of [state.projectId, state.duplicateProjectId, state.bulkDeletedProjectId]) {
    if (!projectId) continue;
    http.del(coverage.url('DELETE /projects/{projectId}', { projectId }), null, {
      headers: data.admin,
      tags: { op: 'DELETE /projects/{projectId}' },
    });
  }
  if (state.templateId) {
    http.del(coverage.url('DELETE /project-templates/{templateId}', { templateId: state.templateId }), null, {
      headers: data.admin,
      tags: { op: 'DELETE /project-templates/{templateId}' },
    });
  }
}

/** The summary, the Kanban counts and the pagination of a projects page count the same projects. */
function consistentPage(body) {
  const sum = (counts) => Object.values(counts || {}).reduce((total, n) => total + n, 0);
  const total = body.pagination.total;
  return body.summary.totalProjects === total
    && sum(body.summary.projectsByStatus) === total
    && sum(body.summary.projectsByPriority) === total
    && body.kanban.columns.reduce((count, column) => count + column.count, 0) === total
    && body.kanban.columns.reduce((count, column) => count + column.projectIds.length, 0) === body.projects.length;
}

export function pageRush() {
  const res = http.get(coverage.url('GET /projects-page', {}, { view: 'kanban', page: 1, limit: 20 }), {
    headers: randomAgent(),
    tags: { op: 'page_rush' },
  });
  check(res, {
    'page rush 200': (r) => r.status === 200,
    'page rush reads the seed': (r) => r.status === 200 && r.json('projects').length > 0,
    'page rush counts agree': (r) => r.status === 200 && consistentPage(r.json()),
  });
}

/** Scenarios this module adds to `reads` and `crud` when it is the one under test (K6_MODULE=project). */
export function scenarios(profile) {
  return {
    page_rush: {
      executor: 'constant-arrival-rate',
      exec: 'pageRush',
      startTime: '1m', // once the reads are at their peak
      rate: profile.rushRate,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 30,
      maxVUs: 200,
    },
  };
}

export const thresholds = { 'http_req_duration{op:page_rush}': ['p(95)<500'] };
