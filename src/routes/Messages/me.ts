import { Router } from 'express';
import {
    CurrentUserResponse,
    errorResponses,
    registry,
} from '../../message-registry';
import { getCurrentUser } from './message_helpers';

const router = Router();

registry.registerPath({
    method: 'get',
    path: '/messaging/me',
    tags: ['Profile'],
    summary: 'Get the messaging profile of the current user',
    responses: {
        200: {
            description: 'Profile of the current user',
            content: {
                'application/json': {
                    schema: CurrentUserResponse,
                },
            },
        },
        ...errorResponses({
            401: 'Missing or invalid session',
            502: 'Core API is unavailable or failed',
            503: 'Core API is not configured on the BFF',
        }),
    },
});

router.get('/', async (req, res) => {
    res.status(200).json(await getCurrentUser({ req, declared: [401] }));
});

// Profile edits are not served here: they go through BFF_Settings (PATCH /settings/profile) → Core_API (PATCH /api/v1/user/me).

export default router;
