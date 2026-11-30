import { parseRequest } from '@mairie360/bffs-lib';
import { Router, Request, Response } from 'express';
import {
  ErrorResponse,
  CourseActionResponse,
  CourseIdParams,
  registry,
  sessionErrorResponses,
} from '../../elearning-registry';
import { nextContentId } from './elearning_helpers';
import { loadCourse } from './elearning_upstream';

const router = Router();

registry.registerPath({
  method: 'post',
  path: '/elearning/courses/{courseId}/start',
  tags: ['E-learning'],
  summary: 'Starts or resumes a course',
  description:
    'Returns the course with its progress, the next content to open and the course URL. Nothing is written: the E-learning API records the start of a course when its first chapter is completed.',
  request: {
    params: CourseIdParams,
  },
  responses: {
    200: {
      description: 'Course to start or resume',
      content: {
        'application/json': {
          schema: CourseActionResponse,
        },
      },
    },
    400: {
      description: 'Invalid request payload',
      content: {
        'application/json': {
          schema: ErrorResponse,
        },
      },
    },
    404: {
      description: 'Unknown course, or the caller is not enrolled in it',
      content: {
        'application/json': {
          schema: ErrorResponse,
        },
      },
    },
    ...sessionErrorResponses,
    500: {
      description: 'Unexpected server error',
      content: {
        'application/json': {
          schema: ErrorResponse,
        },
      },
    },
  },
});

router.post('/:courseId/start', async (req: Request, res: Response) => {
  const { courseId } = parseRequest(CourseIdParams, req.params, 'params');
  // No body: the former free-text `source` was never used, and only gave a scanner a parameter to inject into.

  // No profile read (MAIR-525): `requireSession` verified the token and the E-learning API checks the session again.
  const course = await loadCourse(req, courseId);
  const next = nextContentId(course);

  return res.status(200).json({
    course,
    ...(next ? { nextContentId: next } : {}),
    redirectUrl: `/courses/${course.id}`,
  });
});

export default router;
