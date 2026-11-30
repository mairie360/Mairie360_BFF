import 'dotenv/config';
import {
  apiOnlyHeaders, errorHandler, noStore, notFoundHandler, parseTrustProxy, requestLogger, requireSession, securityHeaders,
} from '@mairie360/bffs-lib';
import express from 'express';
import swaggerUi from 'swagger-ui-express';
import { openApiDocument } from './openapi';
import { logger } from './logger';
import adminRouter from './routes/admin';
import checkApis from './routes/check_apis';
import healthRouter from './routes/health';
import searchRouter from './routes/search';
import sessionRouter from './routes/session';
import userRouter from './routes/user';
import projectsPageRouter from './routes/Project/projects_page';
import projectDetailsRouter from './routes/Project/project_details';
import createProjectRouter from './routes/Project/create_project';
import modifyProjectRouter from './routes/Project/modify_project';
import deleteProjectRouter from './routes/Project/delete_project';
import duplicateProjectRouter from './routes/Project/duplicate_project';
import createTaskRouter from './routes/Project/create_task';
import modifyTaskRouter from './routes/Project/modify_task';
import modifyTaskStatusRouter from './routes/Project/modify_task_status';
import deleteTaskRouter from './routes/Project/delete_task';
import closeProjectRouter from './routes/Project/close_project';
import taskCollaborationRouter from './routes/Project/task_collaboration';
import archivedTasksRouter from './routes/Project/archived_tasks';
import statusesRouter from './routes/Project/statuses';
import milestonesRouter from './routes/Project/milestones';
import membersRouter from './routes/Project/members';
import activityRouter from './routes/Project/activity';
import bulkDeleteRouter from './routes/Project/bulk_delete';
import templatesRouter from './routes/Project/templates';
import projectGroupsRouter from './routes/Project/groups';
import { projectUserContextMiddleware } from './auth/project-user';
import calendarRouter from './routes/calendar-routes';
import catalogRouter from './routes/Elearning/catalog';
import profileRouter from './routes/Elearning/profile';
import contentCompleteRouter from './routes/Elearning/content_complete';
import ratingRouter from './routes/Elearning/rating';
import startRouter from './routes/Elearning/start';
import adminCoursesRouter from './routes/Elearning/admin_courses';
import adminStatsRouter from './routes/Elearning/admin_stats';
import adminLearnersRouter from './routes/Elearning/admin_learners';
import adminAgentsRouter from './routes/Elearning/admin_agents';
import certificateRouter from './routes/Elearning/certificate';
import certificatesRouter from './routes/Elearning/certificates';
import contentFileRouter from './routes/Elearning/content_file';
import trainingTimeRouter from './routes/Elearning/training_time';
import dashboardRouter from './routes/dashboard';
import messagesRouter from './routes/Messages';
import settingsRouter from './routes/settings';

export const app = express();
app.disable('x-powered-by');
// Client IP (req.ip) of the request logs: behind the ingress/fronts, set TRUST_PROXY (hop count or
// trusted subnets) so that req.ip comes from X-Forwarded-For; unset = the TCP peer is the client.
app.set('trust proxy', parseTrustProxy(process.env.TRUST_PROXY));
// First: every request gets an id and one JSON log line when it ends (method, route, status, duration; MAIR-531).
app.use(requestLogger({ logger }));
// Security headers shared by every BFF, then the stricter API-only ones (default-src 'none') everywhere but
// /docs. Both run before body parsing, so they also cover body-parse error responses.
app.use(securityHeaders);
app.use(apiOnlyHeaders());

app.use(express.json());

// Interactive documentation, and the JSON spec: /openapi.json is the target of the ZAP scan
// (docker-compose-security.yml), /swagger.json is read by the CI composite action.
app.use('/docs', swaggerUi.serve, swaggerUi.setup(openApiDocument));
app.get(['/openapi.json', '/swagger.json'], (_req, res) => res.json(openApiDocument));

// Session-bound routers set Cache-Control: no-store and require the Bearer header themselves (MAIR-429).
app.use('/health', healthRouter);
app.use('/check_apis', checkApis);
app.use('/user', userRouter);
app.use('/session', sessionRouter);
// Alias kept for the fronts and the BFFs that call GET /me.
app.use('/', sessionRouter);
app.use('/admin', adminRouter);
// The header's global search, over every business API (noStore + requireSession in the router).
app.use('/search', searchRouter);

// Project module. Session-bound: never cached, 401 before any upstream call without a Bearer token verified with
// Core's public key (requireSession), then the caller's roles are read from the token (Core API for an older token).
// Project API checks that the session was not revoked.
app.use(['/projects-page', '/projects', '/project-templates', '/project-groups'], noStore, requireSession, projectUserContextMiddleware);
app.use('/projects-page', projectsPageRouter);
// Before the `/:projectId` routes: `bulk-delete` is not a project id.
app.use('/projects', bulkDeleteRouter);
app.use('/projects', projectDetailsRouter);
app.use('/projects', createProjectRouter);
app.use('/projects', modifyProjectRouter);
app.use('/projects', deleteProjectRouter);
app.use('/projects', duplicateProjectRouter);
app.use('/projects', createTaskRouter);
app.use('/projects', modifyTaskRouter);
app.use('/projects', modifyTaskStatusRouter);
app.use('/projects', deleteTaskRouter);
app.use('/projects', closeProjectRouter);
app.use('/projects', taskCollaborationRouter);
app.use('/projects', archivedTasksRouter);
app.use('/projects', statusesRouter);
app.use('/projects', milestonesRouter);
app.use('/projects', membersRouter);
app.use('/projects', activityRouter);
app.use('/project-templates', templatesRouter);
app.use('/project-groups', projectGroupsRouter);

// Calendar module (noStore + requireSession in the router).
app.use('/calendar', calendarRouter);

// E-learning module. Session-bound: never cached, 401 before any upstream call without a verified Bearer token.
const elearningSession = [noStore, requireSession];
app.use('/elearning/catalog', elearningSession, catalogRouter);
app.use('/elearning/profile', elearningSession, profileRouter);
app.use('/elearning/courses', elearningSession, contentCompleteRouter, ratingRouter, startRouter, certificateRouter, contentFileRouter);
app.use('/elearning/training-time', elearningSession, trainingTimeRouter);
app.use('/elearning/certificates', elearningSession, certificatesRouter);
app.use('/elearning/admin/courses', elearningSession, adminCoursesRouter, adminLearnersRouter);
app.use('/elearning/admin/agents', elearningSession, adminAgentsRouter);
app.use('/elearning/admin/stats', elearningSession, adminStatsRouter);

// Dashboard module: read-only aggregation over the business APIs, session-bound.
app.use('/dashboard', noStore, requireSession, dashboardRouter);

// Settings module: the agent's own profile, preferences and security (second factor, passkeys, sessions, password).
// Never cached; the router checks the session itself.
app.use('/settings', noStore, settingsRouter);

// Messaging module: its routes sit at the root (/conversations, /direct-messages, /messaging...), behind noStore and
// requireSession in the router. Mounted last: the routers above keep their own paths.
app.use('/', messagesRouter);

// Unknown routes and every error end in the shared envelope `{ error: { code, message, details } }`:
// the status of the error is kept (400 for an unparsable body, 401, 404, 409, 502, 503...) and anything
// unexpected becomes a 500 without leaking its message.
app.use(notFoundHandler);
app.use(errorHandler({ logger }));

export default app;
