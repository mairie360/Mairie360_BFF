import { HttpError, describeError, requestId, validationError } from "@mairie360/bffs-lib";
import { z } from "zod";
import { projectApi } from "../../clients/projectClient";
import type {
  CreateProjectResultView,
  CreateProjectView,
  CreateTaskResultView,
  CreateTaskView,
  DynamicTaskField,
  MilestoneView,
  GetProjectsResultView,
  ProjectListItemView,
  ProjetView,
  ProjectStatus as ApiProjectStatus,
  TaskPriority as ApiTaskPriority,
  TaskStatus as ApiTaskStatus,
  TaskView,
  ProjectUser as ApiUser,
} from "@mairie360/mairie360-api-openapi/model";
import {
  Milestone as MilestoneSchema,
  ProjectMember as ProjectMemberSchema,
  ProjectMemberSummary as ProjectMemberSummarySchema,
  Person as PersonSchema,
  ProjectListItem as ProjectListItemSchema,
  ProjectDetail as ProjectDetailSchema,
  ProjectPriority as ProjectPrioritySchema,
  ProjectStatus as ProjectStatusSchema,
  ProjectTask as ProjectTaskSchema,
} from "../../project-registry";
import type { ProjectUserContext } from "../../auth/project-user";
import { logger } from "../../logger";
import { deadlineToIso, toBackendDeadline, toBackendDueDate } from "./due_date";
import { parseStatusId, parseTemplateId, statusPublicId } from "./status_helpers";
import {
  getProjectBundle,
  getProjectPermissions,
  getTaskPermissions,
  isProjectClosed,
  addProjectMember,
  listProjectUsers,
  projectCall,
  updateProjectMemberRole,
  type Caller,
  type ProjectBundle,
  type ProjectPermissions,
  type TaskPermissions,
} from "../../services/projectData";

export type BffProjectStatus = z.infer<typeof ProjectStatusSchema>;
export type BffProjectPriority = z.infer<typeof ProjectPrioritySchema>;
export type BffPerson = z.infer<typeof PersonSchema>;
export type BffProjectListItem = z.infer<typeof ProjectListItemSchema>;
export type BffProjectDetail = z.infer<typeof ProjectDetailSchema>;
export type BffProjectTask = z.infer<typeof ProjectTaskSchema>;
export type BffMilestone = z.infer<typeof MilestoneSchema>;
export type BffProjectMember = z.infer<typeof ProjectMemberSchema>;
export type BffProjectMemberSummary = z.infer<typeof ProjectMemberSummarySchema>;

// A member's name may be missing in Project API (deleted user): the BFF contract replaces it.
export type User = ApiUser;

/** Body of Project API `PATCH /api/v1/projects/{project_id}/tasks/{task_id}`. */
export interface PatchTaskView {
  name?: string;
  /** At most 5000 characters; `""` clears it. */
  description?: string;
  status?: ApiTaskStatus;
  priority?: ApiTaskPriority;
  assigned_to?: number | null;
  due_date?: string;
  /** Start date (MAIR-1087): `null` clears it. */
  start_date?: string | null;
  /** A status of the task's project (MAIR-566); Project API sets `status` to its category. */
  status_id?: number;
}

export interface TaskInputLike {
  title: string;
  /** Description of the task: absent or empty for none. */
  description?: string;
  status: BffProjectStatus;
  priority: BffProjectPriority;
  responsibleId?: string;
  assigneeIds: string[];
  labels: string[];
  dueDate: string;
  /** Start date (MAIR-1087): empty or `null` for none. */
  startDate?: string | null;
  /** `status-<id>` of the task's project (MAIR-566): wins over `status`, the task takes its category. */
  statusId?: string;
}

export interface BffCreateProjectInput {
  title: string;
  description: string;
  status: BffProjectStatus;
  priority: BffProjectPriority;
  responsibleId: string;
  assigneeIds: string[];
  labels: string[];
  dueDate: string;
  templateId?: string;
  groupId: string;
  taskItems?: Array<
    Pick<
      TaskInputLike,
      "title" | "status" | "priority" | "assigneeIds" | "labels" | "dueDate"
    >
  >;
}

export interface BffCreateTaskInput extends TaskInputLike {
  responsibleId: string;
}

export type BffUpdateTaskInput = Partial<BffCreateTaskInput>;

export interface BffUpdateTaskStatusInput {
  status: BffProjectStatus;
}

