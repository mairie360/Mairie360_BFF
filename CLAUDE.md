# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`bff-mairie360` is the single Backend-for-Frontend of the Mairie360 business front: the seven former BFFs (`BFF_user`,
`BFF_Project`, `BFF_Calendar`, `BFF_Message`, `BFF_Elearning`, `BFF_Dashboard`, `BFF_Settings`) are merged into it one
module at a time. All seven are merged: the user module (session context, account / role / group administration, global
search, upstream **Core API**) the project module (`/projects`, `/projects-page`, `/project-templates`,
`/project-groups`, upstream **Project API**), the calendar module (`/calendar`, upstream **Calendar API**) ,
the messaging module (`/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/messaging`, `/ws`...,
upstream **Message API**) , the e-learning module (`/elearning`, upstream **E-learning API**), the dashboard module (`/dashboard`, a read-only
aggregation over the business APIs) and the settings module (`/settings`, the agent's own profile, preferences and
security, upstream Core API). It is an HTTP service with no UI of its own, being ported from Express 5 + TypeScript to Rust (see below).

**It serves no sign-in route.** Every `/auth/*` route of `BFF_user` was dropped (login, second step, passkey sign-in,
enrolment, first password, forgot / reset password, refresh, logout): the Login front signs in on the auth service
directly. The app parses no cookie and sets none; `/auth/*` answers the JSON 404
(`tests/user.upstream-mocks.test.ts`, « the login routes are not served by the merged BFF »). Tests and stacks that
need a real session sign in **on Core API** (`{{coreUrl}}/api/v1/auth/login` in newman, `CORE_URL` in `load-test.js`,
`target: core` in `gdpr-marker.yaml`).

Comments, log lines, error messages and OpenAPI descriptions are written in English (the
rule of every mairie360 repository); translate the French text that is left when you touch it. Docs under `docs/` are bilingual (en/fr): update both.

## Rust port in progress

The BFF is being rewritten in Rust (actix-web, `mairie360_bffs_lib`) with exactly the same routes and contract, one
module per pull request. Until the last one, the sections below still describe the Express modules (their TypeScript
source is on `main`); `tests/contract_routes.rs` lists the modules not ported yet (`NOT_PORTED`).

- `contracts/openapi.json` is the **source** of the contract: it is served as is (`src/openapi.rs`, `/openapi.json`,
  `/swagger.json`, Swagger UI at `/docs`), printed by `cargo open_api` and published as
  `@mairie360/bff-mairie360-openapi`. It is not generated any more: a route change edits it by hand.
- `tests/contract_routes.rs`: every operation of the contract is routed (a request with a valid session never gets the
  `Route not found` 404). `tests/support/mod.rs` `assert_contract` validates an answer against its contract schema
  (JSON Schema 2020-12).
- `src/app.rs`: middlewares of the Express app (request log + `X-Request-Id`, Helmet headers, error envelope of the
  framework errors with 405 -> JSON 404, trailing slash ignored, `express.json()` body parsing in `src/body.rs`).
- `src/startup.rs`: refuses to start without the five `<SERVICE>_URL` or a valid `JWT_PUBLIC_KEY`; `PORT` (4000).

## Commands

```bash
cargo run                 # dev server (port 4000), needs the upstream URLs and JWT_PUBLIC_KEY
cargo test                # unit and upstream-mock tests (wiremock)
cargo test --test app     # one test file
cargo lint_check          # rustfmt check
cargo clippy -- -D warnings
cargo cov_test            # tests + 60 % line coverage gate (CI `cargo cov`)
cargo open_api            # prints the served contract

./integration_test.sh       # docker-compose-integration.yml: real APIs + newman replaying tests/postman/ (MAIR-262)
```

CI: `cicd.yml` calls the `APIs_cicd.yml` workflow of `mairie360/CICD` (same pipeline as the Rust APIs).
`mairie360_bffs_lib` is a git dependency on its pull request branch until the crate is published.

## Architecture

### OpenAPI is generated from the running code — keep it in sync

`src/openapi-registry.ts` exports a single `zod-to-openapi` `registry`. Every route module
(`src/routes/*.ts`) calls `registry.registerPath(...)` and registers its Zod schemas as a
side effect of being imported. `src/openapi.ts` imports all route modules and builds
`openApiDocument` from the registry.

That one document backs **all** of: the `/docs` Swagger UI, `/openapi.json` + `/swagger.json`,
the committed `contracts/openapi.json`, and the generated `contracts/bff.d.ts` types
(via `openapi-typescript`, pinned to `7.10.1` in `scripts/contracts.mjs`).

**After any change to routes, request/response schemas, or status codes, run
`npm run contracts:generate` and commit the results**, or `contracts:check` fails CI.
`CONTRACT.md` also mentions `npm run contracts:sync` for downstream web services — that
script currently has no wired source directory (`source = null` in `scripts/contracts.mjs`).

