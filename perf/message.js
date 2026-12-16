import http from 'k6/http';
import ws from 'k6/ws';
import exec from 'k6/execution';
import { check } from 'k6';
import { Counter, Trend } from 'k6/metrics';
import { jwtOf } from '/perf/tokens.js';

// ---------------------------------------------------------------------------
// Messaging module of the k6 load test: one handler per operation of the conversations, the groups, the contacts, the
// attachments and GET /ws, composed by /load-test.js (which owns the coverage gate, the scenarios and the thresholds),
// plus the `websocket` scenario (one socket per VU while the seeded user posts) and the conversations rush.
//
// The writes run as user 2 (the default caller of `crud`); the GET handlers read the volume seeded by init-perf.sql
// as seeded agents.
// ---------------------------------------------------------------------------

// The coverage of /load-test.js, given once at init: the handlers build their URLs with it.
let coverage;
export function bind(sharedCoverage) {
  coverage = sharedCoverage;
}

// The tokens of the seeded callers come from /perf/tokens.js (one shared copy for the whole run).
const AGENTS = { first: 400001, count: 2000 };

// Sockets of the `websocket` scenario per load profile (K6_PROFILE, like /load-test.js).
const WS_VUS_BY_PROFILE = { ci: 20, stress: 200 };
// Fixtures seeded by init-test.sql.
const FIXTURE_CONVERSATION = 'conversation-101';
const FIXTURE_MESSAGE = 'message-1001';
const CONTACT_ID = 'user-6';

// `websocket` scenario. Sockets held at once: one per VU.
export const WS_VUS = WS_VUS_BY_PROFILE[__ENV.K6_PROFILE || 'ci'];
// How long a VU keeps its socket open, and how often the seeded user posts in its group meanwhile.
const WS_SESSION_MS = 20000;
const WS_POST_EVERY_MS = 2000;
// A frame still missing this long after the last post counts as lost.
const WS_DRAIN_MS = 2000;
// p(95) budget from the start of the POST to the NEW_MSG frame (the epic asks for under a second).
const WS_DELIVERY_BUDGET_MS = 1000;
// p(95) budget of the handshake, the BFF's session check and the upstream handshake included.
const WS_CONNECT_BUDGET_MS = 500;
// The listener of VU n (exec.vu.idInTest, unique in the run) is agent WS_AGENTS.first + n.
const WS_AGENTS = { first: 401001 };
const wsFrameDelivery = new Trend('ws_frame_delivery', true);
const wsFramesLost = new Counter('ws_frames_lost');

// State of the current iteration (module scope is per VU in k6).
let state = {};

const agentTokens = {};
/** A random seeded agent: its id, `Authorization` header and the group chat it is sure to be in. */
function randomAgent() {
  const rank = Math.floor(Math.random() * AGENTS.count);
  const id = AGENTS.first + rank;
  if (!agentTokens[id]) agentTokens[id] = { Authorization: `Bearer ${jwtOf(id)}` };
  return { id, rank, headers: agentTokens[id], chat: `conversation-${100000 + rank}` };
}

function body(response) {
  try {
    return response.json();
  } catch (_) {
    return {};
  }
}

const isAgent = (user, agent) => (user || {}).id === `user-${agent.id}`;

function unique(prefix) {
  return `${prefix} ${__VU}-${__ITER}-${Date.now()}`;
}

function need(value, what) {
  if (value === undefined || value === null) {
    throw new Error(`${what} is missing, an earlier handler of this iteration failed`);
  }
  return value;
}

function json(response) {
  try {
    return response.json();
  } catch (_) {
    return null;
  }
}

function conversationIdOf(response) {
  const body = json(response) || {};
  return body.conversation ? body.conversation.id : undefined;
}

/** A second seeded member a group can be extended with (init-test.sql). */
const SECOND_MEMBER_ID = 'user-10';