const projectStatusLabelMap: Record<BffProjectStatus, string> = {
  todo: "À faire",
  "in-progress": "En cours",
  review: "En revue",
  "on-hold": "En pause",
  done: "Terminé",
};

const projectPriorityLabelMap: Record<BffProjectPriority, string> = {
  high: "Haute",
  medium: "Moyenne",
  low: "Basse",
};

const backendProjectStatusToBffMap: Record<string, BffProjectStatus> = {
  Todo: "todo",
  Active: "in-progress",
  Review: "review",
  // A project put on hold (MAIR-1084); before it, the BFF showed it as review.
  Suspended: "on-hold",
  Completed: "done",
  Error: "todo",
};

/** Status Project API stores for a BFF status (MAIR-558: `Todo` and `Review` are stored as such). */
const bffProjectStatusToBackendMap: Record<BffProjectStatus, ApiProjectStatus> = {
  todo: "Todo",
  "in-progress": "Active",
  review: "Review",
  "on-hold": "Suspended",
  done: "Completed",
};

const backendTaskStatusToBffMap: Record<string, BffProjectStatus> = {
  Todo: "todo",
  InProgress: "in-progress",
  Completed: "done",
  Error: "review",
};

// `review` and `on-hold` are refused for tasks by the body schemas (`TaskStatus`); listed for the type only.
const bffTaskStatusToBackendMap: Record<BffProjectStatus, ApiTaskStatus> = {
  todo: "Todo",
  "in-progress": "InProgress",
  review: "Error",
  "on-hold": "Error",
  done: "Completed",
};

const backendTaskPriorityToBffMap: Record<string, BffProjectPriority> = {
  Low: "low",
  Medium: "medium",
  High: "high",
  Urgent: "high",
  Error: "medium",
};

const bffTaskPriorityToBackendMap: Record<BffProjectPriority, ApiTaskPriority> =
  {
    low: "Low",
    medium: "Medium",
    high: "High",
  };

function nowIso(): string {
  return new Date().toISOString();
}

/** `project-<id>` path parameter → id, or the 400 of a validation failure on `params.projectId`. */
export function requireProjectIdParam(value: string): number {
  const projectId = parseProjectId(value);
  if (projectId === null) {
    throw validationError("params", [{ path: ["projectId"], message: "projectId must be a project-<id> identifier" }]);
  }
  return projectId;
}

/** `project-<id>` and `task-<id>` path parameters → ids, or the 400 of a validation failure on `params`. */
export function requireTaskParams(params: { projectId: string; taskId: string }): { projectId: number; taskId: number } {
  const projectId = parseProjectId(params.projectId);
  const taskId = parseTaskId(params.taskId);
  if (projectId === null || taskId === null) {
    throw validationError("params", [{ path: [], message: "projectId and taskId must be project-<id> and task-<id> identifiers" }]);
  }
  return { projectId, taskId };
}

export async function fetchProjectUsers(caller: Caller, projectId: number): Promise<User[]> {
  return listProjectUsers(caller, projectId);
}

export async function fetchProjectBundle(caller: Caller, projectId: number): Promise<ProjectBundle> {
  const bundle = await getProjectBundle(caller, projectId);
  if (!bundle) throw new HttpError(404, 'Project not found.');

  return bundle;
}

export async function createProjectOnApi(
  caller: Caller,
  body: CreateProjectView,
): Promise<CreateProjectResultView> {
  const result = (await projectCall(caller, (options) => projectApi.createProject(body, options))).data;

  if (!result || !Number.isInteger(result.project_id) || result.project_id <= 0) {
    throw new HttpError(502, 'Project API answered an invalid body when creating the project.');
  }

  return result;
}

function parseUserIds(userIds: string[]): Set<number> {
  return new Set(
    userIds
      .map((userId) => parseUserId(userId))
      .filter((userId): userId is number => userId !== null),
  );
}

/**
 * Writes the members `userIds` that are missing from `members`, the `managerIds` among them with the `manager` role,
 * and gives that role to the `managerIds` already members without it: the responsible of a project is its first
 * `manager` (`pickResponsible`), so a responsible written as a plain member would lose that place to the next one.
 */
function writeMissingMembers(
  caller: Caller,
  projectId: number,
  userIds: Set<number>,
  managerIds: Set<number>,
  members: User[],
): Promise<void>[] {
  const currentUserIds = new Set(members.map((user) => user.id));
  return [
    ...Array.from(userIds)
      .filter((userId) => !currentUserIds.has(userId))
      .map((userId) => addProjectMember(caller, projectId, userId, managerIds.has(userId) ? "manager" : undefined)),
    ...members
      .filter((user) => managerIds.has(user.id) && userIds.has(user.id) && user.role !== "manager")
      .map((user) => updateProjectMemberRole(caller, projectId, user.id, "manager")),
  ];
}

