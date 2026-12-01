import {
  GlobalSearchQuerySchema,
  GlobalSearchResponseSchema,
  SEARCH_DEFAULT_LIMIT,
  SEARCH_MAX_LENGTH,
  SEARCH_MAX_LIMIT,
  SEARCH_MIN_LENGTH,
  SEARCH_MODULES,
  globalSearch,
  noStore,
  parseRequest,
  requireSession,
} from '@mairie360/bffs-lib';
import type { z } from 'zod';
import { Router } from 'express';
import { logger } from '../logger';
import { ErrorResponse, registry } from '../openapi-registry';

const router = Router();

// The header's global search: the lib queries the business API with the caller's token and merges the results by
// module. The merged API serves one search per module under its domain (the lib asks the bare `/api/v1/search`, which
// the merged API answers for every module at once), so each module is asked on its own path. A module that cannot
// answer (failure, timeout) is listed in `unavailable`. clone(): the lib builds its schemas before extendZodWithOpenApi() (like the error envelope).
const SearchResponseSchema = registry.register('GlobalSearchResponse', GlobalSearchResponseSchema.clone());

const errorResponse = (description: string) => ({ description, content: { 'application/json': { schema: ErrorResponse } } });

registry.registerPath({
  method: 'get',
  path: '/search',
  tags: ['Search'],
  summary: 'Search every module',
  description:
    'Searches the agents, projects and tasks, events, conversations and messages, and courses the caller may see, '
    + 'through the business APIs. A module whose API cannot answer is listed in `unavailable`.',
  parameters: [
    {
      name: 'q',
      in: 'query',
      required: true,
      description: `Searched text, ${SEARCH_MIN_LENGTH} to ${SEARCH_MAX_LENGTH} characters once trimmed, without control characters`,
      schema: { type: 'string', minLength: SEARCH_MIN_LENGTH, maxLength: SEARCH_MAX_LENGTH, example: 'dupont' },
    },
    {
      name: 'limit',
      in: 'query',
      required: false,
      description: `Most results per module (default ${SEARCH_DEFAULT_LIMIT})`,
      schema: { type: 'integer', minimum: 1, maximum: SEARCH_MAX_LIMIT, example: SEARCH_DEFAULT_LIMIT },
    },
  ],
  responses: {
    200: {
      description: 'Results grouped by module, and the modules that could not answer',
      content: { 'application/json': { schema: SearchResponseSchema } },
    },
    400: errorResponse('Invalid `q` or `limit`'),
    401: errorResponse('Missing or invalid session'),
    500: errorResponse('Unexpected server error'),
    503: errorResponse('JWT_PUBLIC_KEY is not configured'),
  },
});

const MODULE_SEARCH_PATHS = {
  agents: '/api/v1/user/search',
  projects: '/api/v1/projects/search',
  calendar: '/api/v1/calendar/search',
  messages: '/api/v1/chats/search',
  elearning: '/api/v1/formations/search',
} as const;

router.get('/', noStore, requireSession, async (req, res) => {
  // First, so the errors (400, 401) are never cached either.
  res.setHeader('Cache-Control', 'no-store');
  const query = parseRequest(GlobalSearchQuerySchema, req.query, 'query');
  const answers = await Promise.all(
    SEARCH_MODULES.map((module) =>
      globalSearch(req, query, {
        logger,
        modules: [module],
        fetch: (input, init) => {
          const url = new URL(input instanceof Request ? input.url : input);
          url.pathname = MODULE_SEARCH_PATHS[module];
          return fetch(url, init);
        },
      }),
    ),
  );
  const body: z.infer<typeof GlobalSearchResponseSchema> = {
    groups: answers.flatMap((answer) => answer.groups),
    unavailable: answers.flatMap((answer) => answer.unavailable),
  };
  res.status(200).json(body);
});

export default router;
