import { Router, Request, Response } from 'express';
import { apiErrorResponses, type ApiErrorStatus, registry, ProjectTaskParams, UpdateTaskStatusBody, ProjectTask, ErrorResponse } from '../../project-registry';
import { HttpError, parseRequest } from '@mairie360/bffs-lib';
import {
    buildTaskDtoForUser,
    mapTaskStatusToBackend,
    patchTaskOnApi,
    type PatchTaskView,
    requireTaskParams,
    statusIdToBackend,
} from './project_helpers';
import { requireTaskStatusUpdate } from './project_access';
import { getProjectUserContext } from '../../auth/project-user';
import { callerOf, getTaskWithMembers } from '../../services/projectData';

const router = Router();

// Error statuses of the contract; any other upstream status becomes a 502 (callUpstream).
const ERROR_STATUSES = [400, 401, 403, 404, 409, 500, 502, 503] as const satisfies readonly ApiErrorStatus[];

registry.registerPath({
    method: 'patch',
    path: '/projects/{projectId}/tasks/{taskId}/status',
    tags: ['Projects'],
    summary: 'Update the status of an existing task of a project',

    request: {
        params: ProjectTaskParams,
        body: {
            required: true,
            content: {
                'application/json': {
                    schema: UpdateTaskStatusBody,
                },
            },
        },
    },

    responses: {
        ...apiErrorResponses(...ERROR_STATUSES),
        200: {
            description: 'Task status updated',
            content: {
                'application/json': {
                    schema: ProjectTask,
                },
            },
        },

        400: {
            description: 'Validation error',
            content: {
                'application/json': {
                    schema: ErrorResponse,
                },
            },
        },

        404: {
            description: 'Project or task not found',
            content: {
                'application/json': {
                    schema: ErrorResponse,
                },
            },
        },
    },
});

router.patch('/:projectId/tasks/:taskId/status', async (req: Request, res: Response) => {
    const params = parseRequest(ProjectTaskParams, req.params, 'params');
    const body = parseRequest(UpdateTaskStatusBody, req.body, 'body');
    const { projectId, taskId } = requireTaskParams(params);
    const caller = callerOf(req, ERROR_STATUSES);

    const { user, projectCanManage } = await requireTaskStatusUpdate(caller, getProjectUserContext(res), projectId, taskId);
    // A status of the project (MAIR-566) wins; a category alone takes the first status of it in the project.
    const patch: PatchTaskView = body.statusId !== undefined
        ? statusIdToBackend(body.statusId)
        : { status: mapTaskStatusToBackend(body.status!) };
    await patchTaskOnApi(caller, projectId, taskId, patch);

    // The task alone and the members that name its assignee, not every task of the project (MAIR-474).
    const updated = await getTaskWithMembers(caller, projectId, taskId);
    if (!updated) throw new HttpError(404, 'Task not found after update');

    res.status(200).json(buildTaskDtoForUser(user, updated.task, updated.users, projectCanManage));
});

export default router;