/**
 * Makes the project's members exactly `userIds` (public `user-<id>` ids): adds the missing ones and removes
 * the others; the `managerIds` among them get the `manager` role. `currentUsers` are the members already read by
 * the caller (a fresh project has none); when omitted they are read from Project API.
 */
export async function syncProjectUsersOnApi(
  caller: Caller,
  projectId: number,
  userIds: string[],
  currentUsers?: User[],
  managerIds: string[] = [],
): Promise<void> {
  const desiredUserIds = parseUserIds(userIds);
  const members = currentUsers ?? await fetchProjectUsers(caller, projectId);

  await Promise.all([
    ...writeMissingMembers(caller, projectId, desiredUserIds, parseUserIds(managerIds), members),
    ...members
      .filter((user) => !desiredUserIds.has(user.id))
      .map((user) => removeMemberUnlessOwner(caller, projectId, user.id)),
  ]);
}

/**
 * Removes a member; the owner of the project cannot be removed (Project API's 409, MAIR-1088) and simply stays, so that
 * rewriting the members through `assigneeIds` keeps working.
 */
async function removeMemberUnlessOwner(caller: Caller, projectId: number, userId: number): Promise<void> {
  try {
    await projectCall({ ...caller, declared: [...caller.declared, 409] }, (options) =>
      projectApi.removeUserFromProject(projectId, userId, options));
  } catch (error) {
    if (error instanceof HttpError && error.status === 409) return;
    throw error;
  }
}

/**
 * Adds the given members (public `user-<id>` ids) that are not already in `currentUsers`, the `managerIds` among them
 * with the `manager` role (given to them too when they are already members); removes nobody.
 */
export async function addProjectUsersOnApi(
  caller: Caller,
  projectId: number,
  userIds: string[],
  currentUsers: User[],
  managerIds: string[] = [],
): Promise<void> {
  await Promise.all(writeMissingMembers(caller, projectId, parseUserIds(userIds), parseUserIds(managerIds), currentUsers));
}

/**
 * Runs the writes that follow the creation of a project; if one fails, deletes the project (best effort)
 * so that a client retrying after the error does not leave a partial duplicate behind, then rethrows.
 */
export async function withCreatedProjectRollback<T>(caller: Caller, projectId: number, steps: () => Promise<T>): Promise<T> {
  try {
    return await steps();
  } catch (error) {
    try {
      await deleteProjectOnApi(caller, projectId);
    } catch (rollbackError) {
      logger.error("project rollback failed after a partial creation", {
        request_id: requestId(caller.req),
        project_id: projectId,
        error: describeError(rollbackError),
      });
    }
    throw error;
  }
}

export async function createTaskOnApi(
  caller: Caller,
  projectId: number,
  body: CreateTaskView,
): Promise<CreateTaskResultView> {
  const result = (await projectCall(caller, (options) => projectApi.createTask(projectId, body, options))).data;
  if (!result || !Number.isInteger(result.task_id) || result.task_id <= 0) {
    throw new HttpError(502, 'Project API answered an invalid body when creating the task.');
  }
  return result;
}

export async function deleteProjectOnApi(caller: Caller, projectId: number): Promise<void> {
  await projectCall(caller, (options) => projectApi.deleteProject(projectId, options));
}

export async function patchTaskOnApi(
  caller: Caller,
  projectId: number,
  taskId: number,
  body: PatchTaskView,
): Promise<void> {
  await projectCall(caller, (options) => projectApi.patchTask(projectId, taskId, body, options));
}

export async function deleteTaskOnApi(
  caller: Caller,
  projectId: number,
  taskId: number,
): Promise<void> {
  await projectCall(caller, (options) => projectApi.deleteTask(projectId, taskId, options));
}

// Public ids are `<prefix>-<digits>` and nothing else: `user-5` is not a project and `abc12` is not 12.
function parsePrefixedId(prefix: "project" | "task" | "user" | "milestone", value: string | undefined): number | null {
  if (!value) return null;
  const match = new RegExp(`^${prefix}-(\\d+)$`).exec(value);
  if (!match) return null;
  const parsed = Number(match[1]);
  return Number.isSafeInteger(parsed) ? parsed : null;
}