### One data path: Core API

`src/clients/coreClient.ts` wraps the generated client from `@mairie360/mairie360-api-openapi` on an axios
instance without base URL: every call passes `baseURL: baseUrl('CORE_API')` (`@mairie360/bffs-lib`,
`CORE_API_URL` + optional `CORE_API_PORT`, read per call, no `localhost` default, 503 when missing). It re-exports grouped sub-clients (
`coreAdminUsersClient`, `coreGroupsClient`, `coreSessionsClient`, `coreUsersClient`, ...) that the routes
consume. There is **no fallback bearer**: routes forward only the caller's session. There is no public
self-registration: accounts are created by administrators through `/admin/users`.

### Project module

`src/routes/Project/*` (one router per operation family, mounted in `src/app.ts` behind `noStore`, `requireSession` and
`projectUserContextMiddleware` of `src/auth/project-user.ts`), `src/services/projectData.ts` (`projectCall`: 401, 503
without `PROJECT_API_URL`, declared 4xx relayed, else 502) and `src/clients/projectClient.ts`
(`@mairie360/mairie360-api-openapi`). Its schemas are in `src/project-registry.ts`, registered on the single registry of
`src/openapi-registry.ts` (which it re-exports: the project routes import everything from `project-registry`).
`PROJECT_API_URL` is required at startup (`UPSTREAM_SERVICES` in `src/index.ts`) and probed by `/check_apis`.

**No BFF calls another BFF**: `GET /admin/projects-without-group` (groups tab of the administration) calls
`listProjectsWithoutGroup` in process, the read behind `GET /project-groups/projects-without-group`, after its own
Admin / Maire check. `tests/mair-683-projects-without-group.test.ts` mocks Project API and checks that no
`@mairie360/bff-*-openapi` package is installed.

Tests: `tests/projects.upstream-mocks.test.ts`, `tests/project.upstream-contracts.test.ts`, `tests/support/project-fixtures.ts`;
`tests/support/env.ts` (jest `setupFiles`) sets Core's test public key for every suite. k6: `perf/project.js` (handlers,
`prepare` / `cleanup` of the working project, `pageRush`), composed by `load-test.js`; `init-perf.sql` and
`performance_test.sh` hold both modules' volumes and tokens (agents `100001`-`102000`, Responsables `103001`-`103100`).
In `init-test.sql` user 3 is the mayor and user 4 the bystander of the project journeys (`bystander_user_id`).

### Calendar module

