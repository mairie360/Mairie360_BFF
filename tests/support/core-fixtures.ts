import { type EddsaTokenOptions, eddsaToken } from './session-keys';
import { AxiosHeaders, type AxiosResponse, type RawAxiosResponseHeaders } from 'axios';
import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';
import type {
  AdminGetRolesResultView,
  AdminListUsersResultView,
  AdminUserRow,
  GetGroupResultView,
  GetGroupUsersResultView,
  GetGroupsResultView,
  GetMeResponseView,
  GetSessionsResultView,
  GetUserResponseView,
  Group,
  HistoryResponseView,
  PostGroupResultView,
  Role,
  SessionSchema,
} from '@mairie360/mairie360-api-openapi/model';
import type { OpenApiContract } from './openapi-contract';
import { loadOrvalContract } from './orval-contract';

// Réponses Core API typées par les modèles du paquet @mairie360/mairie360-api-openapi installé : un champ ajouté,
// retiré ou renommé par le contrat fait échouer la compilation des tests. Elles sont en plus validées à
// l'exécution contre le contrat reconstruit (upstream-contracts.test.ts, mock HTTP). Jetons de session des tests.

/** Chemins des opérations Core API, tels que les construit le client généré (helpers `get*Url`). */
export const coreApiUrls = getMairie360API();

/** Réponse axios complète telle que la renvoie le client généré (`*Result`), pour les mocks de module. */
export function axiosResponse<T>(data: T, status = 200, headers: RawAxiosResponseHeaders = {}): AxiosResponse<T> {
  return { data, status, statusText: 'OK', headers, config: { headers: new AxiosHeaders() } };
}

export function group(id: number, overrides: Partial<Group> = {}): Group {
  return { id, name: `Groupe ${id}`, description: `Description ${id}`, owner_id: 1, ...overrides };
}

export const groupsResult = (groups: Group[]): GetGroupsResultView => ({ groups });
export const groupResult = (found: Group): GetGroupResultView => ({ group: found });
export const groupMembers = (users: number[]): GetGroupUsersResultView => ({ users });
export const postGroupResult = (id: number): PostGroupResultView => ({ id });

export function role(id: number, overrides: Partial<Role> = {}): Role {
  return { id, name: `Rôle ${id}`, description: `Description du rôle ${id}`, can_be_deleted: true, modules: ['dashboard'], ...overrides };
}

export const rolesResult = (roles: Role[]): AdminGetRolesResultView => ({ roles });

export function session(id: string, overrides: Partial<SessionSchema> = {}): SessionSchema {
  return {
    id,
    device_info: 'Firefox',
    ip_address: '127.0.0.1',
    created_at: '2026-09-15T08:00:00Z',
    expires_at: '2026-09-22T08:00:00Z',
    revoked_at: null,
    ...overrides,
  };
}

export const sessionsResult = (sessions: SessionSchema[]): GetSessionsResultView => ({ sessions });
export const historyResult = (sessions: SessionSchema[]): HistoryResponseView => ({ sessions });

export function meResponse(overrides: Partial<GetMeResponseView> = {}): GetMeResponseView {
  // Core >= 2.0.0: `role` is the first of `roles`, so a fixture overriding `role` alone holds that role only.
  const role = overrides.role ?? 'Admin';
  return {
    email: 'alice@mairie.test',
    first_name: 'Alice',
    last_name: 'Martin',
    phone: '+33123456789',
    role,
    roles: role ? [role] : [],
    status: 'active',
    groups: [group(1)],
    has_photo: false,
    // MAIR-916: the modules the role opens, in navigation order (Admin opens every one).
    modules: role === 'Admin' ? ['dashboard', 'projects', 'calendar', 'messages', 'training', 'admin', 'settings'] : ['dashboard'],
    ...overrides,
  };
}

export function userResponse(overrides: Partial<GetUserResponseView> = {}): GetUserResponseView {
  // `modules` is only answered by /user/me/ (MAIR-916).
  const user: Partial<GetMeResponseView> = meResponse();
  delete user.modules;
  return { ...(user as GetMeResponseView), is_archived: false, ...overrides };
}

export function adminUserRow(overrides: Partial<AdminUserRow> = {}): AdminUserRow {
  // Core >= 2.1.0 (MAIR-564): a user holds one role, `role`; the deprecated `roles` holds at most that one.
  const role = overrides.role !== undefined ? overrides.role : { id: 1, name: 'Admin' };
  return {
    id: 1,
    first_name: 'Admin',
    last_name: 'User',
    email: 'admin@mairie360.fr',
    phone_number: null,
    status: 'active',
    account_status: 'active',
    is_archived: false,
    role,
    roles: role ? [role] : [],
    active_sessions: 0,
    last_login_at: null,
    two_factor: { methods: [], last_verified_at: null },
    service: null,
    ...overrides,
  };
}

/** Page de `GET /api/v1/admin/users/` (AdminListUsersResultView). */
export function adminUsersPage(users: AdminUserRow[], overrides: Partial<AdminListUsersResultView> = {}): AdminListUsersResultView {
  return { users, page: 1, page_size: 20, total: users.length, total_pages: users.length === 0 ? 0 : 1, ...overrides };
}

/**
 * EdDSA session token signed like Core signs it (MAIR-680): `requireSession` / `requireAdmin` verify it locally
 * with `JWT_PUBLIC_KEY`, Core API (mocked) receives it unchanged. `privateKey` signs it with another key.
 */
export function sessionToken(userId: number, options: EddsaTokenOptions = {}): string {
  return eddsaToken(userId, options);
}

export const expiredToken = (userId: number) => sessionToken(userId, { expiresIn: -60 });

/** Contrat Core API reconstruit depuis le paquet installé : le BFF n'appelle que ses opérations. */
export function loadCoreApiContract(): OpenApiContract {
  return loadOrvalContract('@mairie360/mairie360-api-openapi');
}

export { JWT_PUBLIC_KEY, useSessionPublicKey } from './session-keys';