/** `project-<id>` → id, `null` for anything else. */
export function parseProjectId(value: string | undefined): number | null {
  return parsePrefixedId("project", value);
}

/** `task-<id>` → id, `null` for anything else. */
export function parseTaskId(value: string | undefined): number | null {
  return parsePrefixedId("task", value);
}

/** `user-<id>` → id, `null` for anything else. */
export function parseUserId(value: string | undefined): number | null {
  return parsePrefixedId("user", value);
}

export function projectPublicId(projectId: number): string {
  return `project-${projectId}`;
}

export function taskPublicId(taskId: number): string {
  return `task-${taskId}`;
}

export function userPublicId(userId: number): string {
  return `user-${userId}`;
}

export function mapPerson(
  user?: Pick<User, "id" | "name"> | null,
  fallbackId = "user-0",
  fallbackName = "Inconnu",
): BffPerson {
  if (!user) {
    return {
      id: fallbackId,
      name: fallbackName,
      avatarUrl: null,
    };
  }

  return {
    id: userPublicId(user.id),
    name: user.name ?? fallbackName,
    avatarUrl: null,
  };
}

export function mapPeople(users: User[] | undefined | null): BffPerson[] {
  return (users ?? []).map((user) => mapPerson(user));
}

export function mapProjectStatus(status: string): BffProjectStatus {
  return backendProjectStatusToBffMap[status] ?? "todo";
}

export function mapProjectStatusToBackend(status: BffProjectStatus): ApiProjectStatus {
  return bffProjectStatusToBackendMap[status];
}

export function mapPriorityToBackend(priority: BffProjectPriority): ApiTaskPriority {
  return bffTaskPriorityToBackendMap[priority];
}

export function mapTaskStatus(status: string): BffProjectStatus {
  return backendTaskStatusToBffMap[status] ?? "todo";
}

export function mapTaskStatusToBackend(
  status: BffProjectStatus,
): ApiTaskStatus {
  return bffTaskStatusToBackendMap[status];
}

export function mapProjectStatusLabel(status: BffProjectStatus): string {
  return projectStatusLabelMap[status];
}

export function mapTaskStatusLabel(status: BffProjectStatus): string {
  return projectStatusLabelMap[status];
}

export function mapProjectPriorityLabel(priority: BffProjectPriority): string {
  return projectPriorityLabelMap[priority];
}

export function mapTaskPriority(priority: string): BffProjectPriority {
  return backendTaskPriorityToBffMap[priority] ?? "medium";
}

export function mapTaskPriorityLabel(priority: BffProjectPriority): string {
  return projectPriorityLabelMap[priority];
}

/** Share of done tasks, the `archivedTasks` (completed, MAIR-502) included. */
export function deriveProjectProgress(tasks: TaskView[], archivedTasks = 0): number {
  const total = tasks.length + archivedTasks;
  if (total === 0) {
    return 0;
  }

  const completed = tasks.filter(
    (task) => mapTaskStatus(task.status) === "done",
  ).length + archivedTasks;
  return Math.round((completed / total) * 100);
}

/**
 * Due date of a project: the deadline Project API records for it, else the earliest due date of its tasks, else now
 * (projects saved before the deadline was recorded, or whose deadline was cleared).
 */
export function deriveProjectDueDate(tasks: TaskView[], deadline?: string | null): string {
  if (deadline) return deadlineToIso(deadline);
  if (tasks.length === 0) {
    return nowIso();
  }

  // A task without a due date (optional in Project API) is sorted last.
  const sorted = [...tasks].sort((left, right) =>
    (left.due_date ?? '').localeCompare(right.due_date ?? ''),
  );
  return sorted.find((task) => task.due_date)?.due_date ?? nowIso();
}

