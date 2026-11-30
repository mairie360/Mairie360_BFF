import { readFileSync } from 'node:fs';
import path from 'node:path';
import type { JsonSchema, OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract, resolveOrvalPackage } from './support/orval-contract';
import {
  calendarApiUrls, calendarResult, eventResult, eventView, projectResult, chatResult, acknowledgeReadResult, chatUsers, chatView, chatsResult, coreApiUrls, createChatResult, directChatView,
  directoryUsers, messageApiUrls, messageView, systemNoteView, postMessageResult, projectApiUrls, projectListItem, projectsResult, taskView, tasksResult, users,
} from './support/upstream-fixtures';

// Les contrats des services amont sont reconstruits depuis les paquets @mairie360/*-openapi installés :
// monter la version dans package.json suffit à tester le BFF contre le nouveau contrat.

const PACKAGES = [
  '@mairie360/message-api-openapi',
  '@mairie360/core-api-openapi',
  '@mairie360/project-api-openapi',
  '@mairie360/calendar-api-openapi',
] as const;

const messageApi = loadOrvalContract('@mairie360/message-api-openapi');
const coreApi = loadOrvalContract('@mairie360/core-api-openapi');
const projectApi = loadOrvalContract('@mairie360/project-api-openapi');
const calendarApi = loadOrvalContract('@mairie360/calendar-api-openapi');

/** Chemin d'une opération tel que le client généré le construit (helper `get*Url`), sans sa query string. */
const pathname = (url: string) => new URL(url, 'http://upstream').pathname;

// Opérations amont réellement appelées par le BFF (src/clients/, src/routes/check_apis.ts,
// src/routes/Messages/business_references.ts), adressées par les helpers d'URL des clients générés.
const CONSUMED = [
  { contract: messageApi, operationId: 'getChats', method: 'get', url: messageApiUrls.getGetChatsUrl() },
  { contract: messageApi, operationId: 'createChat', method: 'post', url: messageApiUrls.getCreateChatUrl() },
  { contract: messageApi, operationId: 'openDirectChat', method: 'post', url: messageApiUrls.getOpenDirectChatUrl() },
  { contract: messageApi, operationId: 'getChat', method: 'get', url: messageApiUrls.getGetChatUrl(4) },
  { contract: messageApi, operationId: 'removeUserFromChat', method: 'delete', url: messageApiUrls.getRemoveUserFromChatUrl(4, 7) },
  { contract: messageApi, operationId: 'postMessage', method: 'post', url: messageApiUrls.getPostMessageUrl(4) },
  { contract: messageApi, operationId: 'getChatUsers', method: 'get', url: messageApiUrls.getGetChatUsersUrl(4) },
  { contract: messageApi, operationId: 'acknowledgeRead', method: 'post', url: messageApiUrls.getAcknowledgeReadUrl(4) },
  { contract: messageApi, operationId: 'health', method: 'get', url: messageApiUrls.getHealthUrl() },
  // MAIR-1154: messaging V2.
  { contract: messageApi, operationId: 'patchMessage', method: 'patch', url: messageApiUrls.getPatchMessageUrl(4, 41) },
  { contract: messageApi, operationId: 'deleteMessage', method: 'delete', url: messageApiUrls.getDeleteMessageUrl(4, 41) },
  { contract: messageApi, operationId: 'addReaction', method: 'post', url: messageApiUrls.getAddReactionUrl(4, 41) },
  { contract: messageApi, operationId: 'removeReaction', method: 'delete', url: messageApiUrls.getRemoveReactionUrl(4, 41, { emoji: '👍' }) },
  { contract: messageApi, operationId: 'addUsersToChat', method: 'post', url: messageApiUrls.getAddUsersToChatUrl(4) },
  { contract: messageApi, operationId: 'searchChat', method: 'get', url: messageApiUrls.getSearchChatUrl(4, { q: 'permis', type: 'messages' }) },
  { contract: messageApi, operationId: 'getMentionGroups', method: 'get', url: messageApiUrls.getGetMentionGroupsUrl(4, { q: 'urba' }) },
  { contract: coreApi, operationId: 'listDirectoryUsers', method: 'get', url: coreApiUrls.getListDirectoryUsersUrl({ ids: '7,8' }) },
  { contract: coreApi, operationId: 'health', method: 'get', url: coreApiUrls.getHealthUrl() },
  { contract: coreApi, operationId: 'getMe', method: 'get', url: coreApiUrls.getGetMeUrl() },
  { contract: projectApi, operationId: 'getProjects', method: 'get', url: projectApiUrls.getGetProjectsUrl({ limit: 50 }) },
  { contract: projectApi, operationId: 'getProjectTasks', method: 'get', url: projectApiUrls.getGetProjectTasksUrl(1, { limit: 500 }) },
  { contract: calendarApi, operationId: 'getCalendar', method: 'get', url: calendarApiUrls.getGetCalendarUrl({ start: '2026-01-01T00:00:00Z', end: '2026-12-31T00:00:00Z' }) },
  // The titles of the links of a message.
  { contract: projectApi, operationId: 'getProject', method: 'get', url: projectApiUrls.getGetProjectUrl(12, { limit: 1 }) },
  { contract: projectApi, operationId: 'getTask', method: 'get', url: projectApiUrls.getGetTaskUrl(12, 6) },
  { contract: calendarApi, operationId: 'getEvent', method: 'get', url: calendarApiUrls.getGetEventUrl(5) },
] as const;