/**
 * A group of the caller and the contact with one message of the caller (MAIR-1154 write handlers): the group is kept
 * for cleanup() unless the handler deletes it itself (`keep: false`).
 */
function groupWithMessage(data, keep = true) {
  const headers = Object.assign({ 'Content-Type': 'application/json' }, data.user);
  const created = http.post(coverage.url('POST /groups'), JSON.stringify(groupBody(unique('k6 v2 group'))), { headers, tags: { op: 'POST /groups' } });
  check(created, { 'create group 201': (r) => r.status === 201 });
  const conversationId = need(conversationIdOf(created), 'V2 group');
  if (keep) state.groups = (state.groups || []).concat(conversationId);
  const sent = http.post(coverage.url('POST /conversations/{conversationId}/messages', { conversationId }), JSON.stringify({ content: 'k6 v2 message' }), {
    headers, tags: { op: 'POST /conversations/{conversationId}/messages' },
  });
  check(sent, { 'send message 201': (r) => r.status === 201 });
  return { conversationId, messageId: need((json(sent) || { message: {} }).message.id, 'V2 message') };
}

function groupBody(name) {
  return { name, description: 'k6 group', memberIds: [CONTACT_ID] };
}

// GET /ws without Upgrade answers 400 by design (MAIR-658): created here, in the init context.
const NOT_A_HANDSHAKE_IS_EXPECTED = http.expectedStatuses(400);
// The download of a file never sent answers 404 by design (the stack's storage receives nothing from k6).
const PENDING_FILE_IS_UNKNOWN = http.expectedStatuses(404);