export function mapProjectToDto(
  project: ProjetView,
  tasks: TaskView[],
  users: User[],
  // Archived tasks (MAIR-502) are completed tasks the bundle no longer lists: they count as done.
  archivedTasks = 0,
  permissions: ProjectPermissions = {
    canView: true,
    canEdit: true,
    canDuplicate: true,
    canDelete: true,
    canCreateTask: true,
    canAssignMembers: true,
    canClose: true,
    canReopen: false,
  },
  // Its first milestones (MAIR-1086) and their total.
  milestones: { items: MilestoneView[]; total: number } = { items: [], total: 0 },
): BffProjectDetail {
  const status = mapProjectStatus(project.status);
  // Stored by Project API since MAIR-558, no longer the highest priority of the tasks.
  const priority = mapTaskPriority(project.priority);
  // The responsible Project API records, else the member rule (projects saved without one).
  const responsibleUser = project.responsible ?? pickResponsible(users);
  const responsible = responsibleUser
    ? mapPerson(responsibleUser)
    : mapPerson(null, projectPublicId(project.id), project.name);
  const assignees =
    users.length > 0 ? users.map((user) => mapPerson(user)) : [responsible];

  return {
    id: projectPublicId(project.id),
    title: project.name,
    description: project.description,
    status,
    statusLabel: mapProjectStatusLabel(status),
    priority,
    priorityLabel: mapProjectPriorityLabel(priority),
    responsible,
    assignees,
    labels: [],
    progress: deriveProjectProgress(tasks, archivedTasks),
    dueDate: deriveProjectDueDate(tasks, project.deadline),
    // Project API exposes no creation date: the contract still requires one (see docs, "Data not persisted").
    createdAt: nowIso(),
    ...budgetOf(project),
    tasks: {
      total: tasks.length + archivedTasks,
      completed: tasks.filter((task) => mapTaskStatus(task.status) === "done").length + archivedTasks,
      active: tasks.length,
      archived: archivedTasks,
    },
    group: project.group ? { id: groupPublicId(project.group.id), name: project.group.name } : null,
    members: users.map((user) => mapProjectMember(user, tasks)),
    myRole: project.my_role ?? null,
    milestones: milestones.items.map(mapMilestone),
    milestonesTotal: milestones.total,
    permissions,
  };
}

/**
 * The responsible of a project that Project API records none for: its first member with the `manager` role (its owner
 * reads `manager` too), else its first member. Project API sorts the members by name, so adding a member must not
 * change who is responsible.
 */
export function pickResponsible<T extends Pick<User, "role">>(members: T[]): T | undefined {
  return members.find((member) => member.role === "manager") ?? members[0];
}

/** A member and their role in the project (MAIR-1088). */
export function mapProjectMemberSummary(user: User): BffProjectMemberSummary {
  return { ...mapPerson(user), role: user.role };
}

/**
 * A member, their role and their load (MAIR-1088), counted on the active tasks of the project (`tasks`): the archived
 * (done) ones are only known by their total, not by assignee.
 */
export function mapProjectMember(user: User, tasks: TaskView[]): BffProjectMember {
  const assigned = tasks.filter((task) => task.assigned_to === user.id);
  return {
    ...mapProjectMemberSummary(user),
    load: {
      tasksOpen: assigned.filter((task) => mapTaskStatus(task.status) !== "done").length,
      tasksTotal: assigned.length,
    },
  };
}

/** `milestone-<id>` → id, `null` for anything else. */
export function parseMilestoneId(value: string | undefined): number | null {
  return parsePrefixedId("milestone", value);
}

export function milestonePublicId(milestoneId: number): string {
  return `milestone-${milestoneId}`;
}

/** A milestone of Project API (MAIR-1086) as the BFF returns it. */
export function mapMilestone(milestone: MilestoneView): BffMilestone {
  return {
    id: milestonePublicId(milestone.id),
    title: milestone.title,
    dueDate: milestone.due_date,
    reached: milestone.reached,
  };
}

/** Budget of a project in cents of euro (MAIR-1085), `null` when not filled in. */
function budgetOf(project: Pick<ProjetView, 'budget_voted' | 'budget_committed'>): {
  budgetVoted: number | null;
  budgetCommitted: number | null;
} {
  return { budgetVoted: project.budget_voted ?? null, budgetCommitted: project.budget_committed ?? null };
}

/**
 * A project of Project API's list (MAIR-474): its task aggregates (count, completed, highest priority, earliest
 * due date) and first members come computed, with the same rules as `mapProjectToDto` derives from the tasks.
 */
