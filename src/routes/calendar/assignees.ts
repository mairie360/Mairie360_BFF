import { Router, Request, Response } from 'express';
import { apiErrorResponse, dateQueryParameter, registry } from '../../calendar-registry';
import { MAX_DATE_RANGE_DAYS, defaultDateRange, fetchKnownAssignees, parseDateRange } from './calendar_helpers';

const router = Router();

// ========================================
// Enregistrement OpenAPI
// ========================================

registry.registerPath({
  method: 'get',
  path: '/calendar/assignees',
  tags: ['Calendar'],
  summary: 'Get the assignable people',
  description: 'Loads every person who can be assigned to an event',
  parameters: [
    dateQueryParameter('from', false, 'Start date as YYYY-MM-DD (default: first day of the current month)'),
    dateQueryParameter('to', false, 'End date as YYYY-MM-DD (default: last day of the current month)'),
  ],
  responses: {
    200: {
      description: 'Assignable people',
      content: {
        'application/json': {
          schema: {
            type: 'array',
            items: { $ref: '#/components/schemas/CalendarAssignee' },
          },
        },
      },
    },
    400: apiErrorResponse(`Invalid parameters: dates not in the YYYY-MM-DD format, from after to, or more than ${MAX_DATE_RANGE_DAYS} days apart`),
    401: apiErrorResponse('Missing or invalid session'),
    500: apiErrorResponse('Unexpected server error'),
    429: apiErrorResponse('Calendar API rate limit reached: retry after the Retry-After header (seconds)'),
    502: apiErrorResponse('Calendar API or Core API is unavailable or failed'),
    503: apiErrorResponse('Calendar API, Core API or JWT_PUBLIC_KEY is not configured'),
  },
});

// ========================================
// Implementation
// ========================================

router.get('/', async (req: Request, res: Response) => {
  const defaults = defaultDateRange();
  // The range is still validated (400 on a bad one), though the answer no longer depends on it.
  parseDateRange(req.query.from ?? defaults.from, req.query.to ?? defaults.to);

  const assignees = await fetchKnownAssignees({ req, declared: [400, 401] });
  return res.status(200).json(assignees);
});

export default router;