function responseSchema(contract: OpenApiContract, method: string, url: string, status: number): JsonSchema {
  const match = contract.match(method, pathname(url));
  if (!match) throw new Error(`${method} ${url} absent de ${contract.title}`);
  const { schema } = contract.responseSchema(match, status);
  if (!schema) throw new Error(`Pas de schéma JSON pour ${status} ${method} ${url}`);
  return schema;
}

describe('upstream contracts from the installed @mairie360 OpenAPI packages', () => {
  test.each(PACKAGES)('%s is the version pinned in package.json', (name) => {
    const { dependencies, devDependencies } = JSON.parse(readFileSync(path.join(__dirname, '..', 'package.json'), 'utf8')) as {
      dependencies: Record<string, string>; devDependencies: Record<string, string>;
    };
    expect(resolveOrvalPackage(name).version).toBe(dependencies[name] ?? devDependencies[name]);
  });

  test.each(CONSUMED)('$contract.title routes $method $url to $operationId', ({ contract, operationId, method, url }) => {
    const parsed = new URL(url, 'http://upstream');
    const { match, errors } = contract.validateRequest(method, parsed);
    expect(errors).toEqual([]);
    expect((match?.operation as { operationId?: string } | undefined)?.operationId).toBe(operationId);
  });

  test('MAIR-525: the BFF depends on no other BFF contract', () => {
    const { dependencies, devDependencies } = JSON.parse(readFileSync(path.join(__dirname, '..', 'package.json'), 'utf8')) as {
      dependencies: Record<string, string>; devDependencies: Record<string, string>;
    };
    expect(Object.keys({ ...dependencies, ...devDependencies }).filter((name) => name.startsWith('@mairie360/bff-'))).toEqual([]);
  });

  test('keeps request bodies, path parameters and response models of the Message API operations', () => {
    const post = messageApi.match('POST', messageApiUrls.getPostMessageUrl(4))!;
    expect(post.operation.parameters).toEqual([{ name: 'chatId', in: 'path', required: true, schema: { type: 'number' } }]);
    expect(messageApi.requestBodySchema(post)).toEqual({ required: true, schema: { $ref: '#/components/schemas/PostMessageView' } });
    expect(messageApi.schema('CreateChatView')).toMatchObject({ required: ['members', 'name'] });
    // MAIR-524: `last_activity_at`, the cursor of the incremental reads, which the BFF does not use.
    expect(messageApi.schema('ChatView')).toMatchObject({ required: ['contact_id', 'id', 'kind', 'last_activity_at', 'member_count', 'name', 'unread_count'] });
    // MAIR-507: the chat page carries the chat itself, the members carry their names.
    expect(messageApi.schema('GetChatResultView')).toMatchObject({ required: expect.arrayContaining(['chat', 'messages']) });
    expect(messageApi.schema('User')).toMatchObject({ required: ['first_name', 'id', 'is_admin', 'last_name'] });
    // MAIR-1155: tags, reactions and system notes of a message, the tags of a post.
    expect(messageApi.schema('MessageView')).toMatchObject({
      required: expect.arrayContaining(['kind', 'system_event', 'mentions', 'mentions_everyone', 'group_mentions', 'links', 'reactions']),
    });
    expect(messageApi.schema('PostMessageView')).toMatchObject({
      properties: { citation: expect.anything(), mentions: expect.anything(), mentions_everyone: expect.anything(), group_mentions: expect.anything(), links: expect.anything() },
    });
    expect(messageApi.schema('GetChatsParams')).toMatchObject({ properties: { limit: expect.anything(), offset: expect.anything(), search: expect.anything() } });
    expect(messageApi.responseSchema(messageApi.match('DELETE', messageApiUrls.getRemoveUserFromChatUrl(4, 7))!, 200)).toEqual({ documented: true, schema: undefined });
    // Les erreurs ne sont pas typées par orval : aucun statut hors 2XX n'est documenté.
    expect(messageApi.responseSchema(messageApi.match('GET', messageApiUrls.getGetChatUrl(4))!, 404).documented).toBe(false);
  });
});