export function mapProjectListItemToDto(
  project: ProjectListItemView,
  permissions: ProjectPermissions,
): BffProjectListItem {
  const status = mapProjectStatus(project.status);
  const priority = mapTaskPriority(project.priority);
  const members = project.members ?? [];
  // The responsible Project API records, else the member rule: only the first members are listed, so a project
  // without a recorded responsible whose managers sort after them reads its first member.
  const responsibleMember = project.responsible ?? pickResponsible(members);
  const responsible = responsibleMember
    ? mapPerson(responsibleMember)
    : mapPerson(null, projectPublicId(project.id), project.name);

  return {
    id: projectPublicId(project.id),
    title: project.name,
    description: project.description,
    status,
    statusLabel: mapProjectStatusLabel(status),
    priority,
    priorityLabel: mapProjectPriorityLabel(priority),
    responsible,
    // The first members only: the project detail lists them all.
    assignees: members.length > 0 ? members.map((member) => mapPerson(member)) : [responsible],
    members: members.map(mapProjectMemberSummary),
    myRole: project.my_role ?? null,
    labels: [],
    progress: project.tasks_total > 0 ? Math.round((project.tasks_completed / project.tasks_total) * 100) : 0,
    // The deadline Project API records, else the earliest due date of the tasks, else now.
    dueDate: project.deadline ? deadlineToIso(project.deadline) : project.due_date ?? nowIso(),
    // Project API exposes no creation date: the contract still requires one (see docs, "Data not persisted").
    createdAt: nowIso(),
    ...budgetOf(project),
    // A task is archived exactly when it is completed (MAIR-502): the completed ones are the archived ones.
    tasks: {
      total: project.tasks_total,
      completed: project.tasks_completed,
      active: project.tasks_total - project.tasks_completed,
      archived: project.tasks_completed,
    },
    permissions,
  };
}

/** Summary of the projects page from Project API's counts over every matching project. */
export function summaryFromCounts(result: GetProjectsResultView): {
  totalProjects: number;
  projectsByStatus: Record<BffProjectStatus, number>;
  projectsByPriority: Record<BffProjectPriority, number>;
} {
  const { by_status: status, by_priority: priority } = result.summary;
  return {
    totalProjects: result.total,
    // Same mapping as `mapProjectStatus`: a status Project API does not interpret (`other`) is `todo`, a
    // suspended project is on hold (MAIR-1084).
    projectsByStatus: {
      todo: status.todo + status.other,
      "in-progress": status.active,
      review: status.review,
      "on-hold": status.suspended,
      done: status.completed,
    },
    projectsByPriority: { high: priority.high, medium: priority.medium, low: priority.low },
  };
}

/**
 * Kanban columns of the page: every column counts all the matching projects of its status (`count`), and lists
 * the ids of the projects of the current page in it (`projectIds`), the only ones the front holds.
 */
export function kanbanColumnsOfPage(
  projects: BffProjectListItem[],
  counts: Record<BffProjectStatus, number>,
): Array<{ status: BffProjectStatus; label: string; projectIds: string[]; count: number }> {
  const statuses: BffProjectStatus[] = ["todo", "in-progress", "review", "on-hold", "done"];
  return statuses.map((status) => ({
    status,
    label: projectStatusLabelMap[status],
    projectIds: projects.filter((project) => project.status === status).map((project) => project.id),
    count: counts[status],
  }));
}

export function mapTaskToDto(
  task: TaskView,
  users: User[],
  permissions: TaskPermissions = {
    canView: true,
    canEdit: true,
    canDelete: true,
    canUpdateStatus: true,
    canComment: true,
  },
): BffProjectTask {
  const status = mapTaskStatus(task.status);
  const responsibleUser =
    users.find((user) => user.id === task.assigned_to) ?? users[0] ?? null;
  const responsible = responsibleUser
    ? mapPerson(responsibleUser)
    : mapPerson(null, taskPublicId(task.id), task.title);
  const assignees = task.assigned_to ? [responsible] : [];
  const priority = mapTaskPriority(task.priority);

  return {
    id: taskPublicId(task.id),
    title: task.title,
    description: task.description ?? "",
    status,
    statusLabel: mapTaskStatusLabel(status),
    responsible,
    assignees,
    priority,
    priorityLabel: mapTaskPriorityLabel(priority),
    labels: [],
    // The BFF contract requires a due date: a task without one shows today's date.
    dueDate: task.due_date ?? nowIso(),
    startDate: task.start_date ?? null,
    completed: status === "done",
    // Project API exposes no creation date: the contract still requires one (see docs, "Data not persisted").
    createdAt: nowIso(),
    // The status of the project the task is in (MAIR-566); `status` is its category.
    ...(task.status_id != null ? { statusId: statusPublicId(task.status_id) } : {}),
    ...(task.status_name != null ? { statusName: task.status_name } : {}),
    permissions,
  };
}

/**
 * `status_id` of a `statusId` (MAIR-566). The id is only checked for its shape here: Project API refuses a status of
 * another project with a 400 the route relays.
 */
export function statusIdToBackend(statusId: string | undefined): { status_id?: number } {
  if (statusId === undefined) return {};
  const parsed = parseStatusId(statusId);
  if (parsed === null) throw validationError("body", [{ path: ["statusId"], message: "Expected a status-<id> identifier" }]);
  return { status_id: parsed };
}

