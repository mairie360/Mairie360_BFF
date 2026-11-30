// The single registry of the BFF (and extendZodWithOpenApi) live in openapi-registry.ts.
import { ErrorResponse, bearerAuth, registry } from './openapi-registry';

export { bearerAuth, registry };

// Body of every error answer, shared by every module.
export const ErrorSchema = ErrorResponse;

