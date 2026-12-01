import path from 'node:path';
import { readFileSync } from 'node:fs';
import type { Express } from 'express';
import request from 'supertest';
import type { ChatView, MessageView } from '@mairie360/mairie360-api-openapi/model';
import type { ListDirectoryUsersParams } from '@mairie360/mairie360-api-openapi/model';
import type { ProjectListItemView, TaskView } from '@mairie360/mairie360-api-openapi/model';
import type { EventView } from '@mairie360/mairie360-api-openapi/model';

// Tous les services amont (Message API, Core API pour l'annuaire, Project API et Calendar API, jamais un autre BFF :
// MAIR-525) sont servis
// par de vrais serveurs locaux pilotés par les contrats reconstruits depuis leurs paquets @mairie360/*-openapi
// installés (tests/support/orval-contract.ts) : chaque requête du BFF (chemin, paramètres, corps JSON) et
// chaque réponse de succès simulée est validée contre ces contrats. Les corps simulés sont typés par les
// modèles générés et les chemins attendus viennent des helpers d'URL des clients générés.

import { ContractMockServer } from './support/contract-mock-server';
import { OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract } from './support/orval-contract';
import {
  authorizationFor, calendarApiUrls, calendarResult, eventView, chatResult, chatUsers, chatView, chatsResult, coreApiUrls,
  directChatView, acknowledgeReadResult, createChatResult, directoryUsers, messageApiUrls, messageView, postMessageResult, projectApiUrls, projectResult, eventResult,
  projectListItem, projectsResult, sessionToken, systemNoteView, taskView, tasksResult, tokenFor, users,
} from './support/upstream-fixtures';
import { MAX_PROJECT_DETAILS, PROJECTS_PAGE_LIMIT } from '../src/routes/Messages/business_references';
import { captureLogs } from './support/logs';

const { agent, sophie, thomas } = users;

const messageApi = new ContractMockServer('MESSAGE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const coreApi = new ContractMockServer('CORE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const projectApi = new ContractMockServer('PROJECT_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const calendarApi = new ContractMockServer('CALENDAR_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const mocks = [messageApi, coreApi, projectApi, calendarApi];
const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));

// Gabarits du contrat de l'API fusionnée, module Message sous /chats (clés des mocks) ; les chemins concrets attendus viennent de messageApiUrls.
const MESSAGE_API = {
  chats: '/api/v1/chats/',
  direct: '/api/v1/chats/direct/',
  chat: '/api/v1/chats/{chatId}/',
  messages: '/api/v1/chats/{chatId}/messages/',
  users: '/api/v1/chats/{chatId}/users/',
  member: '/api/v1/chats/{chatId}/users/{userId}/',
  read: '/api/v1/chats/{chatId}/read/',
  message: '/api/v1/chats/{chatId}/messages/{messageId}/',
  reactions: '/api/v1/chats/{chatId}/messages/{messageId}/reactions/',
  search: '/api/v1/chats/{chatId}/search/',
  mentionGroups: '/api/v1/chats/{chatId}/mention-groups/',
  health: '/health',
} as const;
const CORE_API = { directory: '/api/v1/user/', me: '/api/v1/user/me/', health: '/health' } as const;
const PROJECT_API = {
  projects: '/api/v1/projects/', tasks: '/api/v1/projects/{projectId}/tasks/',
  project: '/api/v1/projects/{projectId}/', task: '/api/v1/projects/{projectId}/tasks/{taskId}/',
} as const;
const CALENDAR_API = { calendar: '/api/v1/calendar', event: '/api/v1/events/{eventId}/' } as const;

let app: Express;

beforeAll(async () => {
  await Promise.all(mocks.map((mock) => mock.start()));
  // Upstream URLs are read on every call (MAIR-431); a full URL and a host + port pair are both covered.
  // Former service-token fallback: it must be ignored even when set (MAIR-224).
  process.env.DEFAULT_JWT_TOKEN = 'Bearer service-token-must-not-leak';
  process.env.MESSAGE_API_URL = messageApi.url;
  const coreApiUrl = new URL(coreApi.url);
  process.env.CORE_API_URL = coreApiUrl.hostname;
  process.env.CORE_API_PORT = coreApiUrl.port;
  process.env.PROJECT_API_URL = projectApi.url;
  process.env.CALENDAR_API_URL = calendarApi.url;
  ({ app } = await import('../src/app'));
});
afterAll(async () => { await Promise.all(mocks.map((mock) => mock.stop())); });