/** A start date after the due date is the 400 of a validation failure on `body.startDate` (MAIR-1087). */
export function requireStartBeforeDue(startDate: string | null, dueDate: string | null): void {
  if (startDate && dueDate && Date.parse(startDate) > Date.parse(dueDate)) {
    throw validationError("body", [{ path: ["startDate"], message: "startDate must be at or before dueDate" }]);
  }
}

export function mapTaskInputToBackend(task: TaskInputLike): CreateTaskView {
  const assignedTo = task.responsibleId
    ? parseUserId(task.responsibleId)
    : null;
  const dueDate = toBackendDueDate(task.dueDate);
  const startDate = task.startDate ? toBackendDueDate(task.startDate) : null;
  requireStartBeforeDue(startDate, dueDate);

  return {
    name: task.title,
    status: bffTaskStatusToBackendMap[task.status],
    ...statusIdToBackend(task.statusId),
    priority: bffTaskPriorityToBackendMap[task.priority],
    assigned_to: assignedTo,
    // Project API stores an absent description as an empty string.
    description: task.description ?? null,
    due_date: dueDate,
    ...(startDate ? { start_date: startDate } : {}),
    fields: [
      {
        label: "Date",
        task_type: "date",
        fields_options: [{ option: dueDate ?? "", is_selected: true }],
      },
      ...task.labels.map(
        (label): DynamicTaskField => ({
          label,
          task_type: "select",
          fields_options: [{ option: label, is_selected: true }],
        }),
      ),
    ],
  };
}

export function mapTaskUpdateBodyToBackend(task: BffUpdateTaskInput): PatchTaskView {
  const body: PatchTaskView = {};

  if (typeof task.title === "string") body.name = task.title;
  // Absent keeps the description, an empty string clears it.
  if (typeof task.description === "string") body.description = task.description;
  if (typeof task.status === "string") body.status = bffTaskStatusToBackendMap[task.status];
  const { status_id: statusId } = statusIdToBackend(task.statusId);
  if (statusId !== undefined) body.status_id = statusId;
  if (typeof task.priority === "string") body.priority = bffTaskPriorityToBackendMap[task.priority];
  if (typeof task.responsibleId === "string") body.assigned_to = parseUserId(task.responsibleId);
  // An empty due date changes nothing: Project API reads `null` as "unchanged" and cannot clear it.
  const dueDate = typeof task.dueDate === "string" ? toBackendDueDate(task.dueDate) : null;
  if (dueDate) body.due_date = dueDate;
  // Absent keeps the start date, `null` or an empty string clears it (MAIR-1087).
  if (task.startDate !== undefined) body.start_date = task.startDate ? toBackendDueDate(task.startDate) : null;
  // Both sent: checked here; one alone is checked by Project API against the stored other one (its 400 is relayed).
  requireStartBeforeDue(body.start_date ?? null, dueDate);

  return body;
}

export function mapProjectCreateBodyToBackend(
  body: BffCreateProjectInput,
): CreateProjectView {
  return {
    name: body.title,
    description: body.description,
    // Stored as chosen (MAIR-558); absent, Project API defaults to Active / Medium.
    ...(body.status ? { status: mapProjectStatusToBackend(body.status) } : {}),
    ...(body.priority ? { priority: mapPriorityToBackend(body.priority) } : {}),
    ...templateIdToBackend(body.templateId),
    group_id: parseGroupIdField(body.groupId),
    // Recorded by Project API, which also makes them a `manager` member.
    ...responsibleIdToBackend(body.responsibleId),
    ...deadlineToBackend(body.dueDate),
  };
}

/** `deadline` of a Project API write for a due date of the body (an empty one sends nothing). */
export function deadlineToBackend(dueDate: string | undefined): { deadline?: string } {
  const deadline = dueDate === undefined ? null : toBackendDeadline(dueDate);
  return deadline === null ? {} : { deadline };
}

/** `responsible_id` of a Project API write for a `user-<id>` (an empty or malformed one sends nothing). */
export function responsibleIdToBackend(responsibleId: string | undefined): { responsible_id?: number } {
  const userId = responsibleId ? parseUserId(responsibleId) : null;
  return userId === null ? {} : { responsible_id: userId };
}

/** Public id of a Core API group. */
export function groupPublicId(groupId: number): string {
  return `group-${groupId}`;
}

