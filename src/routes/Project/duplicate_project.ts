import { Router, Request, Response } from 'express';
import { apiErrorResponses, type ApiErrorStatus, registry, ProjectIdParams, ProjectDetailsResponse, ErrorResponse } from '../../project-registry';
import {
    buildProjectDtoForUser,
    buildBundleTaskDtos,
    createProjectOnApi,
    createTaskOnApi,
    fetchProjectBundle,
    mapTaskInputToBackend,
    mapTaskPriority,
    mapTaskStatus,
    requireLinkableGroup,
    requireProjectIdParam,
    syncProjectUsersOnApi,
    userPublicId,
    withCreatedProjectRollback,
} from './project_helpers';
import { HttpError, parseRequest } from '@mairie360/bffs-lib';
import { requireProjectManagement } from './project_access';
import { getProjectUserContext } from '../../auth/project-user';
import { callerOf } from '../../services/projectData';

const router = Router();

// Error statuses of the contract; any other upstream status becomes a 502 (callUpstream).
const ERROR_STATUSES = [400, 401, 403, 404, 500, 502, 503] as const satisfies readonly ApiErrorStatus[];

registry.registerPath({
    method: 'post',
    path: '/projects/{projectId}/duplicate',
    tags: ['Projects'],
    summary: 'Duplicate a project',
    description: 'Recreates the project with its group, its members and its tasks; if a step fails, the partial duplicate is deleted again. A source without a group answers `400`: pick a group for it first. A caller who may not link the source group (not one of their groups, unless Admin or Maire) gets `403` and nothing is created.',

    request: {
        params: ProjectIdParams,
    },

    responses: {
        ...apiErrorResponses(...ERROR_STATUSES),
        201: {
            description: 'Project duplicated, as re-read from Project API',
            content: {
                'application/json': {
                    schema: ProjectDetailsResponse,
                },
            },
        },

        404: {
            description: 'Project not found',
            content: {
                'application/json': {
                    schema: ErrorResponse,
                },
            },
        },
    },
});

router.post('/:projectId/duplicate', async (req: Request, res: Response) => {
    const params = parseRequest(ProjectIdParams, req.params, 'params');
    const projectId = requireProjectIdParam(params.projectId);
    const caller = callerOf(req, ERROR_STATUSES);

    const { user, bundle: source } = await requireProjectManagement(caller, getProjectUserContext(res), projectId);
    // Every project needs a group: the copy takes the source's.
    const sourceGroup = source.project.group;
    if (!sourceGroup) {
        throw new HttpError(400, 'The project has no group: choose one before duplicating it.');
    }
    await requireLinkableGroup(caller, sourceGroup.id, new HttpError(403, 'You may not use the group of this project.'));
    const createdProject = await createProjectOnApi(caller, {
        name: source.project.name,
        description: source.project.description,
        group_id: sourceGroup.id,
        // The copy keeps the responsible of its source (Project API makes them a `manager` member).
        ...(source.project.responsible ? { responsible_id: source.project.responsible.id } : {}),
        // And its deadline.
        ...(source.project.deadline ? { deadline: source.project.deadline } : {}),
    });
    const duplicateId = createdProject.project_id;

    // Same compensation as POST /projects: a failed step deletes the partial duplicate.
    const bundle = await withCreatedProjectRollback(caller, duplicateId, async () => {
        const memberIds = source.users.map((member) => userPublicId(member.id));
        // The managers of the source stay managers, so the copy keeps the same responsible.
        const managerIds = source.users.filter((member) => member.role === 'manager').map((member) => userPublicId(member.id));
        if (memberIds.length > 0) await syncProjectUsersOnApi(caller, duplicateId, memberIds, undefined, managerIds);

        for (const task of source.tasks) {
            // Sequential on purpose: Project API numbers the tasks in creation order, which must match the source.
            // eslint-disable-next-line no-await-in-loop
            await createTaskOnApi(
                caller,
                duplicateId,
                mapTaskInputToBackend({
                    title: task.title,
                    description: task.description,
                    status: mapTaskStatus(task.status),
                    priority: mapTaskPriority(task.priority),
                    assigneeIds: [],
                    labels: [],
                    dueDate: task.due_date ?? new Date().toISOString(),
                    // Copied only with its due date: a task without one gets today's, maybe before its start.
                    startDate: task.due_date ? task.start_date : null,
                }),
            );
        }

        return fetchProjectBundle(caller, duplicateId);
    });

    res.status(201).json({
        project: buildProjectDtoForUser(user, bundle),
        taskItems: buildBundleTaskDtos(user, bundle),
    });
});

export default router;
