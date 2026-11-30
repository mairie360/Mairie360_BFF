import { checkApis, checkApisResponseSchema, withoutSession } from '@mairie360/bffs-lib';
import { Router } from 'express';
import { coreApi } from '../clients/coreClient';
import calendarApi from '../clients/calendarClient';
import elearningClient from '../clients/elearningClient';
import messageClient from '../clients/messageClient';
import { projectApi } from '../clients/projectClient';
import { logger } from '../logger';
import { registry } from '../openapi-registry';

const router = Router();

/** Timeout of each availability probe, in ms. */
const PROBE_TIMEOUT_MS = 5_000;

// One `<name>: Connected | Unreachable` entry per upstream the BFF calls, probed through the /health operation
// of its contract at the same address as the real calls (`<SERVICE>_URL` + `<SERVICE>_PORT`), without a session.
const UPSTREAMS = {
  core_api: () => coreApi.health(withoutSession('CORE_API', PROBE_TIMEOUT_MS)),
  project_api: () => projectApi.health(withoutSession('PROJECT_API', PROBE_TIMEOUT_MS)),
  calendar_api: () => calendarApi.health(withoutSession('CALENDAR_API', PROBE_TIMEOUT_MS)),
  message_api: () => messageClient.health(withoutSession('MESSAGE_API', PROBE_TIMEOUT_MS)),
  elearning_api: () => elearningClient.health(withoutSession('ELEARNING_API', PROBE_TIMEOUT_MS)),
};

export const CheckApisResponseSchema = registry.register('CheckApisResponse', checkApisResponseSchema(['core_api', 'project_api', 'calendar_api', 'message_api', 'elearning_api']));

registry.registerPath({
  method: 'get',
  path: '/check_apis',
  security: [],
  tags: ['Connectivity'],
  summary: 'Checks that the upstream APIs are reachable',
  responses: {
    200: { description: 'Every upstream is reachable', content: { 'application/json': { schema: CheckApisResponseSchema } } },
    502: { description: 'At least one upstream is unreachable or not configured', content: { 'application/json': { schema: CheckApisResponseSchema } } },
  },
});

// The network detail (host, port, error code) is only logged, never sent to the client.
router.get('/', checkApis(UPSTREAMS, { logger }));

export default router;
