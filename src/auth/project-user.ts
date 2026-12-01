import type { GetMeResponseView } from '@mairie360/mairie360-api-openapi/model';
import {
  asCaller, callUpstream, canonicalRoles, CORE_ROLES, HttpError, sessionRole, sessionUserId, type CoreRole,
} from '@mairie360/bffs-lib';
import type { NextFunction, Request, Response } from 'express';
import { coreApi } from '../clients/coreClient';

export const PROJECT_ROLES = CORE_ROLES;

export type ProjectRole = CoreRole;

/** Identity of the caller in Core: read only by the routes that show or filter by it. */
export type ProjectUserProfile = {
  name: string;
  email: string;
  groups: Array<{ id?: number; name: string }>;
};

export type ProjectUserContext = {
  id: number;
  role: ProjectRole;
  roles: ProjectRole[];
  /** Name and groups from Core API `GET /api/v1/user/me/`, read at most once per request and only when called. */
  profile: () => Promise<ProjectUserProfile>;
};

/** Core API `GET /api/v1/user/me/` as read here: every field is checked before use. */
type CoreMe = Partial<Record<keyof GetMeResponseView, unknown>>;

/** The project roles among `names`, ordered from the widest (Admin) to the narrowest (Guest): the lib's one role rule. */
function resolveRoles(names: readonly unknown[]): ProjectRole[] {
  return canonicalRoles(names);
}

/** Names of the roles Core lists (`roles`, or the deprecated `role` of an older Core). */
function coreRoleNames(me: CoreMe): unknown[] {
  return Array.isArray(me.roles) ? me.roles : [me.role];
}

function normalizeGroups(value: unknown): ProjectUserProfile['groups'] {
  if (!Array.isArray(value)) return [];

  return value.flatMap((group) => {
    if (typeof group !== 'object' || group === null) return [];

    const raw = group as { id?: unknown; name?: unknown };
    if (typeof raw.name !== 'string' || !raw.name.trim()) return [];
    const id = Number(raw.id);
    return [{
      ...(Number.isInteger(id) && id > 0 ? { id } : {}),
      name: raw.name.trim(),
    }];
  });
}

/**
 * The caller's Core profile. 401 before any call without a Bearer token, 503 when CORE_API_URL is missing; a Core
 * 401 (rejected session) is relayed, any other failure becomes a 502. Read from Core directly, never through BFF
 * User (MAIR-525). Idempotent read: retried once on a transient failure.
 */
async function readCoreMe(req: Request): Promise<CoreMe> {
  const { data } = await callUpstream('CORE_API', () => coreApi.getMe(asCaller('CORE_API', req, 5_000)), { declared: [401], retry: true });
  const body: unknown = data;
  // axios keeps the raw body when it is not parsable JSON.
  if (typeof body !== 'object' || body === null || Array.isArray(body)) {
    throw new HttpError(502, 'The CORE_API answer is invalid.');
  }
  return body as CoreMe;
}

function toProfile(me: CoreMe, id: number): ProjectUserProfile {
  const firstName = typeof me.first_name === 'string' ? me.first_name.trim() : '';
  const lastName = typeof me.last_name === 'string' ? me.last_name.trim() : '';
  return {
    name: `${firstName} ${lastName}`.trim() || `Utilisateur ${id}`,
    email: typeof me.email === 'string' ? me.email.trim() : '',
    groups: normalizeGroups(me.groups),
  };
}

/**
 * The caller's context. Their role comes from the verified token (`role` claim, MAIR-529) without any call; for a
 * token without that claim (or with an empty one), from Core's profile, which is then kept for `profile()`. The id is the `sub` of the
 * token `requireSession` verified (MAIR-474), never an id read from an answer.
 */
export async function loadProjectUserContext(req: Request): Promise<ProjectUserContext> {
  const id = sessionUserId(req);
  let me: Promise<CoreMe> | undefined;
  const readMe = () => (me ??= readCoreMe(req));
  const claimRole = sessionRole(req);
  const roles = resolveRoles(claimRole !== undefined ? [claimRole] : coreRoleNames(await readMe()));

  return {
    id,
    role: roles[0] ?? 'Guest',
    roles: roles.length > 0 ? roles : ['Guest'],
    profile: async () => toProfile(await readMe(), id),
  };
}

export function isGlobalProjectRole(role: ProjectRole): boolean {
  return role === 'Admin' || role === 'Maire';
}

export function canManageProjects(role: ProjectRole): boolean {
  return isGlobalProjectRole(role) || role === 'Responsable';
}

/** Resolves the caller's session once per request; failures end in the app's `errorHandler`. */
export async function projectUserContextMiddleware(req: Request, res: Response, next: NextFunction): Promise<void> {
  try {
    res.locals.projectUser = await loadProjectUserContext(req);
    next();
  } catch (error) {
    next(error);
  }
}

export function getProjectUserContext(res: Response): ProjectUserContext {
  const context = res.locals.projectUser as ProjectUserContext | undefined;
  if (!context) throw new HttpError(401, 'Missing user context.');
  return context;
}