beforeEach(() => {
  jest.clearAllMocks();
  captureLogs();
  for (const mock of mocks) mock.reset();
  // Annuaire Core : la recherche et la sélection par identifiants sont appliquées comme par Core API.
  const directory = [agent, sophie, thomas];
  coreApi.on('get', CORE_API.directory, ({ url }) => {
    const { ids, search } = Object.fromEntries(url.searchParams) as Pick<ListDirectoryUsersParams, 'ids' | 'search'>;
    const wanted = ids?.split(',').map(Number);
    const needle = search?.toLowerCase();
    return {
      body: directoryUsers(directory.filter((user) => {
        const matchesIds = !wanted || wanted.includes(user.id);
        const fullName = `${user.first_name} ${user.last_name} ${user.email}`.toLowerCase();
        return matchesIds && (!needle || fullName.includes(needle));
      })),
    };
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  expect(mocks.flatMap((mock) => mock.violations)).toEqual([]);
});

type MessageApiScenario = {
  /** The caller's chats, newest first: served by the list, and as the `chat` header of a chat page. */
  chats?: ChatView[];
  messages?: Record<number, MessageView[]>;
  members?: Record<number, number[]>;
  createdChatId?: number;
  /** Chat that `POST /api/v1/direct/` finds or creates. */
  directChatId?: number;
  postedMessageId?: number;
};

/** `[first_name, last_name]` of the test agents: what Message API reads from `users`. */
const MEMBER_NAMES: Record<number, [string, string]> = Object.fromEntries(
  [agent, sophie, thomas].map((user) => [user.id, [user.first_name, user.last_name]]),
);

/** `limit` / `offset` of a paginated Message API listing, with its defaults (50, 0). */
function offsetPage(url: URL) {
  const limit = Number(url.searchParams.get('limit') ?? 50);
  const offset = Number(url.searchParams.get('offset') ?? 0);
  return { start: offset, end: offset + limit };
}

/** `sub` of a test token (the Message API user of the request). */
function callerOf(authorization: string | undefined): number {
  const payload = authorization?.split('.')[1] ?? '';
  return Number(JSON.parse(Buffer.from(payload, 'base64url').toString()).sub);
}

function mockMessageApi({ chats = [], messages = {}, members = {}, createdChatId = 12, directChatId = 12, postedMessageId = 31 }: MessageApiScenario = {}) {
  const fullName = (id: number) => (MEMBER_NAMES[id] ?? ['Agent', `Numéro ${id}`]).join(' ').toLowerCase();
  // The list is paginated and searched like the real API: `limit` (default 50), `offset`, `search` on the name of the
  // chat or of a member other than the caller, `has_more`.
  messageApi.on('get', MESSAGE_API.chats, ({ url, headers }) => {
    const { start, end } = offsetPage(url);
    const needle = url.searchParams.get('search')?.toLowerCase();
    const caller = callerOf(headers.authorization);
    const found = needle === undefined ? chats : chats.filter((chat) => chat.name.toLowerCase().includes(needle)
      || (members[chat.id] ?? []).some((id) => id !== caller && fullName(id).includes(needle)));
    return { body: chatsResult(found.slice(start, end), end < found.length) };
  });
  messageApi.on('post', MESSAGE_API.chats, { body: createChatResult(createdChatId) });
  messageApi.on('post', MESSAGE_API.direct, { body: { id: directChatId, created: false } });
  messageApi.on('get', MESSAGE_API.chat, ({ pathParams, url }) => {
    const chatId = Number(pathParams.chatId);
    const found = messages[chatId];
    // 404 answered by the real API for an unknown chat; errors are not typed by orval.
    if (!found) return { status: 404, raw: 'Chat not found', contentType: 'text/plain', outOfContract: true };
    // The `limit` latest messages older than `before`, oldest first, like the real API, with the chat itself.
    const limit = Number(url.searchParams.get('limit') ?? 50);
    const before = url.searchParams.get('before');
    const older = before === null ? found : found.filter((message) => message.id < Number(before));
    const page = older.slice(-limit);
    const header = chats.find((chat) => chat.id === chatId) ?? chatView(chatId);
    return { body: chatResult(header, page, older.length > page.length ? page[0]!.id : null) };
  });
  messageApi.on('delete', MESSAGE_API.member, { status: 200 });
  // Like the real API: the posted message comes back as the history reads it, its quote included.
  messageApi.on('post', MESSAGE_API.messages, ({ pathParams, headers, body }) => {
    const posted = (body ?? {}) as Partial<Pick<MessageView, 'content' | 'citation' | 'mentions' | 'mentions_everyone' | 'group_mentions' | 'links'>>;
    const quoted = (messages[Number(pathParams.chatId)] ?? []).find((message) => message.id === posted.citation);
    return {
      body: postMessageResult(postedMessageId, messageView(postedMessageId, callerOf(headers.authorization), {
        content: posted.content ?? '',
        citation: posted.citation ?? null,
        mentions: posted.mentions ?? [],
        mentions_everyone: posted.mentions_everyone ?? false,
        group_mentions: posted.group_mentions ?? [],
        links: posted.links ?? [],
        quoted: quoted ? { id: quoted.id, sender_id: quoted.sender_id, excerpt: quoted.content.slice(0, 100), deleted: false } : null,
      })),
    };
  });
  messageApi.on('get', MESSAGE_API.users, ({ pathParams, url }) => {
    const ids = members[Number(pathParams.chatId)] ?? [];
    const { start, end } = offsetPage(url);
    return { body: chatUsers(ids.slice(start, end), end < ids.length, MEMBER_NAMES) };
  });
}

/** Réponse documentée par le contrat du BFF (statut + schéma). */
function expectBffContract(method: string, pathname: string, response: request.Response) {
  const match = bffContract.match(method, pathname);
  expect(match?.template).toBeDefined();
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema) expect(bffContract.validate(schema, response.body)).toEqual([]);
}

/** Error in the envelope shared by every BFF (`ErrorResponse`, @mairie360/bffs-lib): `{ error: { code, message, details } }`. */
function expectApiError(response: request.Response, status: number, code: string) {
  expect(response.status).toBe(status);
  expect(bffContract.validate(bffContract.schema('ErrorResponse'), response.body)).toEqual([]);
  expect(response.body.error.code).toBe(code);
}

/** Appels reçus par un service simulé, sous la forme `MÉTHODE chemin?query` (tels que les construisent les clients générés). */
const upstreamSequence = (mock: ContractMockServer) => mock.requests.map((call) => `${call.method} ${call.url.pathname}${call.url.search}`);
const called = (method: string, url: string) => `${method} ${url}`;
/** What a message without tags, reaction nor edit carries since messaging V2 (MAIR-1154). */
const V2_DEFAULTS = { kind: 'user', deleted: false, mentionsEveryone: false, groupMentions: [], links: [], reactions: [] };
/** First page of a paginated Message API listing, as the BFF asks for it (largest page). */
const FIRST_PAGE = { limit: 100, offset: 0 };

describe('Message BFF with contract-driven Message API, Core API, Project API and Calendar API mocks', () => {
  describe('conversations', () => {
    test('GET /conversations lists one page with ONE Message API call and forwards the session (MAIR-507)', async () => {
      mockMessageApi({ chats: [chatView(4, 'Équipe communication', 3, 8), chatView(5, 'Conseil municipal', 0, 1)] });

      const response = await request(app).get('/conversations').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations', response);
      expect(response.body).toEqual({ conversations: [
        { id: 'conversation-4', name: 'Équipe communication', department: '8 membres', kind: 'group', initials: 'ÉC', unreadCount: 3, memberCount: 8 },
        { id: 'conversation-5', name: 'Conseil municipal', department: '1 membre', kind: 'group', initials: 'CM', unreadCount: 0, memberCount: 1 },
      ] });
      // No call per conversation, no call to Core API: the list carries what it displays.
      expect(upstreamSequence(messageApi)).toEqual([called('GET', messageApiUrls.getGetChatsUrl({ limit: 20, offset: 0 }))]);
      expect(messageApi.requests.every((call) => call.headers.authorization === authorizationFor(agent.id))).toBe(true);
      expect(coreApi.requests).toEqual([]);
    });

    test('GET /conversations shows a direct conversation under the name Message API gives it, with its contact', async () => {
      mockMessageApi({ chats: [directChatView(6, sophie.id, 'Sophie Leroy', 1), chatView(9, 'Binôme', 0, 2)] });

      const response = await request(app).get('/conversations').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations', response);
      expect(response.body.conversations).toEqual([
        { id: 'conversation-6', name: 'Sophie Leroy', kind: 'direct', contactId: 'user-8', initials: 'SL', unreadCount: 1, memberCount: 2 },
        { id: 'conversation-9', name: 'Binôme', department: '2 membres', kind: 'group', initials: 'B', unreadCount: 0, memberCount: 2 },
      ]);
    });

    test('GET /conversations paginates: limit and cursor become the Message API limit and offset, nextCursor continues', async () => {
      const chats = Array.from({ length: 5 }, (_, index) => chatView(index + 1, `Conversation ${index + 1}`));
      mockMessageApi({ chats });

      const first = await request(app).get('/conversations?limit=2').set('Authorization', authorizationFor(agent.id));
      const second = await request(app).get(`/conversations?limit=2&cursor=${first.body.nextCursor}`).set('Authorization', authorizationFor(agent.id));
      const last = await request(app).get(`/conversations?limit=2&cursor=${second.body.nextCursor}`).set('Authorization', authorizationFor(agent.id));

      for (const page of [first, second, last]) {
        expect(page.status).toBe(200);
        expectBffContract('get', '/conversations', page);
      }
      const ids = (page: request.Response) => page.body.conversations.map((conversation: { id: string }) => conversation.id);
      expect(ids(first)).toEqual(['conversation-1', 'conversation-2']);
      expect(ids(second)).toEqual(['conversation-3', 'conversation-4']);
      expect(ids(last)).toEqual(['conversation-5']);
      expect([first.body.nextCursor, second.body.nextCursor, last.body.nextCursor]).toEqual(['2', '4', undefined]);
      // One page read upstream per page, never the whole list.
      expect(upstreamSequence(messageApi)).toEqual([
        called('GET', messageApiUrls.getGetChatsUrl({ limit: 2, offset: 0 })),
        called('GET', messageApiUrls.getGetChatsUrl({ limit: 2, offset: 2 })),
        called('GET', messageApiUrls.getGetChatsUrl({ limit: 2, offset: 4 })),
      ]);
    });

    test('GET /conversations hands the search to Message API: a conversation name or a member name, before the pagination', async () => {
      mockMessageApi({
        chats: [chatView(1, 'Voirie'), chatView(2, 'Équipe voirie nord'), chatView(3, 'Autre groupe'), directChatView(4, sophie.id, 'Sophie Leroy'), chatView(5, 'Sans Sophie')],
        members: { 1: [agent.id], 2: [agent.id], 3: [agent.id, sophie.id], 4: [agent.id, sophie.id], 5: [agent.id, thomas.id] },
      });
      const ids = (response: request.Response) => response.body.conversations.map((conversation: { id: string }) => conversation.id);

      const byName = await request(app).get('/conversations?search=VOIRIE&limit=1').set('Authorization', authorizationFor(agent.id));
      const byMember = await request(app).get('/conversations?search=Sophie%20Leroy').set('Authorization', authorizationFor(agent.id));
      const ownName = await request(app).get(`/conversations?search=${agent.last_name}`).set('Authorization', authorizationFor(agent.id));

      expectBffContract('get', '/conversations', byName);
      expect(ids(byName)).toEqual(['conversation-1']);
      expect(byName.body.nextCursor).toBe('1');
      expect(ids(byMember)).toEqual(['conversation-3', 'conversation-4']);
      expect(ids(ownName)).toEqual([]);
      expect(messageApi.calls(MESSAGE_API.chats).map((call) => call.url.searchParams.get('search'))).toEqual(['VOIRIE', 'Sophie Leroy', agent.last_name]);
    });

    test('ignores the accessToken cookie: Bearer is the only credential (MAIR-429)', async () => {
      mockMessageApi();

      const response = await request(app).get('/conversations').set('Cookie', `theme=dark; accessToken=${encodeURIComponent(tokenFor(sophie.id))}`);

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('get', '/conversations', response);
      expect(messageApi.requests).toEqual([]);
    });

    test.each([
      ['a limit above the page size', '?limit=31'],
      ['a non-numeric cursor', '?cursor=abc'],
      ['a search with a control character', '?search=a%00b'],
    ])('GET /conversations rejects %s with 400 before calling Message API', async (_label, query) => {
      mockMessageApi();

      const response = await request(app).get(`/conversations${query}`).set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract('get', '/conversations', response);
      expect(messageApi.requests).toHaveLength(0);
    });

    test('rejects a non-numeric limit with 400 before calling Message API', async () => {
      mockMessageApi();

      const response = await request(app).get('/conversations?limit=beaucoup').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toHaveLength(0);
    });

    test('DELETE /conversations/:id makes the caller leave the Message API chat (deleted with its last member)', async () => {
      mockMessageApi();

      const response = await request(app).delete('/conversations/conversation-4').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('delete', '/conversations/conversation-4', response);
      expect(response.body).toEqual({ deleted: true, conversationId: 'conversation-4' });
      expect(upstreamSequence(messageApi)).toEqual([called('DELETE', messageApiUrls.getRemoveUserFromChatUrl(4, agent.id))]);
    });

    test('DELETE /conversations/:id rejects an id without digits before calling Message API', async () => {
      mockMessageApi();

      const response = await request(app).delete('/conversations/general').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toHaveLength(0);
    });

    test('POST /conversations/:id/read acknowledges up to the given message through Message API', async () => {
      mockMessageApi();
      messageApi.on('post', MESSAGE_API.read, { body: acknowledgeReadResult(2) });

      const response = await request(app).post('/conversations/conversation-4/read').set('Authorization', authorizationFor(agent.id)).send({ readUntilMessageId: 'message-42' });

      expect(response.status).toBe(200);
      expectBffContract('post', '/conversations/conversation-4/read', response);
      expect(response.body).toEqual({ conversationId: 'conversation-4', unreadCount: 2 });
      expect(upstreamSequence(messageApi)).toEqual([called('POST', messageApiUrls.getAcknowledgeReadUrl(4))]);
      expect(messageApi.calls(MESSAGE_API.read, 'POST')[0].body).toEqual({ readUntilMessageId: 42 });
      expect(messageApi.requests[0].headers.authorization).toBe(authorizationFor(agent.id));
    });

    test.each([
      ['an empty body', {}],
      ['no body', undefined],
    ] as const)('POST /conversations/:id/read with %s acknowledges up to the latest message', async (_label, body) => {
      mockMessageApi({ messages: { 4: [messageView(41, sophie.id), messageView(42, sophie.id)] } });
      messageApi.on('post', MESSAGE_API.read, { body: acknowledgeReadResult(0) });

      const call = request(app).post('/conversations/4/read').set('Authorization', authorizationFor(agent.id));
      const response = await (body === undefined ? call : call.send(body));

      expect(response.status).toBe(200);
      expectBffContract('post', '/conversations/4/read', response);
      expect(response.body).toEqual({ conversationId: '4', unreadCount: 0 });
      expect(upstreamSequence(messageApi)).toEqual([
        called('GET', messageApiUrls.getGetChatUrl(4, { limit: 1 })),
        called('POST', messageApiUrls.getAcknowledgeReadUrl(4)),
      ]);
      expect(messageApi.calls(MESSAGE_API.read, 'POST')[0].body).toEqual({ readUntilMessageId: 42 });
    });

    test('POST /conversations/:id/read on an empty conversation acknowledges nothing', async () => {
      mockMessageApi({ messages: { 4: [] } });

      const response = await request(app).post('/conversations/conversation-4/read').set('Authorization', authorizationFor(agent.id)).send({});

      expect(response.status).toBe(200);
      expectBffContract('post', '/conversations/conversation-4/read', response);
      expect(response.body).toEqual({ conversationId: 'conversation-4', unreadCount: 0 });
      expect(upstreamSequence(messageApi)).toEqual([called('GET', messageApiUrls.getGetChatUrl(4, { limit: 1 }))]);
    });

    test.each([
      [404, 'Unknown message.', 404, 'NOT_FOUND'],
      [403, 'Forbidden', 403, 'FORBIDDEN'],
      [401, 'Unauthorized', 401, 'UNAUTHORIZED'],
      [500, 'Database error.', 502, 'BAD_GATEWAY'],
    ] as const)('POST /conversations/:id/read maps a Message API %s', async (upstreamStatus, raw, status, code) => {
      mockMessageApi();
      messageApi.on('post', MESSAGE_API.read, { status: upstreamStatus, raw, contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/conversations/conversation-4/read').set('Authorization', authorizationFor(agent.id)).send({ readUntilMessageId: 42 });

      expectApiError(response, status, code);
      expectBffContract('post', '/conversations/conversation-4/read', response);
      expect(response.body.error.message).not.toContain(raw);
    });

    test('POST /conversations/:id/read maps a 404 of the latest-message lookup', async () => {
      mockMessageApi();

      const response = await request(app).post('/conversations/conversation-99/read').set('Authorization', authorizationFor(agent.id)).send({});

      expectApiError(response, 404, 'NOT_FOUND');
      expectBffContract('post', '/conversations/conversation-99/read', response);
      expect(messageApi.calls(MESSAGE_API.read, 'POST')).toEqual([]);
    });

    test('POST /conversations/:id/read rejects an id without digits before calling Message API', async () => {
      mockMessageApi();

      const response = await request(app).post('/conversations/general/read').set('Authorization', authorizationFor(agent.id)).send({});

      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toHaveLength(0);
    });

    test('POST /groups creates a Message API chat with the numeric member ids', async () => {
      mockMessageApi({ createdChatId: 18 });

      const response = await request(app).post('/groups').set('Authorization', authorizationFor(agent.id))
        .send({ name: 'Équipe voirie', memberIds: ['user-8', 9] });

      expect(response.status).toBe(201);
      expectBffContract('post', '/groups', response);
      // The creator is a member too: 3 members.
      expect(response.body).toEqual({ conversation: { id: 'conversation-18', name: 'Équipe voirie', department: '3 membres', kind: 'group', initials: 'ÉV', unreadCount: 0, memberCount: 3 } });
      expect(messageApi.calls(MESSAGE_API.chats, 'POST')[0].body).toEqual({ name: 'Équipe voirie', members: [sophie.id, thomas.id] });
    });
  });

  describe('messages', () => {
    test('GET /conversations/:id opens a conversation: members, messages with senders and quotes, in two parallel Message API calls', async () => {
      const long = 'x'.repeat(100);
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 1, 2)],
        messages: { 4: [
          messageView(40, sophie.id, { content: 'Ancien', created_at: '2026-09-15T08:00:00Z' }),
          messageView(41, agent.id, { content: 'Mon message', created_at: '2026-09-15T09:00:00Z' }),
          messageView(42, sophie.id, {
            content: 'Réponse reçue', created_at: '2026-09-15T09:01:00Z', citation: 40,
            quoted: { id: 40, sender_id: sophie.id, excerpt: long, deleted: false },
          }),
        ] },
        members: { 4: [agent.id, sophie.id] },
      });

      const response = await request(app).get('/conversations/conversation-4?limit=2').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/conversation-4', response);
      // The members and the page (with the conversation itself): no list of chats, no Core API call.
      expect(upstreamSequence(messageApi).sort()).toEqual([
        called('GET', messageApiUrls.getGetChatUrl(4, { limit: 2 })),
        called('GET', messageApiUrls.getGetChatUsersUrl(4, FIRST_PAGE)),
      ]);
      expect(coreApi.requests).toEqual([]);
      expect(response.body.conversation).toEqual({
        id: 'conversation-4', name: 'Équipe communication', department: '2 membres', kind: 'group', initials: 'ÉC',
        lastMessage: 'Réponse reçue', lastMessageAt: '2026-09-15T09:01:00Z', unreadCount: 1, memberCount: 2,
      });
      expect(response.body.participants).toEqual([
        { id: 'user-7', name: 'Agent Test', initials: 'AT', presence: 'offline' },
        { id: 'user-8', name: 'Sophie Leroy', initials: 'SL', presence: 'offline' },
      ]);
      expect(response.body.messages).toEqual([
        { id: 'message-41', conversationId: 'conversation-4', content: 'Mon message', sentAt: '2026-09-15T09:00:00Z', authorId: 'user-7', authorName: 'Agent Test', direction: 'outgoing', attachments: [], mentions: [], ...V2_DEFAULTS },
        {
          id: 'message-42', conversationId: 'conversation-4', content: 'Réponse reçue', sentAt: '2026-09-15T09:01:00Z', authorId: 'user-8', authorName: 'Sophie Leroy', direction: 'incoming', attachments: [], mentions: [], ...V2_DEFAULTS,
          citation: 'message-40', quoted: { id: 'message-40', authorId: 'user-8', authorName: 'Sophie Leroy', excerpt: long, deleted: false },
        },
      ]);
      // The quoted message (40) is older than the page: it is still there, and the cursor goes back before 41.
      expect(response.body.hasMore).toBe(true);
      expect(response.body.nextCursor).toBe('41');
    });

    test('GET /conversations/:id/messages goes back in the history page by page with nextCursor, never reading it all', async () => {
      const messages = Array.from({ length: 5 }, (_, index) => messageView(10 + index, sophie.id));
      mockMessageApi({ chats: [chatView(4, 'Équipe')], messages: { 4: messages }, members: { 4: [agent.id, sophie.id] } });
      const ids = (response: request.Response) => response.body.messages.map((message: { id: string }) => message.id);

      const latest = await request(app).get('/conversations/conversation-4/messages?limit=2').set('Authorization', authorizationFor(agent.id));
      const older = await request(app).get(`/conversations/conversation-4/messages?limit=2&before=${latest.body.nextCursor}`).set('Authorization', authorizationFor(agent.id));
      const oldest = await request(app).get(`/conversations/conversation-4/messages?limit=2&before=${older.body.nextCursor}`).set('Authorization', authorizationFor(agent.id));

      for (const page of [latest, older, oldest]) {
        expect(page.status).toBe(200);
        expectBffContract('get', '/conversations/conversation-4/messages', page);
        expect(page.body).not.toHaveProperty('participants');
      }
      expect(ids(latest)).toEqual(['message-13', 'message-14']);
      expect(ids(older)).toEqual(['message-11', 'message-12']);
      expect(ids(oldest)).toEqual(['message-10']);
      expect([latest.body.hasMore, older.body.hasMore, oldest.body.hasMore]).toEqual([true, true, false]);
      expect([latest.body.nextCursor, older.body.nextCursor, oldest.body.nextCursor]).toEqual(['13', '11', undefined]);
      expect(messageApi.calls(MESSAGE_API.chat).map((call) => call.url.search)).toEqual(['?limit=2', '?limit=2&before=13', '?limit=2&before=11']);
    });

    test('GET /conversations/:id/messages without limit reads 30 messages, one call, not the whole history', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe')],
        messages: { 4: Array.from({ length: 45 }, (_, index) => messageView(100 + index, sophie.id)) },
        members: { 4: [agent.id, sophie.id] },
      });

      const response = await request(app).get('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expect(response.body.messages).toHaveLength(30);
      expect(messageApi.calls(MESSAGE_API.chat).map((call) => call.url.search)).toEqual(['?limit=30']);
    });

    test.each([
      ['a datetime', 'before=2026-06-23T12:32:00Z'],
      ['a message id with its prefix', 'before=message-41'],
      ['a limit above 100', 'limit=101'],
    ])('GET /conversations/:id/messages rejects %s with 400 before calling Message API', async (_label, query) => {
      mockMessageApi();

      const response = await request(app).get(`/conversations/conversation-4/messages?${query}`).set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract('get', '/conversations/conversation-4/messages', response);
      expect(messageApi.requests).toHaveLength(0);
    });

    test('GET /conversations/:id/messages leaves authorName out for an author who is no longer a member (MAIR-400)', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication')],
        messages: { 4: [messageView(43, 99, { content: 'Ancien membre' })] },
        members: { 4: [agent.id, sophie.id] },
      });

      const response = await request(app).get('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/conversation-4/messages', response);
      expect(response.body.messages).toEqual([expect.objectContaining({ id: 'message-43', authorId: 'user-99' })]);
      expect(response.body.messages[0]).not.toHaveProperty('authorName');
    });

    test('GET /conversations/:id shows a direct conversation under the contact name', async () => {
      mockMessageApi({
        chats: [directChatView(6, sophie.id, 'Sophie Leroy', 2)],
        messages: { 6: [messageView(60, sophie.id)] },
        members: { 6: [agent.id, sophie.id] },
      });

      const response = await request(app).get('/conversations/conversation-6').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/conversation-6', response);
      expect(response.body.conversation).toMatchObject({ id: 'conversation-6', name: 'Sophie Leroy', kind: 'direct', contactId: 'user-8', unreadCount: 2, memberCount: 2 });
    });

    test('POST /conversations/:id/messages sends a contract-valid body and returns the outgoing message', async () => {
      mockMessageApi({ chats: [chatView(4, 'Équipe communication', 0, 2)], messages: { 4: [] }, members: { 4: [agent.id, sophie.id] }, postedMessageId: 31 });

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id))
        .send({ content: 'Bonjour à tous', attachmentIds: [], mentionIds: [] });

      expect(response.status).toBe(201);
      expectBffContract('post', '/conversations/conversation-4/messages', response);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST').map((call) => [call.url.pathname, call.body]))
        .toEqual([[messageApiUrls.getPostMessageUrl(4), { content: 'Bonjour à tous', mentions: [] }]]);
      expect(response.body.message).toEqual({
        id: 'message-31', conversationId: 'conversation-4', content: 'Bonjour à tous', sentAt: expect.any(String),
        authorId: 'user-7', authorName: 'Agent Test', direction: 'outgoing', attachments: [], mentions: [], ...V2_DEFAULTS,
      });
      expect(response.body.conversation).toMatchObject({ id: 'conversation-4', name: 'Équipe communication', department: '2 membres', lastMessage: 'Bonjour à tous' });
      // The chat is read through one message of its page, never through the whole list; no Core API call.
      expect(messageApi.calls(MESSAGE_API.chats)).toEqual([]);
      expect(messageApi.calls(MESSAGE_API.chat).map((call) => call.url.search)).toEqual(['?limit=1']);
      expect(coreApi.requests).toEqual([]);
    });

    test('POST /conversations/:id/messages refuses a session without user id before calling Message API', async () => {
      mockMessageApi();

      const response = await request(app).post('/conversations/conversation-4/messages').send({ content: 'Anonyme' });

      expectApiError(response, 401, 'UNAUTHORIZED');
      expect(messageApi.requests).toHaveLength(0);
    });

    test('POST /conversations/:id/messages rejects a body without content before calling Message API', async () => {
      mockMessageApi();

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id)).send({ text: 'Mauvais champ' });

      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toHaveLength(0);
    });

    test('POST /direct-messages opens the direct conversation with the recipient (found or created by Message API), then posts in it', async () => {
      mockMessageApi({
        chats: [directChatView(21, sophie.id, 'Sophie Leroy')], messages: { 21: [] }, members: { 21: [agent.id, sophie.id] },
        directChatId: 21, postedMessageId: 50,
      });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Bonjour Sophie' });

      expect(response.status).toBe(201);
      expectBffContract('post', '/direct-messages', response);
      // One find-or-create per pair on the API side: the BFF neither lists the chats nor names them `Direct <id>`.
      expect(messageApi.calls(MESSAGE_API.direct).map((call) => [call.url.pathname, call.body])).toEqual([[messageApiUrls.getOpenDirectChatUrl(), { contact_id: sophie.id }]]);
      expect(messageApi.calls(MESSAGE_API.chats)).toEqual([]);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST').map((call) => [call.url.pathname, call.body]))
        .toEqual([[messageApiUrls.getPostMessageUrl(21), { content: 'Bonjour Sophie' }]]);
      expect(response.body).toEqual({
        conversation: expect.objectContaining({ id: 'conversation-21', name: 'Sophie Leroy', kind: 'direct', contactId: 'user-8' }),
        message: expect.objectContaining({ id: 'message-50', conversationId: 'conversation-21', direction: 'outgoing' }),
      });
      // MAIR-603: the message carries the id of its conversation, or the front refuses to confirm the write.
      expect(response.body.message.conversationId).toBe(response.body.conversation.id);
    });

    test('MAIR-1181 POST /direct-messages forwards the links of a message sent from a project with the post', async () => {
      projectApi.on('get', PROJECT_API.project, { body: projectResult(12, 'Médiathèque') });
      mockMessageApi({
        chats: [directChatView(21, sophie.id, 'Sophie Leroy')], messages: { 21: [] }, members: { 21: [agent.id, sophie.id] },
        directChatId: 21, postedMessageId: 50,
      });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Peux-tu relire ce projet ?', links: [{ id: 'project-12' }] });

      expect(response.status).toBe(201);
      expectBffContract('post', '/direct-messages', response);
      // The find-or-create stays link-free; the links ride on the post, where Message API checks the author may read them.
      expect(messageApi.calls(MESSAGE_API.direct).map((call) => call.body)).toEqual([{ contact_id: sophie.id }]);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST').map((call) => [call.url.pathname, call.body]))
        .toEqual([[messageApiUrls.getPostMessageUrl(21), { content: 'Peux-tu relire ce projet ?', links: [{ kind: 'project', id: 12 }] }]]);
      expect(response.body.message).toMatchObject({ id: 'message-50', conversationId: 'conversation-21', links: [{ id: 'project-12', kind: 'project', title: 'Médiathèque' }] });
    });

    test('MAIR-1181 POST /direct-messages refuses an invalid link before calling Message API', async () => {
      mockMessageApi({ chats: [], messages: {}, members: {}, directChatId: 21 });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Bonjour', links: [{ id: 'folder-1' }] });

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract('post', '/direct-messages', response);
      expect(messageApi.requests).toEqual([]);
    });

    test('MAIR-1181 POST /direct-messages keeps the 400 of Message API for a project the author may not read', async () => {
      mockMessageApi({ chats: [directChatView(21, sophie.id, 'Sophie Leroy')], messages: { 21: [] }, members: { 21: [agent.id, sophie.id] }, directChatId: 21 });
      messageApi.on('post', MESSAGE_API.messages, { status: 400, raw: 'link not readable', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Bonjour', links: [{ id: 'project-99' }] });

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract('post', '/direct-messages', response);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST').map((call) => call.body)).toEqual([{ content: 'Bonjour', links: [{ kind: 'project', id: 99 }] }]);
    });

    // MAIR-603: whatever form of id the client sent (public `conversation-<n>` or bare `<n>`), every message of
    // the answer carries the public id of its conversation, the value of `conversation.id`.
    test('MAIR-603 messages carry the public conversation id, also when the request used the numeric one', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 0, 2)],
        messages: { 4: [messageView(40, sophie.id)] },
        members: { 4: [agent.id, sophie.id] },
        postedMessageId: 41,
      });

      const sent = await request(app).post('/conversations/4/messages').set('Authorization', authorizationFor(agent.id))
        .send({ content: 'Bonjour' });
      const opened = await request(app).get('/conversations/4').set('Authorization', authorizationFor(agent.id));
      const page = await request(app).get('/conversations/4/messages').set('Authorization', authorizationFor(agent.id));

      expect(sent.status).toBe(201);
      expectBffContract('post', '/conversations/4/messages', sent);
      expect(sent.body.message.conversationId).toBe('conversation-4');
      expect(sent.body.message.conversationId).toBe(sent.body.conversation.id);
      for (const response of [opened, page]) {
        expect(response.status).toBe(200);
        expect(response.body.messages.length).toBeGreaterThan(0);
        for (const message of response.body.messages) expect(message.conversationId).toBe('conversation-4');
        expect(response.body.conversation.id).toBe('conversation-4');
      }
    });

    test('POST /direct-messages refuses a message to oneself and an anonymous caller before creating any chat', async () => {
      mockMessageApi();

      const toSelf = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: `user-${agent.id}`, message: 'Note' });
      const anonymous = await request(app).post('/direct-messages').send({ recipientId: 'user-8', message: 'Bonjour' });

      expectApiError(toSelf, 400, 'BAD_REQUEST');
      expectBffContract('post', '/direct-messages', toSelf);
      expectApiError(anonymous, 401, 'UNAUTHORIZED');
      expect(messageApi.requests).toEqual([]);
    });

    // MAIR-537: upstream failures on the write routes and on the Core reads of the messaging screens.
    test.each([
      ['a Message API 500 on the find-or-create', 500],
      ['a Message API 404', 404],
    ])('MAIR-537 POST /direct-messages maps %s to a documented 502 without posting', async (_label, status) => {
      mockMessageApi({ chats: [], messages: {}, members: {}, directChatId: 21 });
      messageApi.on('post', MESSAGE_API.direct, { status, raw: 'Database error chats', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Bonjour' });

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('post', '/direct-messages', response);
      expect(JSON.stringify(response.body)).not.toContain('Database error');
      expect(messageApi.calls(MESSAGE_API.direct, 'POST')).toHaveLength(1);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST')).toHaveLength(0);
    });

    test('MAIR-537 POST /direct-messages maps a Message API 500 on the post itself to a 502, once', async () => {
      mockMessageApi({ chats: [directChatView(21, sophie.id, 'Sophie Leroy')], messages: { 21: [] }, members: { 21: [agent.id, sophie.id] }, directChatId: 21 });
      messageApi.on('post', MESSAGE_API.messages, { status: 500, raw: 'Database error messages', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/direct-messages').set('Authorization', authorizationFor(agent.id))
        .send({ recipientId: 'user-8', message: 'Bonjour' });

      expectApiError(response, 502, 'BAD_GATEWAY');
      expect(JSON.stringify(response.body)).not.toContain('Database error');
      expect(messageApi.calls(MESSAGE_API.messages, 'POST')).toHaveLength(1);
    });

    test('MAIR-537 POST /groups maps a Message API 500 to a documented 502 and never retries the creation', async () => {
      mockMessageApi();
      messageApi.on('post', MESSAGE_API.chats, { status: 500, raw: 'Database error chats', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/groups').set('Authorization', authorizationFor(agent.id))
        .send({ name: 'Équipe voirie', memberIds: ['user-8', 9] });

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('post', '/groups', response);
      expect(JSON.stringify(response.body)).not.toContain('Database error');
      expect(messageApi.calls(MESSAGE_API.chats, 'POST')).toHaveLength(1);
    });

    test.each([
      ['/contacts'],
      ['/messaging/me'],
      ['/messaging/bootstrap'],
    ])('MAIR-537 GET %s maps a Core API 500 to a documented 502 without leaking its body', async (route) => {
      mockMessageApi();
      coreApi.on('get', CORE_API.directory, { status: 500, raw: 'Database error users', contentType: 'text/plain', outOfContract: true });
      coreApi.on('get', CORE_API.me, { status: 500, raw: 'Database error users', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get(route).set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('get', route, response);
      expect(JSON.stringify(response.body)).not.toContain('Database error');
    });

    test('MAIR-537 GET /contacts retries the idempotent Core read once, then gives up with a 502', async () => {
      mockMessageApi();
      coreApi.on('get', CORE_API.directory, { status: 503, raw: 'busy', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/contacts').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 502, 'BAD_GATEWAY');
      expect(coreApi.calls(CORE_API.directory, 'GET')).toHaveLength(2);
    });
  });

  describe('current user, contacts and bootstrap', () => {
    test('GET /me resolves the token subject in the Core API directory', async () => {
      const response = await request(app).get('/messaging/me').set('Authorization', authorizationFor(sophie.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/me', response);
      // Only what the directory knows: no placeholder service, position or last connection (MAIR-400).
      expect(response.body.currentUser).toEqual({ id: 'user-8', name: 'Sophie Leroy', email: 'sophie.leroy@mairie360.fr', role: 'User' });
      expect(upstreamSequence(coreApi)).toEqual([called('GET', coreApiUrls.getListDirectoryUsersUrl({ ids: String(sophie.id) }))]);
    });

    test('GET /me answers the caller profile, never the one of a previous caller', async () => {
      await request(app).get('/messaging/me').set('Authorization', authorizationFor(sophie.id));

      const response = await request(app).get('/messaging/me').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/me', response);
      expect(response.body.currentUser).toMatchObject({ id: `user-${agent.id}` });
      expect(response.body.currentUser.email).not.toBe('sophie.leroy@mairie360.fr');
    });

    test('GET /me answers 401 for a user absent from the directory', async () => {
      const response = await request(app).get('/messaging/me').set('Authorization', authorizationFor(404));

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('get', '/messaging/me', response);
    });

    test('GET /contacts lists the directory without the current user, search and limit forwarded to Core', async () => {
      const all = await request(app).get('/contacts').set('Authorization', authorizationFor(agent.id));
      const searched = await request(app).get('/contacts?search=le&limit=5').set('Authorization', authorizationFor(agent.id));

      expect(all.status).toBe(200);
      expectBffContract('get', '/contacts', all);
      expect(all.body.contacts).toEqual([
        { id: 'user-8', name: 'Sophie Leroy', initials: 'SL', presence: 'offline', email: 'sophie.leroy@mairie360.fr' },
        // Thomas Bernard n'a pas d'email : l'annuaire renvoie une chaîne vide, le contact n'en porte pas.
        { id: 'user-9', name: 'Thomas Bernard', initials: 'TB', presence: 'offline' },
      ]);

      expect(searched.status).toBe(200);
      expect(upstreamSequence(coreApi).slice(-1)).toEqual([called('GET', coreApiUrls.getListDirectoryUsersUrl({ search: 'le', limit: 5 }))]);
      expect(searched.body.contacts.map((contact: { id: string }) => contact.id)).toEqual(['user-8']);
    });

    test('GET /contacts refuses a search with control characters before calling Core API', async () => {
      const response = await request(app).get('/contacts?search=any%0D%0ASet-cookie').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract('get', '/contacts', response);
      expect(coreApi.requests).toEqual([]);
    });

    test('GET /contacts requires a session', async () => {
      const response = await request(app).get('/contacts');

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('get', '/contacts', response);
      expect(coreApi.requests).toEqual([]);
    });

    test('GET /messaging/bootstrap aggregates user, conversations, contacts and the first conversation messages', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 2, 2), chatView(5, 'Conseil municipal', 0, 2)],
        messages: { 4: [messageView(41, sophie.id, { content: 'Bienvenue' })] },
        members: { 4: [agent.id, sophie.id], 5: [agent.id, thomas.id] },
      });

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/bootstrap', response);
      // The first page of the list (one call) and the first conversation (members + page): three Message API calls.
      expect(upstreamSequence(messageApi).sort()).toEqual([
        called('GET', messageApiUrls.getGetChatUrl(4, { limit: 30 })),
        called('GET', messageApiUrls.getGetChatUsersUrl(4, FIRST_PAGE)),
        called('GET', messageApiUrls.getGetChatsUrl({ limit: 20, offset: 0 })),
      ]);
      expect(response.body).toMatchObject({
        currentUser: { id: 'user-7', name: 'Agent Test' },
        activeConversationId: 'conversation-4',
        conversations: [{ id: 'conversation-4', department: '2 membres' }, { id: 'conversation-5', department: '2 membres' }],
        contacts: [{ id: 'user-8' }, { id: 'user-9' }],
        messages: [{ id: 'message-41', conversationId: 'conversation-4', content: 'Bienvenue', direction: 'incoming' }],
      });
    });

    test('GET /messaging/bootstrap opens the next conversation when the first one was deleted meanwhile', async () => {
      // Chat 4 is listed but its messages answer 404, as when it is deleted between the two calls.
      mockMessageApi({
        chats: [chatView(4, 'Supprimée'), chatView(5, 'Conseil municipal')],
        messages: { 5: [messageView(51, thomas.id, { content: 'Ordre du jour' })] },
        members: { 5: [agent.id, thomas.id] },
      });

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/bootstrap', response);
      expect(response.body).toMatchObject({
        activeConversationId: 'conversation-5',
        messages: [{ id: 'message-51', conversationId: 'conversation-5', content: 'Ordre du jour' }],
      });
      expect(response.body.conversations.map((conversation: { id: string }) => conversation.id)).toEqual(['conversation-5']);
    });

    test('GET /messaging/bootstrap answers without an active conversation when every listed one was deleted', async () => {
      mockMessageApi({ chats: [chatView(4, 'Supprimée'), chatView(5, 'Supprimée aussi')] });

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/bootstrap', response);
      expect(response.body).not.toHaveProperty('activeConversationId');
      expect(response.body.conversations).toEqual([]);
      expect(response.body.messages).toEqual([]);
    });

    test('GET /messaging/bootstrap still answers 502 when Message API fails on the active conversation', async () => {
      mockMessageApi({ chats: [chatView(4, 'Équipe communication')], members: { 4: [agent.id] } });
      messageApi.on('get', MESSAGE_API.chat, { status: 500, raw: 'Database error', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('get', '/messaging/bootstrap', response);
      expect(JSON.stringify(response.body)).not.toContain('Database error');
    });

    test('mair_562 GET /messaging/bootstrap answers a persistent Message API 429 with 429 and Retry-After, not 502', async () => {
      mockMessageApi({ chats: [chatView(4, 'Équipe communication')], members: { 4: [agent.id] } });
      messageApi.on('get', MESSAGE_API.chat, { status: 429, raw: 'Too many requests', contentType: 'text/plain', headers: { 'Retry-After': '30' }, outOfContract: true });

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 429, 'TOO_MANY_REQUESTS');
      expect(response.headers['retry-after']).toBe('30');
      expectBffContract('get', '/messaging/bootstrap', response);
      expect(messageApi.requests.every((call) => call.headers.authorization === authorizationFor(agent.id))).toBe(true);
    });

    test('mair_562 every route answering 502 also declares the upstream 429 relayed by bffs-lib', () => {
      const document = JSON.parse(readFileSync(path.join(__dirname, '..', 'contracts', 'openapi.json'), 'utf8')) as {
        paths: Record<string, Record<string, { responses?: Record<string, unknown> }>>;
      };
      const undeclared = Object.entries(document.paths)
        .filter(([route]) => route !== '/check_apis')
        .flatMap(([route, operations]) => Object.entries(operations).map(([method, operation]) => ({ route, method, responses: operation.responses ?? {} })))
        .filter(({ responses }) => '502' in responses && !('429' in responses))
        .map(({ method, route }) => `${method.toUpperCase()} ${route}`);

      expect(undeclared).toEqual([]);
    });

    test('GET /messaging/bootstrap without conversation does not request any chat messages', async () => {
      mockMessageApi();

      const response = await request(app).get('/messaging/bootstrap').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/bootstrap', response);
      expect(response.body).not.toHaveProperty('activeConversationId');
      expect(response.body.messages).toEqual([]);
      expect(upstreamSequence(messageApi)).toEqual([called('GET', messageApiUrls.getGetChatsUrl({ limit: 20, offset: 0 }))]);
    });
  });

  describe('session isolation and authentication (MAIR-224)', () => {
    test('GET /me without a token answers 401 and never exposes the previous caller', async () => {
      await request(app).get('/messaging/me').set('Authorization', authorizationFor(sophie.id));

      const response = await request(app).get('/messaging/me');

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('get', '/messaging/me', response);
      expect(JSON.stringify(response.body)).not.toMatch(/sophie|user-8/i);
    });

    test('GET /me answers with each caller own profile, never the previous caller', async () => {
      await request(app).get('/messaging/me').set('Authorization', authorizationFor(sophie.id));

      const response = await request(app).get('/messaging/me').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/messaging/me', response);
      expect(response.body.currentUser).toMatchObject({ id: 'user-7', name: 'Agent Test', email: 'agent.test@mairie360.fr' });
      expect(upstreamSequence(coreApi).slice(-1)).toEqual([called('GET', coreApiUrls.getListDirectoryUsersUrl({ ids: String(agent.id) }))]);
    });

    test('PATCH /me is not served (profile edits go through BFF_Settings PATCH /settings/profile)', async () => {
      const anonymous = await request(app).patch('/messaging/me').send({ city: 'Lyon' });
      const authenticated = await request(app).patch('/messaging/me').set('Authorization', authorizationFor(agent.id)).send({ city: 'Lyon' });

      // `/me` is session-bound: the session is checked before the route lookup (MAIR-429).
      expectApiError(anonymous, 401, 'UNAUTHORIZED');
      expectApiError(authenticated, 404, 'NOT_FOUND');
      expect(bffContract.match('patch', '/messaging/me')?.template).toBeUndefined();
      expect(coreApi.requests).toEqual([]);
    });

    test('POST /attachments without a token answers 401', async () => {
      const response = await request(app).post('/attachments').send({ files: [{ name: 'note.pdf' }] });

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('post', '/attachments', response);
      expect(coreApi.requests).toEqual([]);
    });

    test('POST /attachments answers 401 when the session cannot be resolved', async () => {
      const response = await request(app).post('/attachments').set('Authorization', authorizationFor(404)).send({ files: [{ name: 'note.pdf' }] });

      expectApiError(response, 401, 'UNAUTHORIZED');
    });

    test('POST /attachments answers 503 to an authenticated caller instead of made-up attachment ids (MAIR-400)', async () => {
      const response = await request(app).post('/attachments').set('Authorization', authorizationFor(agent.id)).send({ files: [{ name: 'note.pdf' }] });

      expectApiError(response, 503, 'SERVICE_UNAVAILABLE');
      expectBffContract('post', '/attachments', response);
      expect(response.body).not.toHaveProperty('attachments');
    });

    test('POST /conversations/:id/read answers 401 without a session, before any upstream call (MAIR-400)', async () => {
      mockMessageApi();

      const anonymous = await request(app).post('/conversations/conversation-4/read').send({});

      expectApiError(anonymous, 401, 'UNAUTHORIZED');
      expectBffContract('post', '/conversations/conversation-4/read', anonymous);
      expect(messageApi.requests).toEqual([]);
      expect(coreApi.requests).toEqual([]);
    });

    test('a malformed accessToken cookie is ignored instead of failing every route (MAIR-400)', async () => {
      mockMessageApi();

      const health = await request(app).get('/health').set('Cookie', 'accessToken=%E0%A4%A');
      const conversations = await request(app).get('/conversations').set('Cookie', 'accessToken=%E0%A4%A');

      expect(health.status).toBe(200);
      expectApiError(conversations, 401, 'UNAUTHORIZED');
      expect(messageApi.requests).toEqual([]);
    });

    // Every session-bound operation answers 401 before any upstream call when the request carries no
    // Bearer token: no anonymous call reaches Message API, Core API, BFF Project or BFF Calendar (MAIR-429).
    const sessionBoundOperations = [
      ['get', '/conversations', undefined],
      ['delete', '/conversations/conversation-4', undefined],
      ['post', '/conversations/conversation-4/read', { readUntilMessageId: 'message-42' }],
      ['get', '/conversations/conversation-4/messages', undefined],
      ['post', '/conversations/conversation-4/messages', { content: 'Bonjour' }],
      ['post', '/direct-messages', { recipientId: 'user-8', message: 'Bonjour' }],
      ['post', '/groups', { name: 'Équipe', memberIds: [8] }],
      ['get', '/messaging/me', undefined],
      ['get', '/contacts', undefined],
      ['get', '/messaging/bootstrap', undefined],
      ['post', '/attachments', { files: [{ name: 'note.pdf' }] }],
      ['get', '/business-references', undefined],
    ] as const;

    test.each(sessionBoundOperations)('%s %s answers 401 without a Bearer token, before any upstream call', async (method, url, body) => {
      mockMessageApi();
      const credentials: Array<[string, string] | undefined> = [
        undefined,
        ['Authorization', `Basic ${Buffer.from('agent:secret').toString('base64')}`],
        ['Authorization', tokenFor(agent.id)],
        ['Authorization', 'Bearer'],
        ['x-session-token', tokenFor(agent.id)],
        ['Cookie', `session=${tokenFor(agent.id)}`],
      ];

      for (const credential of credentials) {
        const call = request(app)[method](url);
        if (credential) call.set(credential[0], credential[1]);
        const response = await (body === undefined ? call : call.send(body));

        expectApiError(response, 401, 'UNAUTHORIZED');
        expectBffContract(method, url, response);
        expect(response.headers['cache-control']).toBe('no-store');
      }
      expect(mocks.flatMap((mock) => mock.requests)).toEqual([]);
    });

    test('session-bound answers are never cached and forward the normalised Bearer header', async () => {
      mockMessageApi();

      const response = await request(app).get('/conversations').set('Authorization', `bearer   ${tokenFor(agent.id)}`);

      expect(response.status).toBe(200);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(messageApi.requests.map((call) => call.headers.authorization)).toEqual([authorizationFor(agent.id)]);
    });

    test('an upstream 4xx the route does not declare answers 502 without its message or body', async () => {
      mockMessageApi();
      messageApi.on('post', MESSAGE_API.chats, {
        status: 422, body: { error: 'duplicate key value violates unique constraint "chats_pkey"' }, outOfContract: true,
      });

      const response = await request(app).post('/groups').set('Authorization', authorizationFor(agent.id)).send({ name: 'Équipe', memberIds: [8] });

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('post', '/groups', response);
      expect(response.body.error.details).toEqual([]);
      expect(JSON.stringify(response.body)).not.toMatch(/duplicate|chats_pkey|status code/i);
    });
  });

  describe('request validation', () => {
    test.each([
      ['get', '/contacts?limit=beaucoup', undefined],
      ['post', '/groups', { memberIds: [8] }],
      ['get', '/conversations/conversation-4/messages?limit=1.5', undefined],
      ['post', '/conversations/conversation-4/messages', { content: 42 }],
      ['post', '/direct-messages', { recipientId: 'user-8' }],
      ['post', '/conversations/conversation-4/read', { readUntilMessageId: true }],
      // Ids are read by their trailing number: any other string would name an unrelated row.
      ['post', '/groups', { name: 'Équipe', memberIds: ['user-8', 'inconnu'] }],
      ['post', '/groups', { name: 'Équipe', memberIds: ['12345 AND 1=2'] }],
      ['post', '/direct-messages', { recipientId: 'conversation-8', message: 'Bonjour' }],
      ['post', '/conversations/conversation-4/read', { readUntilMessageId: 'John Doe' }],
      ['get', '/conversations/user-4/messages', undefined],
      ['get', '/conversations/conversation-4/messages?before=2026-06-23T12:32:00Z%20AND%201=1', undefined],
      ['post', '/conversations/conversation-4/messages', { content: '<script>alert(1)</script>' }],
      ['post', '/direct-messages', { recipientId: 'user-8', message: '<img src=x onerror=alert(1)>' }],
      ['post', '/groups', { name: '<b>Équipe</b>', memberIds: [8] }],
      // MAIR-400: bounded limits and lengths, no attachment silently dropped.
      ['get', '/conversations?limit=0', undefined],
      ['get', '/conversations/conversation-4/messages?limit=-1', undefined],
      ['get', '/contacts?limit=101', undefined],
      ['post', '/conversations/conversation-4/messages', { content: '' }],
      ['post', '/conversations/conversation-4/messages', { content: 'a'.repeat(5001) }],
      ['post', '/conversations/conversation-4/messages', { content: 'Avec pièce jointe', attachmentIds: ['attachment-1'] }],
      ['post', '/direct-messages', { recipientId: 'user-8', message: 'a'.repeat(5001) }],
      ['post', '/groups', { name: 'a'.repeat(101), memberIds: [8] }],
      ['post', '/groups', { name: '', memberIds: [8] }],
    ] as const)('%s %s rejects an invalid payload with 400 before any upstream call', async (method, url, body) => {
      mockMessageApi();

      const call = request(app)[method](url).set('Authorization', authorizationFor(agent.id));
      const response = await (body === undefined ? call : call.send(body));

      expectApiError(response, 400, 'BAD_REQUEST');
      expectBffContract(method, url.split('?')[0], response);
      expect(response.body.error.details.length).toBeGreaterThan(0);
      expect(messageApi.requests).toEqual([]);
      expect(coreApi.requests).toEqual([]);
    });

    test('a validation error lists each invalid field with its location', async () => {
      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id)).send({ content: 42 });

      expectApiError(response, 400, 'BAD_REQUEST');
      expect(response.body.error.message).toBe('Validation failed');
      expect(response.body.error.details).toEqual([expect.objectContaining({ path: 'body.content' })]);
    });
  });

  describe('Message API failures', () => {
    test('keeps a Message API 401 as a 401 upstream error', async () => {
      mockMessageApi();
      // 401 produit par le JwtMiddleware de mairie360_api_lib (erreurs non typées par orval).
      messageApi.on('get', MESSAGE_API.chats, { status: 401, raw: 'Unauthorized', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/conversations').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 401, 'UNAUTHORIZED');
      expectBffContract('get', '/conversations', response);
      expect(JSON.stringify(response.body)).not.toContain('Unauthorized');
    });

    test('keeps a Message API 404 on an unknown chat as a 404', async () => {
      mockMessageApi();

      const response = await request(app).get('/conversations/conversation-99/messages').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 404, 'NOT_FOUND');
      expect(JSON.stringify(response.body)).not.toContain('Chat not found');
      expect(messageApi.calls(MESSAGE_API.chat).map((call) => call.url.pathname)).toEqual([messageApiUrls.getGetChatUrl(99)]);
    });

    test('maps a Message API 500 to 502 without leaking the upstream message', async () => {
      mockMessageApi();
      captureLogs();
      messageApi.on('post', MESSAGE_API.messages, { status: 500, raw: 'An error occurred while accessing the database.', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', authorizationFor(agent.id)).send({ content: 'Bonjour' });

      expectApiError(response, 502, 'BAD_GATEWAY');
      expect(JSON.stringify(response.body)).not.toContain('database');
    });

    // MAIR-290: the cause of an upstream 502 is the axios error, which holds the caller's Bearer token and the
    // request and response bodies. Whatever the BFF writes (JSON log lines on stdout, stderr, console) about the
    // failure describes it by its type and status, never by these values.
    test('MAIR-290 logs an upstream failure without the token, the message or the upstream body', async () => {
      mockMessageApi();
      const stdout = captureLogs();
      const stderr: string[] = [];
      jest.spyOn(process.stderr, 'write').mockImplementation(((chunk: string | Uint8Array) => {
        stderr.push(String(chunk));
        return true;
      }) as typeof process.stderr.write);
      for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) {
        jest.spyOn(console, level).mockImplementation((...args: unknown[]) => {
          stderr.push(args.map((arg) => (arg instanceof Error ? `${arg.stack} ${JSON.stringify(arg)}` : typeof arg === 'string' ? arg : JSON.stringify(arg))).join(' '));
        });
      }
      const authorization = authorizationFor(agent.id);
      const content = 'Call Jeanne Marker-290 at 06 12 34 56 78';
      messageApi.on('post', MESSAGE_API.messages, { status: 500, raw: 'Insert failed for jeanne.marker290@example.org', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', authorization).send({ content });

      expectApiError(response, 502, 'BAD_GATEWAY');
      const written = [...stdout.map((line) => JSON.stringify(line)), ...stderr].join('\n');
      expect(written).toContain('502');
      for (const value of [authorization.replace(/^Bearer /, ''), 'Marker-290', '06 12 34 56 78', 'jeanne.marker290@example.org']) {
        expect(written).not.toContain(value);
      }
    });

    test('keeps a declared Message API 403 when the caller may not leave the chat', async () => {
      mockMessageApi();
      messageApi.on('delete', MESSAGE_API.member, { status: 403, raw: 'Forbidden', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).delete('/conversations/conversation-4').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 403, 'FORBIDDEN');
      expectBffContract('delete', '/conversations/conversation-4', response);
      expect(JSON.stringify(response.body)).not.toContain('Forbidden');
    });

    test('answers 404 when Message API refuses the leave because the caller is not a member (400)', async () => {
      mockMessageApi();
      messageApi.on('delete', MESSAGE_API.member, { status: 400, raw: 'This user is not a member of the chat.', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).delete('/conversations/conversation-4').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 404, 'NOT_FOUND');
      expectBffContract('delete', '/conversations/conversation-4', response);
      expect(JSON.stringify(response.body)).not.toContain('member of the chat');
    });

    test('turns a Message API 4xx the route does not declare into a 502', async () => {
      mockMessageApi();
      messageApi.on('get', MESSAGE_API.chats, { status: 409, raw: 'Conflict', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/conversations').set('Authorization', authorizationFor(agent.id));

      expectApiError(response, 502, 'BAD_GATEWAY');
      expectBffContract('get', '/conversations', response);
    });

    test('maps a dropped Message API connection to 502', async () => {
      mockMessageApi();
      captureLogs();
      messageApi.on('post', MESSAGE_API.chats, { dropConnection: true });

      const response = await request(app).post('/groups').set('Authorization', authorizationFor(agent.id)).send({ name: 'Équipe', memberIds: [8] });

      expectApiError(response, 502, 'BAD_GATEWAY');
    });
  });

  describe('messaging V2 (MAIR-1154)', () => {
    // The token carries the role (MAIR-529), so whether the caller is a platform administrator needs no Core call.
    const auth = () => `Bearer ${sessionToken(agent.id, undefined, undefined, { role: 'User' })}`;
    const textError = (status: number, raw: string) => ({ status, raw, contentType: 'text/plain', outOfContract: true });

    test('GET /conversations/:id maps tags, reactions and system notes, naming former members through ONE directory read', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 0, 2)],
        messages: { 4: [
          messageView(41, sophie.id, {
            mentions: [agent.id, 99], mentions_everyone: true, group_mentions: [3], links: [{ kind: 'project', id: 12 }, { kind: 'task', id: 6, project_id: 12 }, { kind: 'task', id: 8 }, { kind: 'event', id: 5, start: '2026-09-30T22:30:00Z' }],
            reactions: [{ emoji: '👍', count: 2, user_ids: [agent.id, thomas.id] }], edited_at: '2026-09-15T09:05:00Z',
          }),
          systemNoteView(42, agent.id, 'member_removed', [thomas.id]),
        ] },
        members: { 4: [agent.id, sophie.id] },
      });
      messageApi.on('get', MESSAGE_API.mentionGroups, { body: { groups: [{ id: 3, name: 'Urbanisme' }] } });
      projectApi.on('get', PROJECT_API.project, { body: projectResult(12, 'Médiathèque') });
      projectApi.on('get', PROJECT_API.task, { body: taskView(6, { title: 'Devis toiture' }) });
      calendarApi.on('get', CALENDAR_API.event, { status: 404, raw: 'not found', contentType: 'text/plain', outOfContract: true });
      process.env.PROJECT_FRONT_URL = 'https://projets.mairie360.test/';
      process.env.CALENDAR_FRONT_URL = 'https://agenda.mairie360.test';
      try {
        const response = await request(app).get('/conversations/4').set('Authorization', auth());

        expect(response.status).toBe(200);
        expectBffContract('get', '/conversations/4', response);
        const [tagged, note] = response.body.messages;
        expect(tagged).toMatchObject({
          kind: 'user', editedAt: '2026-09-15T09:05:00Z', deleted: false, mentionsEveryone: true,
          mentions: [{ id: 'user-7', name: 'Agent Test' }],
          groupMentions: [{ id: 'group-3', name: 'Urbanisme' }],
          // MAIR-1166: the pages of the fronts; a task without its project gets no URL, an event opens on its Paris day.
          links: [
            { id: 'project-12', kind: 'project', title: 'Médiathèque', url: 'https://projets.mairie360.test/?project=12' },
            { id: 'task-6', kind: 'task', title: 'Devis toiture', url: 'https://projets.mairie360.test/?project=12&task=6' },
            { id: 'task-8', kind: 'task' },
            { id: 'event-5', kind: 'event', url: 'https://agenda.mairie360.test/?date=2026-10-01&event=5' },
          ],
          reactions: [{ emoji: '👍', count: 2, reactedByMe: true, userNames: ['Agent Test', 'Thomas Bernard'] }],
        });
        // The event (404) keeps its link without a title; the task without its project is not read.
        expect(tagged.links[2]).not.toHaveProperty('title');
        expect(tagged.links[3]).not.toHaveProperty('title');
        expect(projectApi.calls(PROJECT_API.task).map((call) => call.pathParams)).toEqual([{ projectId: '12', taskId: '6' }]);
        expect(note).toMatchObject({
          kind: 'system', content: '',
          systemEvent: { action: 'member_removed', actorId: 'user-7', actorName: 'Agent Test', userIds: ['user-9'], userNames: ['Thomas Bernard'] },
        });
        // Thomas (former member) and 99 (unknown) are read in one directory call; 99 has no name, so no mention.
        expect(coreApi.requests.map((call) => call.url.searchParams.get('ids'))).toEqual(['99,9']);
      } finally {
        delete process.env.PROJECT_FRONT_URL;
        delete process.env.CALENDAR_FRONT_URL;
      }
    });

    test('mair_1202 the links of a page carry the title of each object the caller may read, read once and in one wave', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 0, 2)],
        messages: { 4: [
          messageView(41, sophie.id, { links: [{ kind: 'project', id: 12 }, { kind: 'task', id: 6, project_id: 12 }, { kind: 'event', id: 5 }] }),
          messageView(42, agent.id, { links: [{ kind: 'project', id: 12 }, { kind: 'project', id: 13 }] }),
          messageView(43, agent.id, { deleted: true, content: '', links: [{ kind: 'project', id: 14 }] }),
        ] },
        members: { 4: [agent.id, sophie.id] },
      });
      projectApi.on('get', PROJECT_API.project, ({ pathParams }) => (pathParams.projectId === '12'
        ? { body: projectResult(12, 'Médiathèque') }
        : { status: 403, raw: 'forbidden', contentType: 'text/plain', outOfContract: true }));
      projectApi.on('get', PROJECT_API.task, { body: taskView(6, { title: 'Devis toiture' }) });
      calendarApi.on('get', CALENDAR_API.event, { body: eventResult(5, 'Conseil municipal') });

      const response = await request(app).get('/conversations/4/messages').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/4/messages', response);
      const [first, second] = response.body.messages;
      expect(first.links).toEqual([
        { id: 'project-12', kind: 'project', title: 'Médiathèque' },
        { id: 'task-6', kind: 'task', title: 'Devis toiture' },
        { id: 'event-5', kind: 'event', title: 'Conseil municipal' },
      ]);
      // Project 13 is refused to the caller: its link stays, without a title, and the page answers.
      expect(second.links).toEqual([{ id: 'project-12', kind: 'project', title: 'Médiathèque' }, { id: 'project-13', kind: 'project' }]);
      // Project 12, linked twice, is read once; the link of a deleted message is not read.
      expect(projectApi.calls(PROJECT_API.project).map((call) => call.pathParams.projectId).sort()).toEqual(['12', '13']);
      expect(projectApi.calls(PROJECT_API.task)).toHaveLength(1);
      expect(calendarApi.calls(CALENDAR_API.event)).toHaveLength(1);
      expect([...projectApi.requests, ...calendarApi.requests].every((call) => call.headers.authorization === auth())).toBe(true);
    });

    test('mair_1202 the titles are read together, at most 5 at once and at most 50 per answer', async () => {
      // 60 distinct projects over 12 messages: the reads overlap, never more than 5 run at once, and 50 are read.
      const page = Array.from({ length: 12 }, (_, index) => messageView(41 + index, sophie.id, {
        links: Array.from({ length: 5 }, (__, link) => ({ kind: 'project' as const, id: 100 + index * 5 + link })),
      }));
      mockMessageApi({ chats: [chatView(4)], messages: { 4: page }, members: { 4: [agent.id, sophie.id] } });
      projectApi.on('get', PROJECT_API.project, ({ pathParams }) => ({ body: projectResult(Number(pathParams.projectId)), delayMs: 20 }));

      const response = await request(app).get('/conversations/4/messages?limit=30').set('Authorization', auth());

      expect(response.status).toBe(200);
      expect(projectApi.calls(PROJECT_API.project)).toHaveLength(50);
      expect(projectApi.maxInFlight).toBe(5);
      const titled = response.body.messages.flatMap((message: { links: Array<{ title?: string }> }) => message.links)
        .filter((link: { title?: string }) => link.title !== undefined);
      expect(titled).toHaveLength(50);
    });

    test('mair_1202 a business API down leaves the links without a title and the page answers', async () => {
      mockMessageApi({
        chats: [chatView(4)],
        messages: { 4: [messageView(41, sophie.id, { links: [{ kind: 'project', id: 12 }, { kind: 'event', id: 5 }] })] },
        members: { 4: [agent.id, sophie.id] },
      });
      projectApi.on('get', PROJECT_API.project, { dropConnection: true });
      calendarApi.on('get', CALENDAR_API.event, { status: 500, raw: 'boom', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/conversations/4/messages').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/4/messages', response);
      expect(response.body.messages[0].links).toEqual([{ id: 'project-12', kind: 'project' }, { id: 'event-5', kind: 'event' }]);
    });

    test('POST /conversations/:id/messages forwards replyTo and the tags as Message API names them', async () => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id, sophie.id] }, postedMessageId: 50 });
      messageApi.on('get', MESSAGE_API.mentionGroups, { body: { groups: [{ id: 3, name: 'Urbanisme' }] } });
      projectApi.on('get', PROJECT_API.project, { body: projectResult(12, 'Médiathèque') });

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', auth()).send({
        content: 'Voir le projet', replyTo: 'message-41', mentionIds: ['user-8'], mentionEveryone: false,
        groupMentionIds: ['group-3'], links: [{ id: 'project-12' }, { id: 'task-5' }],
      });

      expect(response.status).toBe(201);
      expectBffContract('post', '/conversations/conversation-4/messages', response);
      expect(messageApi.calls(MESSAGE_API.messages, 'POST')[0]?.body).toEqual({
        content: 'Voir le projet', citation: 41, mentions: [8], mentions_everyone: false, group_mentions: [3],
        links: [{ kind: 'project', id: 12 }, { kind: 'task', id: 5 }],
      });
      expect(response.body.message).toMatchObject({
        id: 'message-50', citation: 'message-41', mentions: [{ id: 'user-8', name: 'Sophie Leroy' }],
        groupMentions: [{ id: 'group-3', name: 'Urbanisme' }], links: [{ id: 'project-12', kind: 'project', title: 'Médiathèque' }, { id: 'task-5', kind: 'task' }],
      });
    });

    test('MAIR-1220 a sent reply shows its quote at once, with the quoted author and excerpt', async () => {
      mockMessageApi({
        chats: [chatView(4)],
        messages: { 4: [messageView(41, sophie.id, { content: 'Le permis de la rue Pasteur ?' })] },
        members: { 4: [agent.id, sophie.id] },
        postedMessageId: 50,
      });

      const response = await request(app).post('/conversations/conversation-4/messages').set('Authorization', auth())
        .send({ content: 'Accordé hier.', replyTo: 'message-41' });

      expect(response.status).toBe(201);
      expectBffContract('post', '/conversations/conversation-4/messages', response);
      expect(response.body.message).toMatchObject({
        id: 'message-50', content: 'Accordé hier.', direction: 'outgoing', citation: 'message-41',
        quoted: { id: 'message-41', authorId: 'user-8', authorName: 'Sophie Leroy', excerpt: 'Le permis de la rue Pasteur ?', deleted: false },
      });
    });

    test('MAIR-1220 a reply to a deleted message keeps its citation, marked deleted, without author nor content', async () => {
      mockMessageApi({
        chats: [chatView(4, 'Équipe communication', 0, 2)],
        messages: { 4: [messageView(42, agent.id, { content: 'Accordé hier.', citation: 41, quoted: { id: 41, deleted: true } })] },
        members: { 4: [agent.id, sophie.id] },
      });

      const response = await request(app).get('/conversations/conversation-4').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/conversation-4', response);
      const [reply] = response.body.messages;
      expect(reply).toMatchObject({ id: 'message-42', citation: 'message-41' });
      expect(reply.quoted).toEqual({ id: 'message-41', deleted: true });
    });

    test('POST /conversations/:id/messages refuses an invalid link id before calling Message API', async () => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id] } });
      const response = await request(app).post('/conversations/4/messages').set('Authorization', auth())
        .send({ content: 'x', links: [{ id: 'folder-1' }] });
      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toEqual([]);
    });

    test('PATCH /conversations/:id/messages/:messageId edits the message and only sends the tags present', async () => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id, sophie.id] } });
      messageApi.on('patch', MESSAGE_API.message, ({ body }) => ({
        body: messageView(41, agent.id, { content: (body as { content: string }).content, edited_at: '2026-09-15T10:00:00Z', mentions: [8] }),
      }));

      const response = await request(app).patch('/conversations/4/messages/message-41').set('Authorization', auth())
        .send({ content: 'Corrigé', mentionIds: [8] });

      expect(response.status).toBe(200);
      expectBffContract('patch', '/conversations/4/messages/message-41', response);
      expect(messageApi.calls(MESSAGE_API.message, 'PATCH')[0]?.body).toEqual({ content: 'Corrigé', mentions: [8] });
      expect(response.body.message).toMatchObject({
        id: 'message-41', content: 'Corrigé', editedAt: '2026-09-15T10:00:00Z', direction: 'outgoing', mentions: [{ id: 'user-8', name: 'Sophie Leroy' }],
      });
    });

    test.each([[400, 400], [403, 403], [404, 404]])('PATCH keeps a Message API %i', async (upstream, expected) => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id] } });
      messageApi.on('patch', MESSAGE_API.message, textError(upstream, 'refused'));
      const response = await request(app).patch('/conversations/4/messages/41').set('Authorization', auth()).send({ content: 'x' });
      expect(response.status).toBe(expected);
      expectBffContract('patch', '/conversations/4/messages/41', response);
    });

    test('DELETE /conversations/:id/messages/:messageId answers the tombstone read back from the changes', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id, sophie.id] } });
      messageApi.on('delete', MESSAGE_API.message, { status: 204 });
      messageApi.on('get', MESSAGE_API.chat, ({ url }) => {
        expect(url.searchParams.get('since')).toEqual(expect.any(String));
        return { body: chatResult(chatView(4), [messageView(41, agent.id, { content: '', deleted: true, created_at: '2026-09-15T08:00:00Z' })]) };
      });

      const response = await request(app).delete('/conversations/4/messages/41').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('delete', '/conversations/4/messages/41', response);
      expect(response.body.message).toMatchObject({ id: 'message-41', deleted: true, content: '', sentAt: '2026-09-15T08:00:00Z', authorName: 'Agent Test' });
    });

    test('DELETE of a message still answers a tombstone when the read back fails', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id] } });
      messageApi.on('delete', MESSAGE_API.message, { status: 204 });
      messageApi.on('get', MESSAGE_API.chat, textError(500, 'boom'));

      const response = await request(app).delete('/conversations/4/messages/41').set('Authorization', auth());

      expect(response.status).toBe(200);
      expect(response.body.message).toMatchObject({ id: 'message-41', deleted: true, content: '', reactions: [] });
    });

    test('POST and DELETE /reactions answer every reaction with the caller\'s own and the names', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id, sophie.id] } });
      messageApi.on('post', MESSAGE_API.reactions, { body: { reactions: [{ emoji: '👍', count: 2, user_ids: [sophie.id, agent.id] }] } });
      messageApi.on('delete', MESSAGE_API.reactions, { body: { reactions: [{ emoji: '👍', count: 1, user_ids: [sophie.id] }] } });

      const added = await request(app).post('/conversations/4/messages/41/reactions').set('Authorization', auth()).send({ emoji: '👍' });
      const removed = await request(app).delete('/conversations/4/messages/41/reactions').query({ emoji: '👍' }).set('Authorization', auth());

      expect(added.status).toBe(200);
      expectBffContract('post', '/conversations/4/messages/41/reactions', added);
      expect(added.body).toEqual({ reactions: [{ emoji: '👍', count: 2, reactedByMe: true, userNames: ['Sophie Leroy', 'Agent Test'] }] });
      expect(messageApi.calls(MESSAGE_API.reactions, 'POST')[0]?.body).toEqual({ emoji: '👍' });
      expect(removed.body).toEqual({ reactions: [{ emoji: '👍', count: 1, reactedByMe: false, userNames: ['Sophie Leroy'] }] });
      expect(messageApi.calls(MESSAGE_API.reactions, 'DELETE')[0]?.url.searchParams.get('emoji')).toBe('👍');
    });

    test('a reaction refuses whitespace and over-long emojis before calling Message API', async () => {
      for (const emoji of ['a b', '😀'.repeat(33), '']) {
        const response = await request(app).post('/conversations/4/messages/41/reactions').set('Authorization', auth()).send({ emoji });
        expect(response.status).toBe(400);
      }
      expect(messageApi.requests).toEqual([]);
    });

    // MAIR-1203: ZAP stored `<script>alert(1);</script>` as a reaction, then read it back in the message list.
    test.each(['<script>alert(1);</script>', '../../etc/passwd', 'abc', '123', '👍x', '‍'])(
      'MAIR-1203 a reaction refuses the non-emoji text %j before calling Message API, on add and on removal',
      async (emoji) => {
        const added = await request(app).post('/conversations/4/messages/41/reactions').set('Authorization', auth()).send({ emoji });
        const removed = await request(app).delete('/conversations/4/messages/41/reactions').query({ emoji }).set('Authorization', auth());

        expect(added.status).toBe(400);
        expect(added.body.error.details.map((detail: { path: string }) => detail.path)).toContain('body.emoji');
        expect(removed.status).toBe(400);
        expect(messageApi.requests).toEqual([]);
      },
    );

    test.each(['👍', '❤️', '👍🏽', '👨‍👩‍👧', '🇫🇷', '1️⃣', '🏴󠁧󠁢󠁳󠁣󠁴󠁿', '👍🎉'])('MAIR-1203 a reaction still accepts the emoji %s', async (emoji) => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] } });
      messageApi.on('post', MESSAGE_API.reactions, { body: { reactions: [{ emoji, count: 1, reacted_by_me: true, user_ids: [7] }] } });

      const response = await request(app).post('/conversations/4/messages/41/reactions').set('Authorization', auth()).send({ emoji });

      expect(response.status).not.toBe(400);
    });

    test('GET /conversations/:id/members lists the members, the group administrator and canManage', async () => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] } });
      messageApi.on('get', MESSAGE_API.users, { body: chatUsers([agent.id, sophie.id], false, { 7: ['Agent', 'Test'], 8: ['Sophie', 'Leroy'] }, [agent.id]) });

      const response = await request(app).get('/conversations/4/members').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/4/members', response);
      expect(response.body).toEqual({
        members: [{ id: 'user-7', name: 'Agent Test', isAdmin: true }, { id: 'user-8', name: 'Sophie Leroy', isAdmin: false }],
        canManage: true,
      });
    });

    test('canManage: a plain member of a group cannot manage it, a platform Admin can, nobody in a direct chat', async () => {
      mockMessageApi({ chats: [chatView(4), directChatView(5, sophie.id, 'Sophie Leroy')], messages: { 4: [], 5: [] }, members: { 4: [agent.id, sophie.id], 5: [agent.id, sophie.id] } });
      const plain = await request(app).get('/conversations/4/members').set('Authorization', `Bearer ${sessionToken(agent.id, undefined, undefined, { role: 'User' })}`);
      const admin = await request(app).get('/conversations/4/members').set('Authorization', `Bearer ${sessionToken(agent.id, undefined, undefined, { role: 'Admin' })}`);
      const direct = await request(app).get('/conversations/5/members').set('Authorization', `Bearer ${sessionToken(agent.id, undefined, undefined, { role: 'Admin' })}`);
      expect([plain.body.canManage, admin.body.canManage, direct.body.canManage]).toEqual([false, true, false]);
    });

    test('POST /conversations/:id/members adds the agents and answers the members and the system note', async () => {
      const members = [agent.id, sophie.id];
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: members } });
      messageApi.on('post', MESSAGE_API.users, ({ body }) => {
        const added = (body as { users_id: number[] }).users_id;
        members.push(...added);
        return { body: { added, chat_id: 4, system_message: systemNoteView(60, agent.id, 'members_added', added) } };
      });

      const response = await request(app).post('/conversations/4/members').set('Authorization', auth()).send({ userIds: ['user-9'] });

      expect(response.status).toBe(200);
      expectBffContract('post', '/conversations/4/members', response);
      expect(messageApi.calls(MESSAGE_API.users, 'POST')[0]?.body).toEqual({ users_id: [9] });
      expect(response.body.members.map((member: { id: string }) => member.id)).toEqual(['user-7', 'user-8', 'user-9']);
      expect(response.body.systemMessage).toMatchObject({
        id: 'message-60', kind: 'system', systemEvent: { action: 'members_added', actorName: 'Agent Test', userIds: ['user-9'], userNames: ['Thomas Bernard'] },
      });
    });

    test.each([403, 409])('POST /conversations/:id/members keeps a Message API %i', async (status) => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id] } });
      messageApi.on('post', MESSAGE_API.users, textError(status, 'refused'));
      const response = await request(app).post('/conversations/4/members').set('Authorization', auth()).send({ userIds: [9] });
      expect(response.status).toBe(status);
      expectBffContract('post', '/conversations/4/members', response);
    });

    test('DELETE /conversations/:id/members/:userId removes the member and finds the system note it wrote', async () => {
      const members = [agent.id, sophie.id, thomas.id];
      mockMessageApi({
        chats: [chatView(4)],
        messages: { 4: [messageView(61, sophie.id), systemNoteView(62, agent.id, 'member_removed', [thomas.id])] },
        members: { 4: members },
      });
      messageApi.on('delete', MESSAGE_API.member, () => { members.pop(); return { status: 204 }; });

      const response = await request(app).delete('/conversations/4/members/user-9').set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('delete', '/conversations/4/members/user-9', response);
      expect(response.body.members).toHaveLength(2);
      expect(response.body.systemMessage).toMatchObject({ id: 'message-62', systemEvent: { action: 'member_removed', userNames: ['Thomas Bernard'] } });
    });

    test('DELETE /conversations/:id/members/:userId refuses the caller and maps a non-member to 404', async () => {
      mockMessageApi({ chats: [chatView(4)], messages: { 4: [] }, members: { 4: [agent.id] } });
      messageApi.on('delete', MESSAGE_API.member, textError(400, 'Not a member.'));
      const self = await request(app).delete('/conversations/4/members/7').set('Authorization', auth());
      const other = await request(app).delete('/conversations/4/members/9').set('Authorization', auth());
      expectApiError(self, 400, 'BAD_REQUEST');
      expectApiError(other, 404, 'NOT_FOUND');
      expect(messageApi.calls(MESSAGE_API.member, 'DELETE')).toHaveLength(1);
    });

    test('POST /conversations/:id/leave removes the caller and answers 204', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id] } });
      const response = await request(app).post('/conversations/4/leave').set('Authorization', auth());
      expect(response.status).toBe(204);
      expect(messageApi.calls(MESSAGE_API.member, 'DELETE').map((call) => call.url.pathname)).toEqual([messageApiUrls.getRemoveUserFromChatUrl(4, agent.id)]);
    });

    test('GET /conversations/:id/search answers messages with excerpt and highlights, people, and files', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id, sophie.id] } });
      messageApi.on('get', MESSAGE_API.search, ({ url }) => {
        const type = url.searchParams.get('type');
        if (type === 'people') return { body: { type: 'people', items: [{ id: 8, first_name: 'Sophie', last_name: 'Leroy' }], has_more: false, total: 1 } };
        if (type === 'files') return { body: { type: 'files', items: [], has_more: false, total: 0 } };
        return { body: { type: 'messages', items: [{ id: 41, sender_id: sophie.id, created_at: '2026-09-15T09:00:00Z', content: 'Le Permis et le permis' }], has_more: true, total: 3 } };
      });

      const messages = await request(app).get('/conversations/4/search').query({ q: 'permis', limit: 1 }).set('Authorization', auth());
      const people = await request(app).get('/conversations/4/search').query({ q: 'sop', type: 'people' }).set('Authorization', auth());
      const files = await request(app).get('/conversations/4/search').query({ q: 'x', type: 'files' }).set('Authorization', auth());

      expectBffContract('get', '/conversations/4/search', messages);
      expect(messages.body).toEqual({
        type: 'messages', hasMore: true, total: 3,
        items: [{
          messageId: 'message-41', authorId: 'user-8', authorName: 'Sophie Leroy', createdAt: '2026-09-15T09:00:00Z',
          excerpt: 'Le Permis et le permis', highlights: [{ start: 3, length: 6 }, { start: 16, length: 6 }],
        }],
      });
      expect(messageApi.calls(MESSAGE_API.search)[0]?.url.search).toBe('?q=permis&type=messages&limit=1');
      expect(people.body).toEqual({ type: 'people', items: [{ id: 'user-8', name: 'Sophie Leroy' }], hasMore: false, total: 1 });
      expect(files.body).toEqual({ type: 'files', items: [], hasMore: false, total: 0 });
    });

    test('GET /conversations/:id/search refuses a blank query before calling Message API', async () => {
      const response = await request(app).get('/conversations/4/search').query({ q: '  ' }).set('Authorization', auth());
      expectApiError(response, 400, 'BAD_REQUEST');
      expect(messageApi.requests).toEqual([]);
    });

    test('GET /conversations/:id/mention-suggestions: other members by name without accents, groups, everyone', async () => {
      mockMessageApi({ chats: [chatView(4)], members: { 4: [agent.id, sophie.id, thomas.id] } });
      messageApi.on('get', MESSAGE_API.mentionGroups, { body: { groups: [{ id: 3, name: 'Équipe Sophie' }] } });

      const response = await request(app).get('/conversations/4/mention-suggestions').query({ q: 'SOPHIE' }).set('Authorization', auth());
      const empty = await request(app).get('/conversations/4/mention-suggestions').set('Authorization', auth());
      const tout = await request(app).get('/conversations/4/mention-suggestions').query({ q: 'tout le' }).set('Authorization', auth());

      expect(response.status).toBe(200);
      expectBffContract('get', '/conversations/4/mention-suggestions', response);
      expect(response.body).toEqual({ everyone: false, groups: [{ id: 'group-3', name: 'Équipe Sophie' }], people: [{ id: 'user-8', name: 'Sophie Leroy' }] });
      expect(messageApi.calls(MESSAGE_API.mentionGroups)[0]?.url.search).toBe('?q=SOPHIE');
      expect(empty.body.everyone).toBe(true);
      expect(empty.body.people.map((person: { id: string }) => person.id)).toEqual(['user-8', 'user-9']);
      expect(tout.body.everyone).toBe(true);
    });

    test('GET /link-suggestions filters the business references by title and adds the front URLs', async () => {
      projectApi.on('get', PROJECT_API.projects, { body: projectsResult([projectListItem(12, { name: 'Médiathèque' }), projectListItem(13, { name: 'Voirie' })]) });
      projectApi.on('get', PROJECT_API.tasks, ({ pathParams }) => ({
        body: tasksResult(pathParams.projectId === '12' ? [taskView(5, { title: 'Devis médiathèque' })] : []),
      }));
      calendarApi.on('get', CALENDAR_API.calendar, { body: calendarResult([eventView(7, { name: 'Inauguration mediatheque' })]) });
      process.env.PROJECT_FRONT_URL = 'https://projets.mairie360.test';
      process.env.CALENDAR_FRONT_URL = 'not a url';
      try {
        const response = await request(app).get('/link-suggestions').query({ q: 'mediathe' })
          .set('Authorization', `Bearer ${sessionToken(agent.id, undefined, undefined, { role: 'Admin' })}`);

        expect(response.status).toBe(200);
        expectBffContract('get', '/link-suggestions', response);
        expect(response.body).toEqual({
          items: [
            { id: 'project-12', kind: 'project', title: 'Médiathèque', detail: 'Projet', url: 'https://projets.mairie360.test/?project=12' },
            { id: 'task-5', kind: 'task', title: 'Devis médiathèque', detail: 'Tâche · Médiathèque', url: 'https://projets.mairie360.test/?project=12&task=5' },
            { id: 'event-7', kind: 'event', title: 'Inauguration mediatheque', detail: expect.stringMatching(/^Calendrier · /) },
          ],
          sources: { projects: 'available', calendar: 'available' },
        });
      } finally {
        delete process.env.PROJECT_FRONT_URL;
        delete process.env.CALENDAR_FRONT_URL;
      }
    });

    test('GET /link-suggestions reports a failing source unavailable and requires a session', async () => {
      projectApi.on('get', PROJECT_API.projects, textError(500, 'boom'));
      calendarApi.on('get', CALENDAR_API.calendar, { body: calendarResult([]) });
      const response = await request(app).get('/link-suggestions').set('Authorization', auth());
      const anonymous = await request(app).get('/link-suggestions');
      expect(response.body).toEqual({ items: [], sources: { projects: 'unavailable', calendar: 'available' } });
      expect(anonymous.status).toBe(401);
    });
  });

  describe('GET /business-references', () => {
    type Scenario = { projects?: ProjectListItemView[]; tasks?: Record<number, TaskView[]>; events?: EventView[]; coreRoles?: string[] };
    function mockBusinessApis({ projects = [], tasks = {}, events = [], coreRoles = ['User'] }: Scenario = {}) {
      projectApi.on('get', PROJECT_API.projects, { body: projectsResult(projects) });
      projectApi.on('get', PROJECT_API.tasks, ({ pathParams }) => {
        const id = Number(pathParams.projectId);
        return projects.some((project) => project.id === id)
          ? { body: tasksResult(tasks[id] ?? []) }
          : { status: 404, raw: 'Unknown project.', contentType: 'text/plain', outOfContract: true };
      });
      calendarApi.on('get', CALENDAR_API.calendar, { body: calendarResult(events) });
      coreApi.on('get', CORE_API.me, { body: {
        first_name: 'Agent', last_name: 'Test', email: 'agent@mairie.test', status: 'active', groups: [],
        role: coreRoles[0] ?? '', roles: coreRoles, modules: ['dashboard', 'messages'], has_photo: false,
      } });
    }
    const withClaims = (claims: object) => `Bearer ${sessionToken(agent.id, undefined, undefined, claims)}`;

    test('MAIR-525: aggregates project, task and event references from the APIs, never another BFF', async () => {
      const budget = projectListItem(42, { name: 'Budget participatif' });
      const school = projectListItem(43, { name: 'École', tasks_total: 0 });
      mockBusinessApis({
        projects: [budget, school],
        tasks: { 42: [taskView(7, { title: 'Validation', assigned_to: agent.id })] },
        // 08:00Z and 22:30Z are the 8th at 10:00 and the 13th at 00:30 in Paris.
        events: [eventView(9, { name: 'Conseil', start: '2026-09-08T08:00:00Z' }), eventView(10, { name: 'Permanence', start: '2026-09-12T22:30:00Z' })],
      });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expectBffContract('get', '/business-references', response);
      expect(response.headers['cache-control']).toBe('no-store');
      expect(response.body).toEqual({
        references: [
          { id: 'project:project-42', title: 'Budget participatif', kind: 'project', description: 'Projet' },
          { id: 'project:project-43', title: 'École', kind: 'project', description: 'Projet' },
          { id: 'task:task-7', title: 'Validation', kind: 'task', description: 'Tâche · Budget participatif' },
          { id: 'event:9', title: 'Conseil', kind: 'event', description: 'Calendrier · 2026-09-08' },
          { id: 'event:10', title: 'Permanence', kind: 'event', description: 'Calendrier · 2026-09-13' },
        ],
        sources: { projects: 'available', calendar: 'available' },
      });

      expect(upstreamSequence(projectApi)).toContain(called('GET', projectApiUrls.getGetProjectsUrl({ limit: PROJECTS_PAGE_LIMIT })));
      // Only the project with active tasks gets its list read.
      expect(projectApi.calls(PROJECT_API.tasks).map((call) => call.pathParams.projectId)).toEqual(['42']);
      const [calendar] = calendarApi.calls(CALENDAR_API.calendar);
      expect(calendar.url.pathname).toBe(calendarApiUrls.getGetCalendarUrl({ start: '', end: '' }).split('?')[0]);
      // About six months around today, never more than one year (MAIR-400), in one Calendar API call.
      const { start, end } = Object.fromEntries(calendar.url.searchParams);
      const days = (Date.parse(end!) - Date.parse(start!)) / 86_400_000;
      expect(days).toBeGreaterThan(300);
      expect(days).toBeLessThan(366);
      expect(calendar.undeclaredQuery).toEqual([]);
      expect([...projectApi.requests, ...calendarApi.requests].every((call) => call.headers.authorization === authorizationFor(agent.id))).toBe(true);
    });

    test.each([
      ['an agent (roles from Core)', () => authorizationFor(agent.id), ['User'], ['task:task-1']],
      ['a Responsable (roles from Core)', () => authorizationFor(agent.id), ['Responsable'], ['task:task-1', 'task:task-2']],
      ['an admin (role in the token, MAIR-529)', () => withClaims({ role: 'admin' }), ['User'], ['task:task-1', 'task:task-2']],
      ['an agent (role in the token) whom Core calls admin', () => withClaims({ role: 'User' }), ['admin'], ['task:task-1']],
      ['an agent (empty role in the token, roles from Core)', () => withClaims({ role: '' }), ['User'], ['task:task-1']],
      ['an agent whose token only has a `roles` claim (ignored)', () => withClaims({ roles: ['admin'] }), ['User'], ['task:task-1']],
    ])('MAIR-525: offers %s the tasks BFF Project would show them', async (_label, authorization, coreRoles, expected) => {
      mockBusinessApis({
        projects: [projectListItem(1, { tasks_total: 2 })], coreRoles,
        tasks: { 1: [taskView(1, { assigned_to: agent.id }), taskView(2, { assigned_to: 999 })] },
      });

      const response = await request(app).get('/business-references').set('Authorization', authorization());

      expect(response.status).toBe(200);
      expect(response.body.references.filter((reference: { kind: string }) => reference.kind === 'task').map((reference: { id: string }) => reference.id))
        .toEqual(expected);
    });

    test('MAIR-525: roles Core cannot give fall back to the caller\'s own tasks, the projects stay available', async () => {
      mockBusinessApis({ projects: [projectListItem(1, { tasks_total: 2 })], tasks: { 1: [taskView(1, { assigned_to: agent.id }), taskView(2)] } });
      coreApi.on('get', CORE_API.me, { status: 500, raw: 'boom', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.body.sources.projects).toBe('available');
      expect(response.body.references.filter((reference: { kind: string }) => reference.kind === 'task').map((reference: { id: string }) => reference.id))
        .toEqual(['task:task-1']);
    });

    test('MAIR-525: a token with a role never calls Core for it', async () => {
      mockBusinessApis({ projects: [projectListItem(1)], tasks: { 1: [taskView(1)] } });

      await request(app).get('/business-references').set('Authorization', withClaims({ role: 'Maire' }));

      expect(coreApi.calls(CORE_API.me)).toHaveLength(0);
    });

    test('lists only the events the caller is a member of, like BFF Calendar', async () => {
      mockBusinessApis({ events: [eventView(1), eventView(2, { is_member: false })] });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.body.references.map((reference: { id: string }) => reference.id)).toEqual(['event:1']);
    });

    test('keeps a project whose task list fails without inventing its tasks', async () => {
      mockBusinessApis({ projects: [projectListItem(42, { name: 'Budget participatif' })] });
      projectApi.on('get', PROJECT_API.tasks, { status: 500, raw: 'boom', contentType: 'text/plain', outOfContract: true });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expect(response.body).toEqual({
        references: [{ id: 'project:project-42', title: 'Budget participatif', kind: 'project', description: 'Projet' }],
        sources: { projects: 'available', calendar: 'available' },
      });
    });

    test('reads the task lists of projects with active tasks only, at most MAX_PROJECT_DETAILS of them (MAIR-400)', async () => {
      const done = projectListItem(1, { name: 'Terminé', tasks_total: 3, tasks_completed: 3 });
      const busy = Array.from({ length: MAX_PROJECT_DETAILS + 5 }, (_, index) => projectListItem(100 + index));
      mockBusinessApis({ projects: [done, ...busy] });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.status).toBe(200);
      expect(response.body.references.filter((reference: { kind: string }) => reference.kind === 'project')).toHaveLength(busy.length + 1);
      const read = projectApi.calls(PROJECT_API.tasks).map((call) => call.pathParams.projectId);
      expect(read).toHaveLength(MAX_PROJECT_DETAILS);
      expect(read).not.toContain('1');
    });

    test('MAIR-525: the calendar is one call whatever the number of events (no detail per event)', async () => {
      mockBusinessApis({ events: Array.from({ length: 100 }, (_, index) => eventView(index + 1)) });

      const response = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(response.body.references).toHaveLength(100);
      expect(calendarApi.requests).toHaveLength(1);
    });

    test('marks each failing source unavailable independently', async () => {
      mockBusinessApis({ events: [eventView(9, { name: 'Conseil' })] });
      projectApi.on('get', PROJECT_API.projects, { status: 502, raw: 'Project API indisponible', contentType: 'text/plain', outOfContract: true });

      const projectsDown = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(projectsDown.status).toBe(200);
      expectBffContract('get', '/business-references', projectsDown);
      expect(projectsDown.body.sources).toEqual({ projects: 'unavailable', calendar: 'available' });
      expect(projectsDown.body.references.map((reference: { id: string }) => reference.id)).toEqual(['event:9']);
      expect(projectApi.calls(PROJECT_API.tasks)).toHaveLength(0);

      mockBusinessApis({ projects: [projectListItem(1)] });
      calendarApi.on('get', CALENDAR_API.calendar, { dropConnection: true });

      const calendarDown = await request(app).get('/business-references').set('Authorization', authorizationFor(agent.id));

      expect(calendarDown.status).toBe(200);
      expect(calendarDown.body.sources).toEqual({ projects: 'available', calendar: 'unavailable' });
    });

    test('requires a session and calls no API without it', async () => {
      mockBusinessApis();

      const response = await request(app).get('/business-references');

      expect(response.status).toBe(401);
      expectBffContract('get', '/business-references', response);
      expect([...projectApi.requests, ...calendarApi.requests]).toHaveLength(0);
    });
  });

  describe('upstream configuration (MAIR-431)', () => {
    /** Runs `call` with `<service>_URL` unset, then restores it. */
    async function withoutUrl<T>(service: string, call: () => Promise<T>): Promise<T> {
      const saved = process.env[`${service}_URL`];
      delete process.env[`${service}_URL`];
      try {
        return await call();
      } finally {
        process.env[`${service}_URL`] = saved;
      }
    }

    test.each([
      ['MESSAGE_API', 'get', '/conversations', undefined],
      ['MESSAGE_API', 'delete', '/conversations/conversation-4', undefined],
      ['MESSAGE_API', 'get', '/conversations/conversation-4/messages', undefined],
      ['MESSAGE_API', 'post', '/conversations/conversation-4/messages', { content: 'Bonjour' }],
      ['MESSAGE_API', 'post', '/direct-messages', { recipientId: 'user-8', message: 'Bonjour' }],
      ['MESSAGE_API', 'post', '/groups', { name: 'Équipe', memberIds: [8] }],
      ['MESSAGE_API', 'get', '/messaging/bootstrap', undefined],
      ['CORE_API', 'get', '/messaging/me', undefined],
      ['CORE_API', 'get', '/contacts', undefined],
      ['MESSAGE_API', 'post', '/conversations/conversation-4/read', { readUntilMessageId: 'message-42' }],
      ['CORE_API', 'post', '/attachments', { files: [{ name: 'note.pdf' }] }],
    ] as const)('without %s_URL, %s %s answers a declared 503 and calls no default host', async (service, method, url, body) => {
      mockMessageApi({ chats: [chatView(4, 'Équipe communication')], members: { 4: [agent.id, sophie.id] } });

      const response = await withoutUrl(service, () => {
        const call = request(app)[method](url).set('Authorization', authorizationFor(agent.id));
        return body === undefined ? call : call.send(body);
      });

      expectApiError(response, 503, 'SERVICE_UNAVAILABLE');
      expectBffContract(method, url, response);
      expect((service === 'MESSAGE_API' ? messageApi : coreApi).requests).toEqual([]);
      // GET /messaging/bootstrap answers as soon as one branch fails: let its other (Core API) calls end
      // before the next test resets the mocks.
      await new Promise((resolve) => setTimeout(resolve, 100));
    });

    test('names the missing service in the 503', async () => {
      const response = await withoutUrl('CORE_API', () => request(app).get('/messaging/me').set('Authorization', authorizationFor(agent.id)));

      expect(response.body.error.message).toBe('The CORE_API service is not configured.');
    });

    test.each([
      ['PROJECT_API', { projects: 'unavailable', calendar: 'available' }],
      ['CALENDAR_API', { projects: 'available', calendar: 'unavailable' }],
    ] as const)('GET /business-references marks the source unavailable without %s_URL', async (service, sources) => {
      projectApi.on('get', PROJECT_API.projects, { body: projectsResult([]) });
      calendarApi.on('get', CALENDAR_API.calendar, { body: calendarResult([]) });
      coreApi.on('get', CORE_API.me, { body: { first_name: 'Agent', last_name: 'Test', email: 'agent@mairie.test', status: 'active', groups: [], role: '', roles: [], modules: ['dashboard'], has_photo: false } });

      const response = await withoutUrl(service, () => request(app).get('/business-references').set('Authorization', authorizationFor(agent.id)));

      expect(response.status).toBe(200);
      expectBffContract('get', '/business-references', response);
      expect(response.body.sources).toEqual(sources);
      expect((service === 'PROJECT_API' ? projectApi : calendarApi).requests).toEqual([]);
    });

    test('reads the upstream URL on every call, not at import time', async () => {
      mockMessageApi();
      const other = new ContractMockServer('MESSAGE_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
      await other.start();
      other.on('get', MESSAGE_API.chats, { body: chatsResult([]) });
      const saved = process.env.MESSAGE_API_URL;
      process.env.MESSAGE_API_URL = other.url;
      try {
        const response = await request(app).get('/conversations').set('Authorization', authorizationFor(agent.id));

        expect(response.status).toBe(200);
        expect(other.requests).toHaveLength(1);
        expect(messageApi.requests).toEqual([]);
        expect(other.violations).toEqual([]);
      } finally {
        process.env.MESSAGE_API_URL = saved;
        await other.stop();
      }
    });
  });
});
