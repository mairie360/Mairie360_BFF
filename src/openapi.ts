import { OpenApiGeneratorV31 } from '@asteasolutions/zod-to-openapi';
import { bearerAuth, registry } from './openapi-registry';
import './routes/health';
import './routes/check_apis';
import './routes/user';
import './routes/admin';
import './routes/session';
import './routes/search';

// Runtime documentation and exported clients use the same mounted routes.
export const openApiDocument = new OpenApiGeneratorV31(registry.definitions).generateDocument({
  openapi: '3.1.0',
  // Snake_case like the Rust APIs: orval derives endpoints/bffMairie360.ts + getBffMairie360() from it.
  info: { title: 'bff_mairie360', version: '1.0.0' },
  // Session JWT in the `Authorization: Bearer` header, unless the operation declares `security: []`.
  security: [{ [bearerAuth.name]: [] }],
});
