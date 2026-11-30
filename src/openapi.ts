import { OpenApiGeneratorV31 } from '@asteasolutions/zod-to-openapi';
import { bearerAuth, registry } from './openapi-registry';
import './routes/health';
import './routes/check_apis';
import './routes/user';
import './routes/admin';
import './routes/session';
import './routes/search';
import './routes/Project/close_project';
import './routes/Project/create_project';
import './routes/Project/create_task';
import './routes/Project/delete_project';
import './routes/Project/delete_task';
import './routes/Project/duplicate_project';
import './routes/Project/modify_project';
import './routes/Project/modify_task';
import './routes/Project/modify_task_status';
import './routes/Project/project_details';
import './routes/Project/projects_page';
import './routes/Project/task_collaboration';
import './routes/Project/archived_tasks';
import './routes/Project/statuses';
import './routes/Project/milestones';
import './routes/Project/members';
import './routes/Project/activity';
import './routes/Project/bulk_delete';
import './routes/Project/templates';
import './routes/Project/groups';
import './routes/calendar-routes';
import './routes/Messages';
import './routes/Elearning/admin_courses';
import './routes/Elearning/admin_stats';
import './routes/Elearning/admin_learners';
import './routes/Elearning/admin_agents';
import './routes/Elearning/certificate';
import './routes/Elearning/certificates';
import './routes/Elearning/content_file';
import './routes/Elearning/training_time';
import './routes/Elearning/catalog';
import './routes/Elearning/content_complete';
import './routes/Elearning/profile';
import './routes/Elearning/rating';
import './routes/Elearning/start';
import './routes/dashboard';
import './routes/settings';

// Runtime documentation and exported clients use the same mounted routes.
export const openApiDocument = new OpenApiGeneratorV31(registry.definitions).generateDocument({
  openapi: '3.1.0',
  // Snake_case like the Rust APIs: orval derives endpoints/bffMairie360.ts + getBffMairie360() from it.
  info: { title: 'bff_mairie360', version: '1.0.0' },
  // Session JWT in the `Authorization: Bearer` header, unless the operation declares `security: []`.
  security: [{ [bearerAuth.name]: [] }],
});