/** The Core API id of a `group-<id>` already checked by the body schema. */
export function parseGroupIdField(groupId: string): number {
  const parsed = Number(groupId.slice('group-'.length));
  if (!Number.isSafeInteger(parsed) || parsed < 0) {
    throw validationError("body", [{ path: ["groupId"], message: "Expected a group-<id> identifier" }]);
  }
  return parsed;
}

/** Groups the caller may link to a project, as Project API lists them (by name). */
export async function listProjectGroups(caller: Caller): Promise<Array<{ id: string; name: string }>> {
  const { data } = await projectCall(caller, (options) => projectApi.getProjectGroups(options), true);
  return data.groups.map((group) => ({ id: groupPublicId(group.id), name: group.name }));
}

/**
 * Refuses, before any write, a group the caller may not link (not one of their groups, unless Admin or Maire), so
 * that a request touching the members and the group never writes the members and then fails on the group.
 */
export async function requireLinkableGroup(caller: Caller, groupId: number, refusal: HttpError): Promise<void> {
  const { data } = await projectCall(caller, (options) => projectApi.getProjectGroups(options), true);
  if (!data.groups.some((group) => group.id === groupId)) throw refusal;
}

/** Projects linked to no group, for the Admin and Maire roles (Project API answers 403 to the others). */
export async function listProjectsWithoutGroup(
  caller: Caller,
): Promise<Array<{ id: string; title: string; createdAt: string | null }>> {
  const { data } = await projectCall(caller, (options) => projectApi.getProjectsWithoutGroup(options), true);
  return data.projects.map((project) => ({
    id: projectPublicId(project.id),
    title: project.name,
    createdAt: project.created_at ?? null,
  }));
}

/** `template_id` of a `templateId` (MAIR-566); absent, Project API uses the default template. */
function templateIdToBackend(templateId: string | undefined): { template_id?: number } {
  if (templateId === undefined) return {};
  const parsed = parseTemplateId(templateId);
  if (parsed === null) throw validationError("body", [{ path: ["templateId"], message: "Expected a template-<id> identifier" }]);
  return { template_id: parsed };
}

export function collectMembers(usersByProject: Array<Array<Pick<User, "id" | "name">>>): Array<{
  label: string;
  value: string;
  name: string;
  avatarUrl: string | null;
}> {
  const seen = new Set<string>();
  const members: Array<{
    label: string;
    value: string;
    name: string;
    avatarUrl: string | null;
  }> = [];

  for (const users of usersByProject) {
    for (const user of users) {
      const member = mapPerson(user);
      if (seen.has(member.id)) {
        continue;
      }

      seen.add(member.id);
      members.push({
        label: member.name,
        value: member.id,
        name: member.name,
        avatarUrl: member.avatarUrl,
      });
    }
  }

  return members;
}

export function buildPagination(
  total: number,
  page: number,
  limit: number,
): {
  page: number;
  limit: number;
  total: number;
  hasNextPage: boolean;
} {
  const currentPage = Math.max(page, 1);
  const currentLimit = Math.max(limit, 1);
  return {
    page: currentPage,
    limit: currentLimit,
    total,
    hasNextPage: currentPage * currentLimit < total,
  };
}

export function buildProjectDtoForUser(user: ProjectUserContext, bundle: ProjectBundle): BffProjectDetail {
  // The project comes from a bundle already read: it is visible to the caller.
  const permissions = getProjectPermissions(user, true, bundle.project.can_manage, isProjectClosed(bundle.project));
  return mapProjectToDto(bundle.project, bundle.tasks, bundle.users, bundle.archivedTasks, permissions, {
    items: bundle.milestones,
    total: bundle.milestonesTotal,
  });
}

/**
 * `projectCanManage`: Project API's `can_manage` of the task's project for the caller (MAIR-1088); `projectClosed`:
 * the project is closed, its tasks are read-only.
 */
export function buildTaskDtoForUser(
  user: ProjectUserContext,
  task: TaskView,
  users: User[],
  projectCanManage = false,
  projectClosed = false,
): BffProjectTask {
  return mapTaskToDto(task, users, getTaskPermissions(user, task.assigned_to, projectCanManage, projectClosed));
}

/** The DTOs of the tasks of a bundle, with the caller's rights on them (read-only when the project is closed). */
export function buildBundleTaskDtos(user: ProjectUserContext, bundle: ProjectBundle): BffProjectTask[] {
  return bundle.tasks.map((task) => buildTaskDtoForUser(user, task, bundle.users, bundle.project.can_manage, isProjectClosed(bundle.project)));
}