export const handlers = {
  // --- Reads ---
  // BFF Project / BFF Calendar are not part of the stack: the route degrades per source and
  // still answers 200.
  'GET /business-references': ({ request }) =>
    check(request(), { 'business-references 200': (r) => r.status === 200 }),
  'GET /messaging/bootstrap': ({ request }) => {
    const agent = randomAgent();
    check(request({ headers: agent.headers }), {
      'bootstrap 200': (r) => r.status === 200,
      'bootstrap is the agent with its chats': (r) =>
        r.status === 200 && isAgent(body(r).currentUser, agent) && (body(r).conversations || []).length > 0,
    });
  },
  'GET /contacts': ({ request }) => {
    const agent = randomAgent();
    check(request({ query: { limit: 20 }, headers: agent.headers }), {
      'contacts 200': (r) => r.status === 200,
    });
  },
  // A page of 20 (the 16 chats of the agent), a page of 5 that must hand over a cursor, or a search by the full name
  // of a member the agent shares chat `100000 + rank` with (MAIR-507): all served by ONE Message API call.
  'GET /conversations': ({ request }) => {
    const agent = randomAgent();
    const kind = Math.floor(Math.random() * 3);
    if (kind === 0) {
      const coMember = AGENTS.first + ((agent.rank + 250) % AGENTS.count);
      check(request({ query: { search: `Agent Perf ${coMember}` }, headers: agent.headers }), {
        'search conversations 200': (r) => r.status === 200,
        'search conversations finds the chat shared with the member': (r) =>
          r.status === 200 && (body(r).conversations || []).some((conversation) => conversation.id === agent.chat),
      });
    } else if (kind === 1) {
      check(request({ query: { limit: 5 }, headers: agent.headers }), {
        'conversations page 200': (r) => r.status === 200,
        'conversations page hands over the next cursor': (r) =>
          r.status === 200 && (body(r).conversations || []).length === 5 && body(r).nextCursor === '5',
      });
    } else {
      checkConversations(request({ query: { limit: 20 }, headers: agent.headers }), 'conversations');
    }
  },
  // Opens one of the agent's group chats: its 8 members with their names and the 25 seeded messages (MAIR-507).
  'GET /conversations/{conversationId}': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { conversationId: agent.chat }, headers: agent.headers }), {
      'load conversation 200': (r) => r.status === 200,
      'load conversation carries the members and the messages': (r) => {
        if (r.status !== 200) return false;
        const loaded = body(r);
        return loaded.conversation.id === agent.chat
          && loaded.participants.length === 8
          && loaded.participants.every((participant) => participant.name.startsWith('Agent Perf '))
          && loaded.messages.length >= 25
          && loaded.messages.every((message) => message.authorName && message.authorId);
      },
    });
  },
  // MAIR-658: the WebSocket relay. k6/http cannot upgrade: the counted request is the plain GET, answered 400 by the BFF
  // without calling Message API. The real sockets are the `websocket` scenario.
  'GET /ws': ({ request }) => {
    const agent = randomAgent();
    check(request({ headers: agent.headers, params: { responseCallback: NOT_A_HANDSHAKE_IS_EXPECTED } }), {
      'ws plain GET 400': (r) => r.status === 400,
      'ws refusal is the error envelope': (r) => r.status === 400 && body(r).error.code === 'BAD_REQUEST',
    });
  },
  'GET /messaging/me': ({ request }) => {
    const agent = randomAgent();
    check(request({ headers: agent.headers }), {
      'me 200': (r) => r.status === 200,
      'me is the agent': (r) => r.status === 200 && isAgent(body(r).currentUser, agent),
    });
  },
  // The first page of one of the agent's group chats (the hot chat 100000 for agent 400001).
  'GET /conversations/{conversationId}/messages': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { conversationId: agent.chat }, query: { limit: 20 }, headers: agent.headers }), {
      'messages 200': (r) => r.status === 200,
      'messages read the agent chat': (r) => r.status === 200 && (body(r).messages || []).length === 20,
    });
  },

  // --- Writes ---
  // Signing writes a pending file the agent never sends (no inverse route).
  'POST /conversations/{conversationId}/attachments': ({ request }) => {
    const agent = randomAgent();
    check(request({
      path: { conversationId: agent.chat },
      body: { fileName: 'k6 compte rendu.pdf', contentType: 'application/pdf', sizeBytes: 2048 },
      headers: agent.headers,
    }), {
      'sign attachment 201': (r) => r.status === 201,
      'sign attachment gives a PUT': (r) => r.status === 201 && (body(r) || {}).method === 'PUT',
    });
  },
  // A file signed but never sent is nobody's download: 404, the answer the coverage counts.
  'GET /conversations/{conversationId}/attachments/{attachmentId}': ({ request }) => {
    const agent = randomAgent();
    const signed = http.post(
      coverage.url('POST /conversations/{conversationId}/attachments', { conversationId: agent.chat }),
      JSON.stringify({ fileName: 'k6.pdf', contentType: 'application/pdf', sizeBytes: 10 }),
      { headers: Object.assign({ 'Content-Type': 'application/json' }, agent.headers), tags: { op: 'fixture' } },
    );
    check(request({
      path: { conversationId: agent.chat, attachmentId: need((json(signed) || {}).id, 'signed attachment') },
      headers: agent.headers,
      params: { responseCallback: PENDING_FILE_IS_UNKNOWN },
    }), {
      'a pending attachment is unknown': (r) => r.status === 404,
    });
  },
  // Runs before POST /groups: creates the group it deletes.
  'DELETE /conversations/{conversationId}': ({ request, data }) => {
    const created = http.post(coverage.url('POST /groups'), JSON.stringify(groupBody(unique('k6 deleted group'))), {
      headers: Object.assign({ 'Content-Type': 'application/json' }, data.user),
      tags: { op: 'POST /groups' },
    });
    check(created, { 'create group 201': (r) => r.status === 201 });
    check(request({ path: { conversationId: need(conversationIdOf(created), 'disposable group') } }), {
      'delete conversation 200': (r) => r.status === 200,
    });
  },
  'POST /conversations/{conversationId}/read': ({ request }) =>
    check(request({
      path: { conversationId: FIXTURE_CONVERSATION },
      // Seeded message of conversation 101, of which user 2 is a member (init-test.sql).
      body: { readUntilMessageId: FIXTURE_MESSAGE },
    }), {
      'read 200': (r) => r.status === 200,
    }),
  'POST /groups': ({ request }) => {
    const res = request({ body: groupBody(unique('k6 group')) });
    check(res, { 'create group 201': (r) => r.status === 201 });
    state.groupId = conversationIdOf(res);
  },
  'POST /conversations/{conversationId}/messages': ({ request }) =>
    check(request({ path: { conversationId: need(state.groupId, 'created group') }, body: { content: 'k6 message', mentionIds: [CONTACT_ID] } }), {
      'send message 201': (r) => r.status === 201,
    }),
  // The BFF reuses the caller's direct conversation with the recipient, and cleanup() leaves it: every
  // crud VU writes to its own recipient (the last seeded agents), so a VU never sends to the
  // conversation another VU has just left.
  'POST /direct-messages': ({ request }) => {
    const recipientId = `user-${AGENTS.first + AGENTS.count - __VU}`;
    const res = request({ body: { recipientId, message: 'k6 direct message' } });
    check(res, { 'direct message 201': (r) => r.status === 201 });
    state.directId = conversationIdOf(res);
  },
  // --- Messaging V2 (MAIR-1154) ---
  // Reads: the members of one of the agent's group chats (8 members), a search of its messages, its @ suggestions.
  'GET /conversations/{conversationId}/members': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { conversationId: agent.chat }, headers: agent.headers }), {
      'members 200': (r) => r.status === 200,
      'members of the agent chat': (r) => r.status === 200 && (body(r).members || []).some((m) => m.id === `user-${agent.id}`),
    });
  },
  'GET /conversations/{conversationId}/search': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { conversationId: agent.chat }, query: { q: 'Perf message', limit: 10 }, headers: agent.headers }), {
      'search 200': (r) => r.status === 200,
      'search finds the seeded messages': (r) => r.status === 200 && (body(r).items || []).length === 10,
    });
  },
  'GET /conversations/{conversationId}/mention-suggestions': ({ request }) => {
    const agent = randomAgent();
    check(request({ path: { conversationId: agent.chat }, headers: agent.headers }), {
      'mention suggestions 200': (r) => r.status === 200,
      'mention suggestions list the other members': (r) => r.status === 200 && (body(r).people || []).length > 0
        && !(body(r).people || []).some((p) => p.id === `user-${agent.id}`),
    });
  },
  // Project API and Calendar API are not part of the stack: both sources are unavailable, the route still answers 200.
  'GET /link-suggestions': ({ request }) =>
    check(request({ query: { q: 'projet' } }), { 'link suggestions 200': (r) => r.status === 200 }),
  // Writes: each creates its own group (kept in state.groups, deleted by cleanup()) and message, whatever the order.
  'PATCH /conversations/{conversationId}/messages/{messageId}': ({ request, data }) => {
    const { conversationId, messageId } = groupWithMessage(data);
    check(request({ path: { conversationId, messageId }, body: { content: 'k6 edited message', mentionIds: [CONTACT_ID] } }), {
      'edit message 200': (r) => r.status === 200,
      'edited message': (r) => r.status === 200 && Boolean(body(r).message && body(r).message.editedAt),
    });
  },
  'DELETE /conversations/{conversationId}/messages/{messageId}': ({ request, data }) => {
    const { conversationId, messageId } = groupWithMessage(data);
    check(request({ path: { conversationId, messageId } }), {
      'delete message 200': (r) => r.status === 200 && body(r).message && body(r).message.deleted === true,
    });
  },
  'POST /conversations/{conversationId}/messages/{messageId}/reactions': ({ request, data }) => {
    const { conversationId, messageId } = groupWithMessage(data);
    check(request({ path: { conversationId, messageId }, body: { emoji: '👍' } }), {
      'react 200': (r) => r.status === 200 && (body(r).reactions || []).length === 1,
    });
  },
  'DELETE /conversations/{conversationId}/messages/{messageId}/reactions': ({ request, data }) => {
    const { conversationId, messageId } = groupWithMessage(data);
    const reacted = http.post(coverage.url('POST /conversations/{conversationId}/messages/{messageId}/reactions', { conversationId, messageId }),
      JSON.stringify({ emoji: '👍' }), {
        headers: Object.assign({ 'Content-Type': 'application/json' }, data.user),
        tags: { op: 'POST /conversations/{conversationId}/messages/{messageId}/reactions' },
      });
    check(reacted, { 'react 200': (r) => r.status === 200 });
    check(request({ path: { conversationId, messageId }, query: { emoji: '👍' } }), {
      'remove reaction 200': (r) => r.status === 200 && (body(r).reactions || []).length === 0,
    });
  },
  'POST /conversations/{conversationId}/members': ({ request, data }) => {
    const { conversationId } = groupWithMessage(data);
    check(request({ path: { conversationId }, body: { userIds: [SECOND_MEMBER_ID] } }), {
      'add member 200': (r) => r.status === 200 && Boolean(body(r).systemMessage),
    });
  },
  'DELETE /conversations/{conversationId}/members/{userId}': ({ request, data }) => {
    const { conversationId } = groupWithMessage(data);
    check(request({ path: { conversationId, userId: CONTACT_ID } }), {
      'remove member 200': (r) => r.status === 200 && Boolean(body(r).systemMessage),
    });
  },
  'POST /conversations/{conversationId}/leave': ({ request, data }) => {
    const { conversationId } = groupWithMessage(data, false);
    check(request({ path: { conversationId } }), { 'leave 204': (r) => r.status === 204 });
  },
};