`src/routes/calendar/*` behind `src/routes/calendar-routes.ts` (mounted at `/calendar`, `noStore` + session check in
the router), `src/clients/calendarClient.ts` (`@mairie360/mairie360-api-openapi`), `src/clients/coreDirectory.ts`
(members resolved through Core's directory) and `src/services/calendar*.ts` (access policy, time zone). Schemas in
`src/calendar-registry.ts`, on the single registry. `CALENDAR_API_URL` is required at startup and probed by
`/check_apis`. Tests: `tests/calendar*.test.ts`, `tests/mair-537-calendar-access-policy.test.ts`,
`tests/mair-1203-directory-id-batches.test.ts`, `tests/support/calendar-fixtures.ts`. k6: `perf/calendar.js` (agents
`300001`-`302000`, `eventsRush`). In `init-test.sql` user 5 is the Responsable of the calendar journeys
(`responsable_user_id`, `jwt_responsable`), in group 20 with the agent; the agent owns group 3 so that it shares a
group with no administrator.

### Messaging module

`src/routes/Messages/*` behind `src/routes/Messages/index.ts`, mounted **last, at the root** in `src/app.ts` (its
paths have no common prefix; `SESSION_BOUND_PATHS` puts them behind `noStore` + `requireSession`),
`src/clients/messageClient.ts` (`@mairie360/mairie360-api-openapi`), `src/clients/messageCoreClient.ts` (Core directory
and roles, the former `coreClient.ts` of `BFF_Message`), `src/clients/businessApiClients.ts` (Project and Calendar API
for the business references). Schemas in `src/message-registry.ts`. `MESSAGE_API_URL` is required at startup and probed
by `/check_apis`.

- **`GET /messaging/me`** is the messaging profile, formerly `GET /me` of `BFF_Message`: `GET /me` stays the session
  route of the user module (`tests/mair-1234-route-collisions.test.ts`).
- **`GET /ws`**: `serve()` of `src/index.ts` calls `attachRealtime(server)` (handshakes relayed to Message API,
  sockets closed with `1001` when the server drains); `MESSAGE_WS_MAX_MS` bounds the life of a socket.
- `GET /business-references` and `/link-suggestions` have a per-caller limiter
  (`BUSINESS_REFERENCES_RATE_LIMIT_{MAX,WINDOW_MS}`, off with `RATE_LIMIT_ENABLED=false`, as the perf stack sets it).
- Tests: `tests/messages.upstream-mocks.test.ts`, `tests/message*.test.ts`, `tests/mair-658-websocket.test.ts`,
  `tests/mair-661-websocket-stacks.test.ts`, `tests/mair-662-sse-removed.test.ts`, `tests/rate-limit-and-fanout.test.ts`,
  `tests/support/upstream-fixtures.ts`; `tests/websocket/journey.mjs` (service `ws-journey`, run by
  `integration_test.sh` after newman). k6: `perf/message.js` (agents `400001`-`402000`, `websocket` scenario,
  `conversationsRush`). In `init-test.sql` user 6 is the contact of the messaging journeys (`jwt_third`).

### E-learning module

`src/routes/Elearning/*`, mounted under `/elearning/*` in `src/app.ts` behind `noStore` + `requireSession`,
`src/clients/elearningClient.ts` (`@mairie360/mairie360-api-openapi`, `openapi-fetch`), `src/clients/elearningCoreClient.ts`
(the former `coreClient.ts` of `BFF_Elearning`) and `src/clients/elearningUpstream.ts` (`UPSTREAM_TIMEOUT_MS`). Schemas
in `src/elearning-registry.ts`. `ELEARNING_API_URL` is required at startup and probed by `/check_apis`. The profile is
read-only: `PATCH /elearning/profile` answers 404 (checked by newman, outside the contract). Tests:
`tests/elearning*.test.ts`, `tests/mair-1150-elearning-v2-helpers.test.ts`, `tests/app-settings.test.ts`,
`tests/support/user-fixtures.ts`. k6: `perf/elearning.js` (learners `200001`-`202000`, `catalogRush`). The stacks give
E-learning API placeholder S3 settings: presigning the course files is a local computation.

### Dashboard module

`src/routes/dashboard.ts` (mounted at `/dashboard` behind `noStore` + `requireSession`), `src/occurrences.ts` (events
of the month) and `src/clients/dashboardUpstreams.ts` (the five generated API clients on one axios instance). Schemas in
`src/dashboard-registry.ts`. It adds no upstream; `MAIRIE_NAME` (optional) is the `communeName` of the bootstrap. Its
tests no longer compare the answer with a published `@mairie360/bff-dashboard-openapi`: no BFF contract is installed.
Tests: `tests/dashboard*.test.ts`, `tests/occurrences.test.ts`, `tests/support/dashboard-fixtures.ts`. k6:
`perf/dashboard.js` (`bootstrapRush`, as the agents of the project volume).

### Settings module

`src/routes/settings.ts` (mounted at `/settings` behind `noStore`; the router checks the session itself) and
`src/clients/settingsCoreClient.ts` (the former `coreClient.ts` of `BFF_Settings`). Schemas in
`src/settings-registry.ts`. It adds no upstream. It holds the security routes of the signed-in agent that the Settings
screen uses (second factor, passkeys, sessions, password), which is why they stay in this BFF while every `/auth/*`
route left. Tests: `tests/settings*.test.ts`, `tests/mair-1231-profile-details.upstream-mocks.test.ts`,
`tests/support/settings-core-fixtures.ts`; the shared `tests/support/contract-mock-server.ts` and `openapi-contract.ts`
are the versions of `BFF_Settings` (binary bodies, for the profile photo). In newman its second-factor journey uses its
own `settings_tf_*` variables and account. k6: `perf/settings.js` (reads as the first 9 990 agents of the user volume,
writes as the last ten, whose password `init-perf.sql` sets).

### Adding a module

Same steps for each former BFF: routes under `src/routes/<Module>/`, its schemas in `src/<module>-registry.ts`
importing the single registry, its upstream in `UPSTREAM_SERVICES` (`src/index.ts`), `src/routes/check_apis.ts` and the
list of `tests/support/env.ts`; its jest suites (same-named ones prefixed with the module), its newman folders appended
to `tests/postman/collection.json` (same-named ones prefixed), its seed rows in `init-test.sql` / `init-perf.sql` with
new user ids when they collide, its API in every `docker-compose*.yml`, its k6 handlers in `perf/<module>.js`.
`tests/check-apis.test.ts` covers the probe of every upstream: the module suites do not test `/check_apis`.

`GET /search` (`src/routes/search.ts`, the global search of the shared header) is
`globalSearchHandler` of `@mairie360/bffs-lib` (>= 3.1.0): it queries `GET /api/v1/search` of Core, Project, Calendar,
Message and E-learning API in parallel with the caller's session (`CORE_API_URL`, `PROJECT_API_URL`, `CALENDAR_API_URL`,
`MESSAGE_API_URL`, `ELEARNING_API_URL`, read per call, optional at startup) and lists a module whose API fails or is not
configured in `unavailable`. The test stacks configure the five business APIs for it (newman expects no module unavailable);
`tests/mair-1230-global-search.upstream-mocks.test.ts` mocks the five APIs from their installed `*-api-openapi` packages
(devDependencies).