describe('upstream fixtures conform to the upstream contracts', () => {
  test.each([
    ['Message API getChats 200', messageApi, 'get', messageApiUrls.getGetChatsUrl(), chatsResult([chatView(4, 'Équipe communication', 2), directChatView(5, 8, 'Sophie Leroy')])],
    ['Message API createChat 200', messageApi, 'post', messageApiUrls.getCreateChatUrl(), createChatResult(12)],
    ['Message API openDirectChat 200', messageApi, 'post', messageApiUrls.getOpenDirectChatUrl(), { id: 21, created: true }],
    [
      'Message API getChat 200', messageApi, 'get', messageApiUrls.getGetChatUrl(4),
      chatResult(chatView(4, 'Équipe communication'), [messageView(41, 7), messageView(42, 8, { citation: 41, quoted: { id: 41, sender_id: 7, excerpt: 'Message 41', deleted: false } }), messageView(43, 8, { citation: 40, quoted: { id: 40, deleted: true } })]),
    ],
    ['Message API postMessage 200', messageApi, 'post', messageApiUrls.getPostMessageUrl(4), postMessageResult(31)],
    ['Message API getChatUsers 200', messageApi, 'get', messageApiUrls.getGetChatUsersUrl(4), chatUsers([7, 8], false, { 7: ['Agent', 'Test'], 8: ['Sophie', 'Leroy'] })],
    [
      'Message API getChat 200 with V2 messages', messageApi, 'get', messageApiUrls.getGetChatUrl(4),
      chatResult(chatView(4), [
        messageView(43, 7, { mentions: [8], mentions_everyone: true, group_mentions: [3], links: [{ kind: 'project', id: 12 }], reactions: [{ emoji: '👍', count: 1, user_ids: [8] }] }),
        systemNoteView(44, 7, 'members_added', [9]),
      ]),
    ],
    ['Message API patchMessage 200', messageApi, 'patch', messageApiUrls.getPatchMessageUrl(4, 41), messageView(41, 7, { edited_at: '2026-09-15T09:05:00Z' })],
    ['Message API addReaction 200', messageApi, 'post', messageApiUrls.getAddReactionUrl(4, 41), { reactions: [{ emoji: '👍', count: 2, user_ids: [7, 8] }] }],
    ['Message API addUsersToChat 200', messageApi, 'post', messageApiUrls.getAddUsersToChatUrl(4), { added: [9], chat_id: 4, system_message: systemNoteView(45, 7, 'members_added', [9]) }],
    ['Message API searchChat 200', messageApi, 'get', messageApiUrls.getSearchChatUrl(4, { q: 'x' }), { type: 'messages', items: [{ id: 41, sender_id: 7, created_at: '2026-09-15T09:00:00Z', content: 'x' }], has_more: false, total: 1 }],
    ['Message API getMentionGroups 200', messageApi, 'get', messageApiUrls.getGetMentionGroupsUrl(4), { groups: [{ id: 3, name: 'Urbanisme' }] }],
    ['Message API acknowledgeRead 200', messageApi, 'post', messageApiUrls.getAcknowledgeReadUrl(4), acknowledgeReadResult(2)],
    ['Core API listDirectoryUsers 200', coreApi, 'get', coreApiUrls.getListDirectoryUsersUrl(), directoryUsers([users.agent, users.thomas])],
    ['Core API getMe 200', coreApi, 'get', coreApiUrls.getGetMeUrl(), { first_name: 'Agent', last_name: 'Test', email: 'agent@mairie.test', status: 'active', groups: [], role: 'User', roles: ['User'], modules: ['dashboard', 'messages'], has_photo: false }],
    ['Project API getProjects 200', projectApi, 'get', projectApiUrls.getGetProjectsUrl(), projectsResult([projectListItem(1), projectListItem(2, { tasks_total: 0 })])],
    ['Project API getProjectTasks 200', projectApi, 'get', projectApiUrls.getGetProjectTasksUrl(1), tasksResult([taskView(1), taskView(2, { assigned_to: 7 })])],
    ['Calendar API getCalendar 200', calendarApi, 'get', calendarApiUrls.getGetCalendarUrl({ start: '', end: '' }), calendarResult([eventView(1), eventView(2, { is_member: false })])],
    ['Project API getProject 200', projectApi, 'get', projectApiUrls.getGetProjectUrl(12), projectResult(12, 'Médiathèque')],
    ['Project API getTask 200', projectApi, 'get', projectApiUrls.getGetTaskUrl(12, 6), taskView(6)],
    ['Calendar API getEvent 200', calendarApi, 'get', calendarApiUrls.getGetEventUrl(5), eventResult(5)],
  ] as const)('%s', (_name, contract, method, url, body) => {
    expect(contract.validate(responseSchema(contract, method, url, 200), body)).toEqual([]);
  });
});