/** A new `crud` iteration: forgets the resources of the previous one. */
export function reset() {
  state = {};
}

// Deletes the conversations kept by the handlers, so that the listings do not grow during the test.
export function cleanup(data) {
  for (const conversationId of [state.groupId, state.directId, ...(state.groups || [])]) {
    if (!conversationId) continue;
    http.del(coverage.url('DELETE /conversations/{conversationId}', { conversationId }), null, {
      headers: data.user,
      tags: { op: 'DELETE /conversations/{conversationId}' },
    });
  }
}

/** An agent's chat list: a full first page (every agent is in 16 group chats and some direct ones). */
function checkConversations(response, prefix) {
  return check(response, {
    [`${prefix} 200`]: (r) => r.status === 200,
    [`${prefix} lists the agent chats`]: (r) => r.status === 200 && (body(r).conversations || []).length >= 16,
  });
}

/** Thresholds of the `websocket` scenario: every post reached its socket, fast enough, and the handshakes stayed quick. */
export const thresholds = {
  ws_frame_delivery: [`p(95)<${WS_DELIVERY_BUDGET_MS}`],
  ws_frames_lost: ['count==0'],
  'ws_connecting{scenario:websocket}': [`p(95)<${WS_CONNECT_BUDGET_MS}`],
  'http_req_duration{op:ws_post}': ['p(95)<500'],
  'http_req_duration{op:conversations_rush}': ['p(95)<400'],
};