The administration V2 (MAIR-584, MAIR-904): `GET /admin/users` relays `account_status`, `role_id` and `sort` to Core and its rows
carry `account_status`, `active_sessions`, `last_login_at` and `two_factor`; `GET /admin/users/{userId}/sessions` reads the sessions of
Core's user record, `DELETE /admin/users/{userId}/sessions[/{sessionId}]` and `POST /admin/users/{userId}/suspend|reactivate` relay
Core's admin routes (newman folder « Administration: sessions and suspension of a user »). MAIR-916 / MAIR-923: the role writes take `modules`
(relayed by `GET /admin/roles`, and the session's `modules` by `/me`), `/admin/services` (CRUD) and `PUT /admin/users/{userId}/service` relay
Core's services, the admin rows carry `service`, groups take a `color` of the charter palette and answer `project_count` (newman folder
« Administration: services, role modules and group colours »).

Stolen sessions (MAIR-773): `POST /user/me/sessions/report` (the fronts' proxies, with the session they checked), `GET
/user/me/security-alert` (204 when none) and `POST /user/me/security-alert/{alertId}/acknowledge` (Login screen « Activité
inhabituelle ») relay Core's report, pending alert and acknowledgement; `GET /admin/security-alerts` and `GET
/admin/users/{userId}/connection-logs` its administration reads (`coreSecurityAlertsClient`). Newman folder « Stolen session
alerts (MAIR-773) ».

The BFF has **no database or Redis access**: the admin user list/search + pagination comes from
`GET /api/v1/admin/users/`, group updates from `PATCH /api/v1/groups/{groupId}/`,
group membership from `/api/v1/groups/{groupId}/users/` (+ the admin listing filtered by `group_id` for
the member details). The admin role of the
caller is read from `GET /api/v1/user/me/` before every `/admin` route.
Core ≥ 2.0.0 paginates the groups, group members and session history (`limit` 1-500, 100 by default;
`offset`). `GET /admin/groups` and `/admin/sessions/history` forward the `limit` / `offset` the front
sends (`CorePageQuery`, Core's bounds, 400 outside them); the BFF's own reads (`/me` groups, membership checks)
use `CORE_LARGEST_PAGE` (500) of `coreClient.ts`.

The generated packages ship `.ts` sources: `tsx` (dev), ts-jest (tests) and esbuild (`npm run build`:
`tsc --noEmit`, then `scripts/build.mjs` bundles `dist/index.js` inlining those packages) load them, so the
production image runs `node dist/index.js` and nothing registers `ts-node` at runtime (MAIR-431).

`src/index.ts` starts with `import 'dotenv/config'` and, only when run as the entry point
(`require.main === module`), calls `assertStartupConfiguration()`: `assertConfigured(['CORE_API'])` + a
session key check (`sessionKeysFromEnv()` of the lib: `JWT_PUBLIC_KEY` only, bffs-lib >= 3 ignores `JWT_SECRET`;
an invalid PEM refuses too), so a misconfigured instance refuses to start. Tests import the app without it.

### App and entry point (MAIR-430)

Same split as the BFF template: `src/app.ts` builds and exports the Express app (`trust proxy` from
`TRUST_PROXY`, lib `securityHeaders` + `apiOnlyHeaders()`, JSON parsing, `/docs`, the routers,
`notFoundHandler` + `errorHandler()`); `src/index.ts` (the build entry) loads `.env`, runs the startup check
and listens on `PORT` (default 4000) only under `require.main === module`. Tests import `src/app.ts`.

### Routing (`src/app.ts`)

Routers: `/health`, `/check_apis`, `/user`, `/session`, `/admin`, `/search`. `/check_apis` is the lib
`checkApis({ core_api })` probing Core's generated `health` operation (`withoutSession('CORE_API', 5_000)`),
answer `CheckApisResponse` (`{ status: 'OK' | 'Error', core_api: 'Connected' | 'Unreachable' }`, 200 / 502). The
`session` router is **mounted twice** — at `/session` and at `/` — so both `/session/me`
and the legacy `/me` resolve.

### Auth model

- **Second factor and passkeys**: `GET` / `PUT /admin/two-factor-policy` (`requireAdmin`) relay the instance policy,
  `DELETE /admin/users/{id}/2fa` the administrator reset. A signed-in agent creates and renames a passkey through
  `POST /user/me/passkeys/options`, `POST /user/me/passkeys { label, credential }` (`201` with `provider`) and
  `PATCH /user/me/passkeys/{passkeyId} { label }`; `src/routes/passkey_errors.ts` keeps Core's 503 (no WebAuthn relying
  party). `tests/e2e/passkey-journey.mjs` (service `passkey-journey` of the integration compose, profile `journey`, run
  by `integration_test.sh` once newman passed) creates a passkey through the BFF with a software authenticator, signs in
  with it on Core, then checks it is refused once deleted.
- **`/admin/*`**: `requireAdmin` in `src/routes/admin.ts` verifies the caller's JWT
  *locally* with the lib's `verifySessionToken` — EdDSA signature against Core's public key `JWT_PUBLIC_KEY` (MAIR-680:
  `kid`, `iss` `mairie360-core`, `aud` `mairie360`; HS256 always refused since bffs-lib 3), `exp`, `sub` — then reads the roles from Core
  `GET /api/v1/user/me/` and requires an administrator among `roles` (Core ≥ 2.0.0; `role` is only the first one), recognised with the lib's `isAdminRole` (`Admin`, `Administrateur`, `ROLE_ADMIN`, … a custom role never is). A missing session key answers 503 (declared on every admin route). It is a `router.use` guard on **every**
  admin route, before parameter validation: Core API v1.1.1 has its `AdminMiddleware`
  commented out, so Core-proxied admin routes must not rely on Core to check the role.
- **Everything else** (MAIR-429): the only accepted credential is the `Authorization: Bearer <jwt>`
  header, read with `authorization()` / `requireSession` / `bearerToken()` of `@mairie360/bffs-lib`
  (the fronts' proxy builds it from the `accessToken` cookie). `/me`, `/session/me` and `/user/*` go through
  `requireSession` (bffs-lib >= 1.2.0, MAIR-474): the token is verified like the admin one (EdDSA with
  `JWT_PUBLIC_KEY`, `exp`, positive `sub`), so a forged or expired token gets its 401 without any Core call; Core
  still checks revocation and archived accounts. The `accessToken` cookie, `x-session-token`
  and other schemes are ignored, also by `requireAdmin`. `/me`, `/session/me` and
  `/user/*` answer 401 before any validation or Core call without one, and every `/me`,
  `/session`, `/user` and `/admin` answer carries `Cache-Control: no-store` (lib `noStore`).
  `tests/token-refusals.test.ts` walks `contracts/openapi.json`: every operation that inherits `bearerAuth`
  must answer 401 to a missing or forged token (other scheme, garbage, other secret, expired, `alg: none`,
  swapped payload, RS256, non-numeric `sub`) without calling Core, and get past the check with a genuine
  one; the public operations are pinned there, so a route added without `security: []` is covered by default.
  `/user/{userId}/about` only returns the public fields of its contract (no role/groups).
  Admin user writes take `phone_number` (Core's characters, 32 at most, forwarded as typed) and an optional
  `phone_country` (upper-case ISO 3166-1 alpha-2): Core API (MAIR-480) needs it for a national number, not for
  a `+` E.164 one, and clears the phone on `null`; the admin list and `/me` relay `phone_country`.
  Read routes (`/me`, admin GET lists) pass Core's answer through `whitelist(schema, data)`: only
  contract fields are returned, a non-matching answer is a 502. Never log tokens or Core URLs.

### Error handling

Every error is `{ error: { code, message, details } }` (`@mairie360/bffs-lib`), registered once as
`ErrorResponse` in `openapi-registry.ts` (`ErrorResponseSchema.clone()`: the lib builds it before
`extendZodWithOpenApi`) and referenced by every 4xx/5xx of the contract. Routes **throw**
(`HttpError`, Express 5 forwards async rejections); `notFoundHandler` + `errorHandler()` close
`src/app.ts`, keep the status and hide unexpected errors behind a generic 500. Everything comes from the lib
(MAIR-430), no local copy: `parseRequest(schema, value, location)` (400 `Validation failed` with one
`{ path: 'body.email', message }` detail per issue), `asCaller('CORE_API', req)`
for the call options, and `callUpstream('CORE_API', call, { declared, retry })` / `upstreamError('CORE_API',
error, declared)`: only the Core 4xx the route declares are kept (generic message), any other status, a network
failure (`The CORE_API service is unavailable.`) or any other failure of the call -> 502, the Core body is never
relayed. `retry: true` (one retry on no answer / 502 / 503 / 504) is only set on Core GETs. Declared per route: `/me` `[401]`, `/user/{id}/about` `[401, 404]`, admin reads
`READ_STATUSES`, admin writes `WRITE_STATUSES` (+ 409). Unit tests mounting one router on a bare app
must add `errorHandler()` after it.

### Telemetry (MAIR-504)

`src/telemetry.ts` calls the lib's `startTelemetry` and is imported by `src/index.ts` right after `dotenv/config`,
before the app: the Express instrumentation only hooks Express if it is not loaded yet (Express stays external in
the esbuild bundle). Off without `OTEL_EXPORTER_OTLP_ENDPOINT`; the lib exports only an attribute allowlist, so
never add span attributes holding request values (ids, URLs, bodies, headers). Tests export nothing.

## Environment variables

`CORE_API_URL` (+ optional `CORE_API_PORT`; required, no default), `JWT_PUBLIC_KEY` (MAIR-680: Core's Ed25519
public key as PEM, several blocks during a rotation, `\n`-escaped line breaks accepted; required, the BFF does not
start without it; Core alone signs the session tokens; bffs-lib >= 3 refuses HS256 tokens and ignores `JWT_SECRET`), `PORT` (default 4000), `NODE_ENV` and `TRUST_PROXY` (Express `trust proxy`, unset = none).

## Docker

`docker compose up` uses `development.Dockerfile` (`npm run start`, i.e. `tsx watch`; `develop.watch`
sync on `src/`) and brings up postgres, redis, liquibase migrations, the Core API image, a fake Resend
(WireMock, `tests/fake-resend/`, journal on `localhost:8025/__admin/requests`: Core ≥ MAIR-522 sends the password
e-mails through Resend and refuses to start without it) and nginx. The production `Dockerfile` is a `node:26.13.1-alpine` (pinned by digest, like `development.Dockerfile`)
multi-stage build running `node dist/index.js` with the heap capped at 180 MB for a 256 MB K8s limit.

## Tests with a contract-driven Core API mock

`tests/user.upstream-mocks.test.ts` imports the **whole app** (`src/app.ts`) with the **real** axios
client and serves Core API from a local HTTP server (`tests/support/contract-mock-server.ts`). Its
contract is rebuilt at test time from the **installed** `@mairie360/mairie360-api-openapi` dependency
(`tests/support/orval-contract.ts` parses the orval `endpoints/*.ts` + `model/*.ts` with the TypeScript
compiler API; the package ships no `openapi.json`), so bumping it is enough to test against a new Core
contract. The mock rejects paths, methods, params and bodies absent from the contract and validates mocked
success responses; orval does not type errors, so mocked error replies need `outOfContract: true`. Every
BFF response is checked against `contracts/openapi.json`.

- `CORE_API_URL` is read on every call, so tests can change or delete it between requests (503 tests);
  unit tests that mock `coreClient` set it too, since the options of every call carry `baseURL`.
- `jest.config.ts` lets ts-jest compile `node_modules/@mairie360/*` and skips diagnostics on
  `src/clients/coreClient.ts` (spurious axios `.d.ts`/`.d.cts` clash; `npm run build` still type-checks it).
- `openapi-contract.ts`, `contract-mock-server.ts` and `orval-contract.ts` are shared verbatim with
  `BFF_Calendar` and `BFF_Dashboard`; keep the copies identical.

## Integration tests on the real stack (MAIR-262)

Jest tests mock Core API; `integration_test.sh` is the only test of the BFF on a real stack. It brings up
`docker-compose-integration.yml` (the upstream services of the ZAP / k6 stacks: published Core API image,
database + liquibase + `init-test.sql`, Redis, fake Resend) and a `newman` service that replays
`tests/postman/collection.json` with `tests/postman/environment.json` against the BFF, `--bail` on the first
failing request; the exit code of newman is the exit code of the script. Like the other stacks it tests the
image named by `IMAGE_REF` (`bff-mairie360:local` built from `development.Dockerfile` when empty), sources
`stack_secrets.sh` (fresh Ed25519 key pair per run, MAIR-680) and drops the volumes before and after. In CI it is the
`integration_tests` staging gate of `promote-staging.yml` (mairie360/CICD `integration/bffs`) on the
published `dev-<sha>` image: a failure blocks the promotion; the junit report (`newman-reports/newman.xml`,
gitignored) is published as job summary and artifact.

The collection is split in two kinds of checks, both on the BFF's own routes:

- **working checks** (folders `Service`, `Session resolution`): the BFF starts, `/health`, `/check_apis`,
  `/openapi.json`, a JSON 404, the session is resolved against Core API (401 without a Bearer, the seeded
  Admin `sub=1` and agent `sub=2` through `/me` and `/session/me`);
- **business journeys** the fronts rely on (the account lifecycle): creation through `POST /admin/users`
  (MAIR-225, 403 for a plain user, 409 on a duplicate), the `accessToken` cookie ignored as a credential (MAIR-429),
  public card, admin update / listing, roles and groups round trips, the account as administrator listing and
  revoking its own session, suspension, the two-factor policy and the administrator reset, deletion (404 afterwards).
  Where a journey needs the agent's own session, or checks the effect of an admin action on the sign-in (suspended,
  deleted, factor reset), the request goes to Core API (`{{coreUrl}}/api/v1/auth/login`, JWT in the `Authorization`
  header). An administrator never changes the password of an account: `PATCH /admin/users/{userId}/password` is gone
  (404) and an admin update drops a `password`.

The seeded accounts have no known password and the Postman sandbox cannot sign EdDSA (MAIR-680):
`integration_test.sh` signs their JWTs like Core with the run's key and the compose file passes them with `--env-var`
(`jwt_admin`, `jwt_agent`, and `jwt_forged`: Core's `kid`, another key); the collection-level pre-request script only
forges `jwt_hs256`, an HS256 admin token that must be refused (`MAIR-680 …` requests, including the account creation
refused with it). The committed `environment.json` holds no key or token. One fresh e-mail per
run (`run_id`) keeps the collection replayable. Isolated endpoint checks (validation errors, token refusals)
stay in jest: the collection only holds journeys and the checks that need a real Core.

`tests/integration-collection.test.ts` guards the collection with the unit tests: every operation of
`contracts/openapi.json` has at least one request (a new route needs its request), every request has a
`pm.test`, every request targets a declared route (or `/openapi.json` / the 404 check), and the environment
commits no secret. The collection is generated for now from a session script; edit the JSON directly
(Postman v2.1), keeping one folder per journey and English names.

### Non-regression tests of a bug fix

Every bug fix ships three tests that fail on the old code and pass on the fix, named after the ticket or the bug:
a **technical unit test** (jest: the upstream-mock suite or the unit test of the route / helper), a **technical
integration test** (a request of `tests/postman/collection.json` that reproduces the bug on the real stack and pins
the status and the answer's fields, plus the error envelope when the answer is an error) and a **business integration test** (the journey of the
collection that the bug broke, extended so that it replays the user flow end to end). Run `./integration_test.sh`
before opening the PR; skip one of the three only when that layer cannot observe the bug, and say why in the PR.

## ZAP / k6 OpenAPI coverage gate

`security_test.sh` / `performance_test.sh` clone `mairie360/CICD` into `cicd-repo/` (gitignored) at
the pinned `cicd_version` (`CICD_VERSION=<branch>` overrides it). ZAP runs its `zap_hooks.py` with
`--hook`: every operation of the served spec must be reached, and non-public ones with a
non-401/403 answer. The spec declares `bearerAuth` (the only accepted credential) at the top level (`openapi.ts`);
public routes (`/health`, `/check_apis`) set `security: []` in `registerPath`.
`load-test.js` builds on `coverage.js` with **one handler per operation** of
`contracts/openapi.json`: a new route without a handler makes k6 abort at init. Four scenarios: `crud`
runs every handler through `coverage.run()` and carries the gate; `reads` replays the GET handlers only,
so GET handlers must read seeded fixtures, never `state`; `me_rush` sends `GET /me` at a fixed arrival
rate; `policy` (MAIR-808, MAIR-810) runs once, alone, after the others, the operations that change the instance policy or need
allowed passkeys (`policyCoverage`, `isPolicy` in `load-test.js`; they restore the optional policy, and k6 can only send a
forged passkey answer, refused). Fixtures that need a real session sign in on Core (`CORE_URL`). The perf stack's Core gets `TOTP_ENCRYPTION_KEY` and the WebAuthn relying party. Every operation gets a `p(95)` threshold from its family (`budgetOf`). MAIR-474: the perf stack's
seeder also runs `init-perf.sql` (10 000 agents `500001`-`510000`, 2 000 groups `50000`-`51999` of 20
members, the Admin in 300 of them, sessions); the session reads run as a random seeded agent (token
signed by `performance_test.sh` into the token file mounted at `/tokens.json`), the admin listings read random pages (every page of the 10 000 agents, or an e-mail search), and every read checks that it got the seeded rows.
Thresholds are strict: `checks == 100%`, `http_req_failed == 0`, `dropped_iterations == 0`. `K6_PROFILE`
(passed by the compose file) sizes the load: `ci` (default, 30 readers, rush at 30/s) is what the 4 vCPU
CI runner holds, `stress` (100 readers, 100/s) is run by hand. Keep `init-perf.sql` and the id ranges at
the top of `load-test.js` in step.

The ZAP and k6 stacks run the same fake Resend (`fake-resend`, MAIR-552): Core refuses to start without it. Every `*_test.sh` sources `stack_secrets.sh` (MAIR-474, MAIR-680): a fresh Ed25519 key pair per run (core-api gets
`JWT_PRIVATE_KEY` + `JWT_PUBLIC_KEY` and signs the session JWTs, bff-mairie360 only `JWT_PUBLIC_KEY`, no `JWT_SECRET`
anywhere), `ADMIN_JWT` (`sub=1`, 4 h, EdDSA like Core) for the ZAP replacer and k6, and `sign_jwt` / `sign_jwt_file`
(node, for the thousands of k6 tokens: k6 cannot sign Ed25519) for the other callers; the compose files refuse to
start without them, and no key or token is committed. The core-api image of the stacks must be one that signs EdDSA
(`dev-690f32b` or later). The dev `docker-compose.yml` gives the BFF no `JWT_SECRET`: the shell must provide the key pair
(`source ./stack_secrets.sh` before `docker compose up`), otherwise Core signs HS256 tokens the BFF refuses. They
drop the volumes before and after a run, and `performance_test.sh` pins every service of the stack to
the first `min(PERF_CPUS, nproc)` CPUs (4 by default, like the CI runner). `.zap/rules.tsv` no longer
ignores `100000`: a 500 / 502 answered during the scan fails it. In `crud`, handlers run path by
path in contract order and, per path, get → put → post → delete → patch, so DELETE handlers work on
a disposable resource and `cleanup()` removes the kept ones. Core API quirk the fixtures rely on:
admin-created users answer 412 + one-time token on their first login.

## Conventions

- ESLint: `@typescript-eslint/no-explicit-any` and `no-await-in-loop` (MAIR-525: independent upstream calls start
  together; a loop that must stay sequential says why in a comment) are **errors**. Unused args must be
  `_`-prefixed.
- Tests use `supertest`. Unit tests (`session`, `admin`, ...) mount one router on a bare
  Express app and `jest.mock` `coreClient` (upstream-mock tests: see the section above).
- Prefer adding schemas to `openapi-registry.ts` / `admin_schemas.ts` and letting types
  flow from Zod (`z.infer`) rather than hand-writing interfaces.

## Logs (MAIR-531)

Logs are JSON lines on stdout, through `logger` (`src/logger.ts`, `createLogger({ target: 'bff-mairie360' })` of
`@mairie360/bffs-lib` >= 2.1.0); **no `console.*` in `src/`**. `src/app.ts` mounts `requestLogger({ logger })` first
(one `request completed` line per request: `request_id`, `method`, matched route, `status`, `duration_ms`; `X-Request-Id`
answered) and passes the same `logger` to `errorHandler` and `checkApis`. Another line takes `request_id: requestId(req)`
and scalar fields only; an error goes through `describeError(error)`, never as is (MAIR-290). Tests read the lines with
`captureLogs()` (`tests/support/logs.ts`), which also silences them.

## Pull request reviewers

Every PR requests a review from the whole team, minus its author: `CarolinHugo`, `LAURETbenjamin`, `MathTek` and `Quentintnrl` (`gh pr create … --reviewer CarolinHugo,LAURETbenjamin,MathTek`). `.github/CODEOWNERS` makes GitHub request them automatically as well.

## Promotion to staging and prod (MAIR-494)

A push to `main` only releases dev (`cicd.yml` stops at `release-dev`). Staging and prod are manual:
`gh workflow run promote-staging.yml -R mairie360/Mairie360_BFF` (main's newest commit) or `gh workflow run promote-staging.yml -R mairie360/Mairie360_BFF -f sha=SHA` (a given commit), then the same with `promote-prod.yml`
(environments `Staging` / `Prod`). Staging refuses a commit without `dev-<sha>` and a green main run, and runs
the integration (newman, MAIR-262), ZAP and k6 stacks on that image; prod refuses one without `staging-<sha>` and tags the version semantic-release computes
for that commit. `cicd.yml`, `promote-staging.yml` and `promote-prod.yml` pin the same mairie360/CICD release.

## Shutdown

`src/index.ts` wraps the server in the bffs-lib `gracefulShutdown`. On SIGTERM it drains the running requests, ends the SSE streams, flushes the telemetry and exits 0; after 10 s it exits 1. The image runs `tini` as PID 1 (`ENTRYPOINT`) so the signal reaches Node. The pod's `preStop` (5 s) and grace period (30 s) live in `Devops/Deploiment`. `tests/mair-682-graceful-shutdown.test.ts` starts the real entry point and sends it SIGTERM.

## Agent dev loop

`./agent_dev.sh` lets an agent run and observe the dev stack from a shell, without attaching to a terminal. `compose.agent.yml` is the overlay it adds (Postgres on `127.0.0.1:5432`, Redis on `127.0.0.1:6379`, bounded logs).

```bash
./agent_dev.sh up                 # build + start detached, wait for healthy, start `docker compose watch` in the background
./agent_dev.sh wait               # after an edit: block until http://localhost:4000/health answers again (prints the app logs on timeout)
./agent_dev.sh logs bff-mairie360 100        # last 100 log lines (compile errors show up here)
./agent_dev.sh sql "SELECT id, email FROM users LIMIT 5"
./agent_dev.sh redis KEYS '*'
./agent_dev.sh http GET /path     # authenticated call (admin EdDSA JWT, sub=1, signed with the stack's Ed25519 key)
./agent_dev.sh status | restart | down [-v]
```

The loop is: edit, `wait`, `http`/`sql` to check the behaviour, `logs` when it fails. The watcher state and the stack's Ed25519 key pair (from `stack_secrets.sh`, reused until `down -v`) live in `.agent/` (gitignored). Needs `NODE_AUTH_TOKEN` exported (GitHub Packages), like `docker compose build`. Core API runs in the same stack on port 3000.