describe('contract validator', () => {
  test('reports missing required properties, wrong types and minimum on Message API models', () => {
    const invalid = { messages: [{ ...messageView(41, 7), sender_id: -1, content: 42 }] } as { messages: Array<Record<string, unknown>> };
    delete invalid.messages[0].created_at;
    expect(messageApi.validate(responseSchema(messageApi, 'get', messageApiUrls.getGetChatUrl(4), 200), invalid)).toEqual(expect.arrayContaining([
      expect.stringContaining('$.messages[0].created_at: propriété requise manquante'),
      expect.stringContaining('$.messages[0].sender_id: -1 < minimum 0'),
      expect.stringContaining('$.messages[0].content: type string attendu'),
    ]));
  });

  test('matches trailing-slash templates and validates path, query and body inputs', () => {
    expect(messageApi.match('GET', messageApiUrls.getGetChatUsersUrl(4))).toMatchObject({ template: '/api/v1/{chatId}/users/', pathParams: { chatId: '4' } });
    expect(messageApi.validateRequest('GET', new URL('http://api/api/v1/conversation-4/')).errors)
      .toEqual([expect.stringContaining('path.chatId: type number attendu')]);
    expect(projectApi.validateRequest('GET', new URL('http://api/api/v1/projects/?limit=beaucoup')).errors)
      .toEqual([expect.stringContaining('query.limit')]);
    const match = messageApi.match('POST', messageApiUrls.getCreateChatUrl())!;
    expect(messageApi.validate(messageApi.requestBodySchema(match).schema!, { name: 'Sans membres', members: ['user-8'] }))
      .toEqual([expect.stringContaining('$.members[0]: type number attendu')]);
  });
});