/**
 * A group of the seeded user and the VU's listener, one socket of GET /ws held WS_SESSION_MS by the
 * listener while the seeded user posts in the group, then both leave it (deleted with its last
 * member). A post is pending until its NEW_MSG frame arrives; one still pending WS_DRAIN_MS after the
 * last post is lost. Frames are handled once the POST returned (one event loop per VU), so the
 * delivery time is measured from the start of the POST. The listener is a member of seeded chats
 * too: only the frames of this group are checked.
 */
export function websocket(data) {
  const listener = { Authorization: `Bearer ${jwtOf(WS_AGENTS.first + exec.vu.idInTest)}` };
  const created = http.post(
    coverage.url('POST /groups'),
    JSON.stringify({ name: unique('k6 websocket'), description: 'k6 websocket', memberIds: [`user-${WS_AGENTS.first + exec.vu.idInTest}`] }),
    { headers: Object.assign({ 'Content-Type': 'application/json' }, data.user), tags: { op: 'fixture' } },
  );
  const conversationId = conversationIdOf(created);
  if (!check(created, { 'ws group created': (r) => r.status === 201 && Boolean(conversationId) })) return;
  const pending = {};
  let posts = 0;
  let closing = false;
  let closedByServer = false;
  let unexpected = 0;
  const res = ws.connect(
    coverage.url('GET /ws').replace(/^http/, 'ws'),
    { headers: listener, tags: { op: 'ws_session' } },
    (socket) => {
      socket.on('message', (raw) => {
        const frame = JSON.parse(raw);
        if (frame.conversationId !== conversationId) return;
        const startedAt = frame.type === 'NEW_MSG' ? pending[frame.messageId] : undefined;
        if (startedAt === undefined) {
          unexpected += 1;
          return;
        }
        wsFrameDelivery.add(Date.now() - startedAt);
        delete pending[frame.messageId];
      });
      socket.on('close', () => { closedByServer = !closing; });
      const openedAt = Date.now();
      socket.setInterval(() => {
        // The last WS_DRAIN_MS only wait for the frames of the posts already sent.
        if (Date.now() - openedAt >= WS_SESSION_MS) return;
        const startedAt = Date.now();
        const post = http.post(
          coverage.url('POST /conversations/{conversationId}/messages', { conversationId }),
          JSON.stringify({ content: `k6 websocket ${posts}` }),
          // A fresh connection per post: between two iterations the keep-alive connection idles past
          // Node's 5 s keepAliveTimeout, and reusing it as the server closes it resets the POST.
          { headers: Object.assign({ 'Content-Type': 'application/json', Connection: 'close' }, data.user), tags: { op: 'ws_post' } },
        );
        posts += 1;
        // An error envelope (502, 429…) has no `message`: the check below records it instead of throwing.
        const body = json(post);
        const id = body && body.message ? body.message.id : undefined;
        if (check(post, { 'ws post 201': (r) => r.status === 201 && Boolean(id) })) pending[id] = startedAt;
      }, WS_POST_EVERY_MS);
      socket.setTimeout(() => { closing = true; socket.close(); }, WS_SESSION_MS + WS_DRAIN_MS);
    },
  );
  for (const headers of [data.user, listener]) {
    http.del(coverage.url('DELETE /conversations/{conversationId}', { conversationId }), null, { headers, tags: { op: 'fixture' } });
  }
  const lost = Object.keys(pending).length;
  wsFramesLost.add(lost);
  check(res, {
    'ws upgraded': (r) => r && r.status === 101,
    'ws stays open': () => !closedByServer,
    'ws every post delivered': () => posts > 0 && lost === 0,
    'ws no unknown signal of the group': () => unexpected === 0,
  });
}

export function conversationsRush() {
  const agent = randomAgent();
  checkConversations(
    http.get(coverage.url('GET /conversations', {}, { limit: 20 }), { headers: agent.headers, tags: { op: 'conversations_rush' } }),
    'rush conversations',
  );
}

/** Scenarios this module adds to `reads` and `crud` when it is the one under test (K6_MODULE=message). */
export function scenarios(profile) {
  return {
    websocket: {
      executor: 'constant-vus',
      exec: 'websocket',
      startTime: '30s', // under the read load
      vus: WS_VUS,
      duration: '2m',
    },
    conversations_rush: {
      executor: 'constant-arrival-rate',
      exec: 'conversationsRush',
      startTime: '1m', // once the reads are at their peak
      rate: profile.rushRate,
      timeUnit: '1s',
      duration: '1m',
      preAllocatedVUs: 30,
      maxVUs: 200,
    },
  };
}
