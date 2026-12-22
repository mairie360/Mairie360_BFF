# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`bff-mairie360` is the single Backend-for-Frontend of the Mairie360 business front, written in Rust (actix-web, on the
shared crate `mairie360_bffs_lib`). It merges the seven former Express BFFs (`BFF_user`, `BFF_Project`, `BFF_Calendar`,
`BFF_Message`, `BFF_Elearning`, `BFF_Dashboard`, `BFF_Settings`), one module each under `src/routes/<module>/`, with
the same routes and contract as the Express service it replaced (the TypeScript source is in the history of `main`).
It is an HTTP service with no UI and **no database or Redis access**: every read and write goes through an upstream API.

**It serves no sign-in route.** The sign-in routes of `BFF_user` were dropped (login, second step, passkey sign-in,
enrolment, first password, forgot / reset password): the Login front signs in on the auth service directly, and they
answer the JSON 404 (`tests/app.rs`, `unknown_routes_and_methods_answer_the_json_404`). Only the renewal and the end of a
session are relayed, for the single front, which owns the session cookies (`src/routes/user/session_owner.rs`,
`tests/user_session_owner.rs`): `POST /auth/refresh` and `POST /auth/logout` are public (the refresh token is the proof)
and keep the auth service's protocol as is (body `{ refresh_token }`; refresh: 200, new JWT in `Authorization`, rotated
`refresh_token` in the body, 400/401/409/429 relayed; logout: an empty 204), with the caller's `User-Agent`,
`X-Forwarded-For` and `X-Real-IP` (the auth service limits renewals per client address). `POST /auth/exchange` (public,
body `{ code }`) relays the session handoff: the session cookies are host-only, so the Login front trades its refresh
token for a one-time code on the auth service and the business front's server exchanges it here for a session of its
own, answered like the refresh (400/401/429 relayed). The app still parses no cookie
and sets none. Tests and stacks that need a real session sign in
**on the auth service** (`{{authUrl}}/api/v1/auth/login` in newman, `AUTH_URL` in `load-test.js` and `perf/settings.js`,
`target: auth` in `gdpr-marker.yaml`).

Comments, log lines, error messages and OpenAPI descriptions are written in English (the rule of every mairie360
repository); translate the French text that is left when you touch it. Docs under `docs/` are bilingual (en/fr):
update both.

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
- `src/startup.rs`: refuses to start without the six `<SERVICE>_URL` or a valid `JWT_PUBLIC_KEY`; `PORT` (4000).

## Commands

```bash
cargo run                 # dev server (port 4000); needs the six <SERVICE>_URL and JWT_PUBLIC_KEY (.env is loaded)
cargo test                # every test: unit tests + tests/*.rs (whole app, upstreams mocked with wiremock)
cargo test --test app     # one test file
cargo lint_check          # rustfmt check (cargo lint_fix formats)
cargo check_code          # clippy --all-targets --all-features -D warnings
cargo cov_test            # tests + 60 % line coverage gate (CI runs `cargo cov`, same gate + codecov.json)
cargo open_api            # prints the served contract (examples/generate_openapi.rs)

./integration_test.sh     # docker-compose-integration.yml: real APIs + newman replaying tests/postman/
```

The aliases live in `.cargo/config.toml`. `mairie360_bffs_lib` comes from crates.io.

## Architecture

### Entry point and app

- `src/main.rs` loads `.env` (`dotenvy`), installs the lib's logger (`init_logging("bff-mairie360")`), runs
  `startup::assert_startup_configuration()` (exit 1 with an error line naming what is missing) and serves `app()` on
  `0.0.0.0:PORT` with actix's `shutdown_timeout(SHUTDOWN_TIMEOUT_SECS)`.
- `src/startup.rs`: `UPSTREAM_SERVICES` (`CORE_API`, `PROJECT_API`, `CALENDAR_API`, `MESSAGE_API`, `ELEARNING_API`, `AUTH_API`),
  all **required** (lib `assert_configured`: `<SERVICE>_URL`, optional `<SERVICE>_PORT`, no `localhost` default), plus
  a valid `JWT_PUBLIC_KEY` (lib `session_keys_from_env`); `PORT` defaults to 4000.
- `src/app.rs` builds the actix `App`. Middlewares, outermost first: `request_logger` (log line + `X-Request-Id`),
  `security_headers` (Helmet's defaults; the looser CSP under `/docs`), `error_envelope` (a non-JSON framework error
  gets the envelope; a 405 becomes the JSON 404, as in Express), `trim_trailing_slash` (`/health/` is `/health`, except
  under `/docs`), `parse_json_body` (`src/body.rs`). Then `/openapi.json` + `/swagger.json`, Swagger UI under `/docs/`
  (`utoipa-swagger-ui`, `/docs` redirects), `routes::configure`, and the lib's `not_found_handler` as default service
  (`404 Route not found` in the envelope).
- `src/body.rs`: `express.json()` behaviour before routing. An `application/json` or `application/*+json` body is
  buffered (lib `JSON_BODY_LIMIT`, 100 KiB) and parsed once; too large is a 413, malformed a 400, on any path. Handlers
  read it with the `JsonBody` extractor (`None` when the content type is not JSON, `{}` when empty). Other bodies
  (the settings photo) are read by their handler.
- Each route is registered per method (`.route(path, web::<method>())`) so that a wrong method falls through to the
  JSON 404 instead of an empty 405.

### The contract is the source

`contracts/openapi.json` is the **source** of the contract, not an output. `src/openapi.rs` embeds it
(`include_str!`), serves it as is on one line at `/openapi.json` and `/swagger.json`, and `cargo open_api` prints it
for the CI, which publishes it as `@mairie360/bff-mairie360-openapi` on every release. **A route, schema or status
change edits `contracts/openapi.json` by hand** in the same commit. Tests hold the code to it:

- `tests/contract_routes.rs`: every operation of the contract is routed (a request with a valid session never gets the
  `Route not found` 404);
- `tests/support/mod.rs` `assert_contract` (and `tests/support/user.rs` `assert_user_contract`): an answer matches the
  JSON Schema (2020-12) its operation declares for that status;
- `src/routes/user/whitelist.rs`: the user module reduces Core's answers to the contract schema at runtime (unknown
  keys dropped, a non-matching answer is a 502), as zod's `safeParse` did.

`contracts/bff.d.ts` (TypeScript types for the fronts) is still committed but **nothing in this repository regenerates
or checks it any more**. After a contract change, regenerate it by hand with the generator version the Express BFF
used: `npm exec --yes --package=openapi-typescript@7.10.1 -- openapi-typescript contracts/openapi.json --output
contracts/bff.d.ts`.

### Modules

`routes::configure` (`src/routes/mod.rs`) mounts `health`, `check_apis`, then the modules; **messaging is mounted last,
at the root** (its paths share no prefix). Every session-bound route is wrapped in the lib's `no_store`
(`Cache-Control: no-store`) and `require_session` (401 before any validation or upstream call).

| Module | Paths | Code | Upstreams | Tests | k6 |
| --- | --- | --- | --- | --- | --- |
| user | `/me`, `/session/me`, `/auth/refresh`, `/auth/logout`, `/auth/exchange`, `/user/*`, `/admin/*`, `/search` | `src/routes/user/` | Core API, Project API (projects without a group), auth service (session renewal and end); search: the five | `tests/user_*.rs` | `load-test.js` |
| project | `/projects`, `/projects-page`, `/projects-tasks`, `/project-templates`, `/project-groups` | `src/routes/project/` | Project API, Core API | `tests/project*.rs` | `perf/project.js` |
| calendar | `/calendar/*` | `src/routes/calendar/` | Calendar API, Core directory | `tests/calendar.rs` | `perf/calendar.js` |
| messaging | `/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/business-references`, `/link-suggestions`, `/messaging/*`, `/ws` | `src/routes/message/` | Message API, Core, Project and Calendar API | `tests/message*.rs` | `perf/message.js` |
| e-learning | `/elearning/*` | `src/routes/elearning/` | E-learning API, Core API | `tests/elearning.rs` | `perf/elearning.js` |
| dashboard | `/dashboard/*` | `src/routes/dashboard/` | Core, Project, Calendar, Message and E-learning API (read-only, one parallel wave) | `tests/dashboard.rs` | `perf/dashboard.js` |
| settings | `/settings/*` | `src/routes/settings/` | Core API | `tests/settings.rs` | `perf/settings.js` |
| notification | `/notifications`, `/notifications/*` | `src/routes/notification/` | notification module of the business API (through `CORE_API_URL`) | `tests/notification.rs`, `tests/message_websocket.rs` | `perf/notification.js` |

- **user**: `/me` and `/session/me` (`session.rs`) read Core's `/user/me/` and `/groups/` in parallel; `/user/*`
  (`account.rs`) checks the session on the whole prefix: public card, passkey creation / rename (Core's 503 without a
  WebAuthn relying party is kept; the creation options, here and in Settings, need exactly one proof in the body,
  `current_password` or a second-factor `code`, validated by `settings::schemas::passkey_reverification` and checked
  by Core: a session alone starts no registration), the stolen-session report and alert. `/admin/*` (`admin.rs`) runs `admin_guard.rs`
  on the whole prefix before any validation: the token is verified locally, then the profile is read from Core
  `GET /api/v1/user/me/` and its `is_admin` flag must be true (lib `profile_is_admin`, never a role name: a custom role
  named "Administrateur" is not an administrator; elsewhere only the exact system role `Admin` counts, lib
  `is_admin_role`); Core does not check the
  role on every admin route, so the BFF does. `GET /admin/groups` reads every group from Core's
  `/api/v1/admin/groups/` (MAIR-1508); `/api/v1/groups/` is the caller's own groups, for `/me`. `GET /admin/projects-without-group` (`admin_projects.rs`) is mounted
  before that scope: Admin **or** Maire, it repeats in process the Project API read of
  `GET /project-groups/projects-without-group` (no BFF calls another BFF). Core's paginated lists take `limit` 1-500
  and `offset`; the BFF's own reads use the largest page (`CORE_MAX_LIMIT`).
- **search** (`user/search.rs`): `GET /search` asks each module on its own path (`/api/v1/user/search`,
  `/projects/search`, `/calendar/search`, `/chats/search`, `/formations/search`) in parallel with the caller's session,
  1.5 s at most; a module that fails, times out or answers out of contract is listed in `unavailable`, a 401 from any
  of them is a 401. It uses the lib's query parsing and types, not its `global_search` (which asks a bare
  `/api/v1/search`).
- **project**: `context.rs` resolves the caller's role once per request (the token's `role` claim, else Core
  `/user/me/`); Project and Core calls time out after 5 s. In `init-test.sql` user 3 is the mayor and user 4 the
  bystander of the project journeys.
- **calendar**: `CALENDAR_TIME_ZONE` (Europe/Paris by default); members and the access policy come from Core's
  directory (`directory.rs`, short `MemoryCache`). `/calendar/categories` and `/calendar/services` are public static
  lists. In `init-test.sql` user 5 is the Responsable (`jwt_responsable`), in group 20 with the agent; the agent owns
  group 3 so that it shares a group with no administrator.
- **messaging**: `GET /messaging/me` is the messaging profile (`GET /me` stays the session route). `GET /ws`
  (`realtime.rs`) relays Message API's `/api/v1/chats/ws`: the client is upgraded only once Message API accepted, pings
  every 15 s, closes with `1001` after 45 s without a pong, at the end of `MESSAGE_WS_MAX_MS` (30 min ± 10 %) and on
  shutdown. `GET /business-references` and `/link-suggestions` have a per-caller limiter
  (`BUSINESS_REFERENCES_RATE_LIMIT_{MAX,WINDOW_MS}`, off with `RATE_LIMIT_ENABLED=false`, as the perf stack sets it;
  `TRUST_PROXY` picks the client address in `X-Forwarded-For`). Business links are relative paths of the single front
  (`/projets?project=…&task=…`, `/calendrier?date=…&event=…`). `tests/websocket/journey.mjs` (service `ws-journey`) runs after newman. In `init-test.sql`
  user 6 is the contact of the messaging journeys (`jwt_third`). Files of a message are uploaded by the browser to a presigned PUT
  URL (`POST /conversations/{id}/attachments`), then named in `attachmentIds` of the message; a message lists its
  files without URL and `GET /conversations/{id}/attachments/{attachmentId}` hands a short-lived download URL (members
  only). The same `s3mock` of the integration stack receives them.
- **e-learning**: upstream calls time out after 5 s; the profile is read-only (`PATCH /elearning/profile` is the JSON
  404, checked by newman outside the contract). Course files are uploaded by the browser to a presigned PUT
  URL (`POST /elearning/admin/uploads`), then named by the new content's `uploadKey`. The integration stack points
  the API at a fake S3 (`s3mock`) so newman sends and reads a real file; the other stacks keep placeholder S3
  settings (presigning is a local computation).
- **dashboard**: a read-only aggregation in one parallel wave; an upstream that fails marks its section unavailable.
  `occurrences.rs` computes the next occurrence of recurring events and the month's count (Europe/Paris).
  `MAIRIE_NAME` (optional) is the `communeName` of the bootstrap.
- **notification** (MAIR-1398): the bell of every screen. `shape.rs` turns a notification of the API into the bell's (`id`, `type`, French `label`, `href` of the front page that opens the exact object, `actor { id, name }`, `createdAt`); an unknown type is left out, a known one out of contract makes the answer a 502. Consuming deletes (`DELETE /notifications/{id}` relays the API's 404). `GET /notifications/ws` goes through `src/realtime.rs`, the relay shared with `/ws` (a `Channel` names the upstream service, path and frame translation). `init-perf.sql` seeds the notifications of agents 500001-510000 (readers, consumers, emptiers: see `perf/notification.js`).
- **settings**: the signed-in agent's profile (photo as a binary body), preferences and security (second factor,
  passkeys, sessions, password), which is why they stay here while every `/auth/*` route left. In newman its
  second-factor journey uses its own `settings_tf_*` variables and account. k6 reads as the first 9 990 agents of the
  user volume and writes as the last ten, whose password `init-perf.sql` sets.

### Upstream calls and errors (`mairie360_bffs_lib`)

Upstream calls go through the lib's `upstream` module (reqwest): `as_caller(SERVICE, headers)` forwards only the
caller's Bearer token (401 without one, 503 when `<SERVICE>_URL` is not set; read on every call), `with_authorization`
and `without_session` for the other cases. `call_upstream(SERVICE, CallOptions::declared(&[...]), || ...)` maps a
failure: a 4xx the route declares is kept with a generic message, a 429 is relayed with `Retry-After`, an unanswered
call is a 502 `The <SERVICE> service is unavailable.`, an unreadable answer a 502 `The <SERVICE> answer is invalid.`,
anything else a 502; the upstream body is never relayed. `.with_retry()` (one retry after 200 ms) is for idempotent
reads. Independent calls start together (`join_all` / `try_join` / `try_join_all`).

Every error is `{ "error": { "code", "message", "details" } }` (lib `HttpError`, `HttpResult`); a handler returns
`Err(HttpError)`, never panics on input. Validation failures are a 400 `Validation failed` with one
`{ path: "body.email", message }` detail per issue (each module's `validate.rs` / `validation.rs`, ported from the zod
schemas: messages and paths are those zod produced).

### Session and auth

The only accepted credential is the `Authorization: Bearer <jwt>` header (the fronts' proxy builds it from the
`accessToken` cookie); the cookie, `x-session-token` and other schemes are ignored. The lib's `require_session` verifies
it locally: EdDSA signature with Core's public key `JWT_PUBLIC_KEY` (`kid`, `iss` `mairie360-core`, `aud`
`mairie360`; HS256 always refused), `exp`, a positive `sub`. A forged or expired token gets its 401 without any
upstream call; the upstream still checks revocation and archived accounts. `tests/user_token_refusals.rs` walks every
operation of the user module and sends missing and forged tokens (other scheme, no scheme, empty bearer, garbage,
other key, expired, `alg: none`, swapped payload, RS256, other issuer, other audience, non-numeric `sub`) without any
upstream call, plus a genuine token as control; the
other modules test their own 401s in their suites. Never log tokens, bodies or upstream URLs.

### Adding a route or a module

A route: its handler in the module's `configure` (one `.route` per method), its operation edited into
`contracts/openapi.json` (`security: []` when public), a test with `assert_contract`, a request in the newman collection
and a handler in `load-test.js` / `perf/<module>.js`, the seed rows its examples name.

A module: `src/routes/<module>/` with `configure`, called from `routes::configure` (before `message`); a new upstream in
`startup::UPSTREAM_SERVICES` and `check_apis::UPSTREAMS` (and the contract's `CheckApisResponse`), and in every
`docker-compose*.yml`; its `tests/<module>*.rs`, newman folders appended to `tests/postman/collection.json`, seed rows in
`init-test.sql` / `init-perf.sql` with new user ids when they collide, `perf/<module>.js`, and its prefixes and source
files in `MODULES` / `SOURCES` of `scripts/test-modules.mjs`.

### Feature flags (MAIR-1462)

A feature that is not enabled on the instance can neither be called nor show in the answers. `FEATURE_FLAGS` is read
once at startup (`startup::feature_flags`, logged at `info`) and registered as `web::Data<FeatureFlags>` by
`app::app_with`; the format is the platform's (`mairie360_bffs_lib::features`, same as the APIs): comma-separated
lowercase kebab-case feature names, or `*` for every feature; **unset or empty disables every feature**; an invalid
entry (a ticket number such as `mair-1462`, upper case, underscores) is ignored with a warning.

- **Gate a route**: wrap its scope or resource in `RequireFeature::new("<flag>")`, as the **last** wrap (after
  `require_session`, so it runs first): while the flag is off every method answers the JSON 404 of an unknown route,
  with or without a session.
- **Strip fields**: a handler takes `flags: FeatureFlags` and calls `flags.strip_fields(&mut body, "<flag>",
  &["/field", "/items/*/field"])` (JSON pointers, `*` = every element) before answering. Those fields must be
  **optional** in `contracts/openapi.json`, so that the answer matches the contract in both states.
- **Declare the flag** in `features::FEATURES` with the operations it gates (`tests/contract_routes.rs` then expects
  them to answer the 404 while it is off and every other operation to be served, in both states), and in Deploiment's
  `features.yaml`, which enables it per instance (`*` in dev and staging, the validated list in prod).
- The cargo tests run with `FEATURE_FLAGS=*` (`support::env`, like the stacks); `support::with_env_and_flags` sets
  another value. Every `docker-compose*.yml` sets `FEATURE_FLAGS: "*"` on the BFF
  (`tests/mair_1462_feature_flags_stacks.rs`); `tests/mair_1462_feature_flags.rs` covers both states on test-only
  routes.

## Environment variables

| Variable | Use |
| --- | --- |
| `CORE_API_URL`, `PROJECT_API_URL`, `CALENDAR_API_URL`, `MESSAGE_API_URL`, `ELEARNING_API_URL`, `AUTH_API_URL` (+ optional `*_PORT`) | Required, no default; read on every call (a route whose upstream disappears answers 503). |
| `JWT_PUBLIC_KEY` | Required. Core's Ed25519 public key as PEM (several blocks during a rotation, `\n`-escaped line breaks accepted). `JWT_SECRET` is ignored. |
| `PORT` | Default 4000. |
| `FEATURE_FLAGS` | Enabled features (comma-separated names or `*`), read once at startup; unset or empty = none. The stacks set `*`. |
| `LOG_FORMAT` (`json` / `text`), `LOG_LEVEL`, `NO_COLOR`, `FORCE_COLOR` | Logs, see below. |
| `CALENDAR_TIME_ZONE` | IANA zone of the calendar, Europe/Paris by default. |
| `MESSAGE_WS_MAX_MS` | Longest life of a WebSocket, 1 800 000 by default. |
| `BUSINESS_REFERENCES_RATE_LIMIT_MAX`, `..._WINDOW_MS`, `RATE_LIMIT_ENABLED`, `TRUST_PROXY` | Limiter of the business references (`TRUST_PROXY`: hops trusted in `X-Forwarded-For`; unset = the TCP peer). |
| `MAIRIE_NAME` | Optional `communeName` of the dashboard. |

Not ported from the Express BFF: OpenTelemetry (no `OTEL_*` variable is read, nothing is exported), `NODE_ENV`, the
Express `trust proxy` setting (`TRUST_PROXY` only serves the limiter above) and `UPSTREAM_TIMEOUT_MS` (fixed 5 s).

## Docker

`Dockerfile` and `development.Dockerfile` are the same build: `rust:*-alpine` (pinned by digest) builds a musl release
binary with `--locked` (dependency layer cached on `Cargo.toml` / `Cargo.lock`), copied into `alpine` with `curl` (the
stacks' healthchecks), run as user `10001`. `docker compose up` (dev, `docker-compose.yml`) brings up postgres, redis,
liquibase, the five per-module API images (`core-api`, `project-api`, ...), a fake Resend (WireMock,
`tests/fake-resend/`, journal on `localhost:8025/__admin/requests`) and nginx; `docker compose watch` rebuilds the BFF image through `develop.watch`
(`action: rebuild` on `src/`, `contracts/`, `Cargo.toml`, `Cargo.lock`). The test stacks (`docker-compose-integration.yml`,
`-security.yml`, `-performance.yml`) run `auth-api` and the single business API `mairie360-api` instead, with the five
`<SERVICE>_URL` pointing to it. The `*_test.sh` scripts still pass `.npmrc` and `NODE_AUTH_TOKEN` as build secrets,
which the Rust images do not use. Node is still needed on the host for `stack_secrets.sh` (`sign_jwt_file`) and
`scripts/select-modules.sh` / `scripts/test-modules.sh`.

## Tests

`tests/*.rs` run the **whole app** (`init_service(app())`) and stand for the upstreams with `wiremock` servers whose
answers are written by hand (shaped like the APIs' contracts) in the tests and in `tests/support/` (`mod.rs`: tokens signed like Core with a fixed test key,
`with_env` sets `JWT_PUBLIC_KEY` and every `<SERVICE>_URL`; `upstreams.rs`, `user.rs`, `project.rs`, `calendar.rs`,
`message.rs`: per-module fixtures). Tests that change the environment are `#[serial]`. Nothing validates
those mocks against the APIs' contracts; every BFF answer the tests check goes through `assert_contract`. Pure helpers
have unit tests next to them (`#[cfg(test)]`).

`tests/app.rs` covers the app shell (health, `/check_apis`, the served contract, Swagger UI, the JSON 404, trailing
slashes, JSON bodies, security headers, the startup refusal); the module suites do not test `/check_apis`.

## Integration tests on the real stack

`integration_test.sh` is the only test of the BFF on a real stack. It brings up `docker-compose-integration.yml`
(database + liquibase + `init-test.sql`, Redis, fake Resend, `auth-api`, `mairie360-api`) and a `newman` service that
replays `tests/postman/collection.json` with `tests/postman/environment.json` against the BFF, `--bail` on the first
failing request; once newman passed, the WebSocket journey (`ws-journey`) and the passkey journey
(`tests/e2e/passkey-journey.mjs`, a software authenticator, profile `journey`) run. The exit code is the script's. Like
the other stacks it tests the image named by `IMAGE_REF` (`bff-mairie360:local` built from `development.Dockerfile`
when empty), sources `stack_secrets.sh` (fresh Ed25519 key pair per run) and drops the volumes before and after. In CI
it is the `integration_tests` staging gate of `promote-staging.yml` on the published `dev-<sha>` image: a failure
blocks the promotion; the junit report (`newman-reports/newman.xml`, gitignored) is published as job summary and
artifact.

The collection holds **working checks** (the BFF starts, `/health`, `/check_apis`, `/openapi.json`, a JSON 404, the
session resolved for the seeded accounts) and the **business journeys** the fronts rely on, one folder per journey
(account lifecycle, roles, groups, sessions and suspension, two-factor policy, projects, calendar, messaging,
e-learning, dashboard, settings...). Where a journey needs a real session or checks the effect of an admin action on
the sign-in, the request goes to the auth service (`{{authUrl}}/api/v1/auth/login`). An administrator never changes the
password of an account: `PATCH /admin/users/{userId}/password` is gone (404).

The seeded accounts have no known password and the Postman sandbox cannot sign EdDSA: `integration_test.sh` signs
their JWTs like Core with the run's key and passes them with `--env-var` (`jwt_admin`, `jwt_agent`, `jwt_maire`,
`jwt_responsable`, `jwt_third`, role spellings, and `jwt_forged`: Core's `kid`, another key); the collection-level
pre-request script only forges `jwt_hs256`, which must be refused. The committed `environment.json` holds no key or
token. One fresh e-mail per run (`run_id`) keeps the collection replayable. Isolated endpoint checks (validation
errors, token refusals) stay in the cargo tests.

`tests/integration_collection.rs` guards the collection with the unit tests: every operation of
`contracts/openapi.json` has at least one request, every request has a `pm.test`, every request targets a declared
route (or one of the `OUTSIDE_CONTRACT` checks), only `jwt_hs256` is forged in the collection, and the environment
commits no secret. Edit the JSON directly (Postman v2.1), keeping one folder per journey and English names.

### Non-regression tests of a bug fix

Every bug fix ships three tests that fail on the old code and pass on the fix, named after the ticket or the bug:
a **technical unit test** (a `tests/*.rs` case over the whole app with the upstream mocked, or the unit test of the
helper), a **technical integration test** (a request of `tests/postman/collection.json` that reproduces the bug on the
real stack and pins the status and the answer's fields, plus the error envelope when the answer is an error) and a
**business integration test** (the journey of the collection that the bug broke, extended so that it replays the user
flow end to end). Run `./integration_test.sh` before opening the PR; skip one of the three only when that layer cannot
observe the bug, and say why in the PR.

## ZAP / k6 OpenAPI coverage gate

`security_test.sh` / `performance_test.sh` clone `mairie360/CICD` into `cicd-repo/` (gitignored) at the pinned
`cicd_version` (`CICD_VERSION=<branch>` overrides it). Both run **module by module** (`scripts/select-modules.sh`,
`scripts/test-modules.mjs`: the contract cut per module; `TEST_MODULES=all` or a comma / space list, otherwise the
modules changed since the last release tag). The choice is `select_test_modules` of `scripts/module-selection.sh`, also
sourced by `scripts/test-modules.sh zap|k6` (MAIR-1406): it prints those modules one per line (nothing else on stdout,
no file written, no `npm ci`), and the staging promotion of mairie360/CICD runs one ZAP and one k6 job per printed
module with `TEST_MODULES=<module>`; an empty list skips the gate. `tests/test_modules_script.rs` holds the listing to
the scripts' selection. A change under `src/routes/<module>/` tests that module again (and the user
module for a project change: it reads Project API in process); any other change under `src/`, `Cargo.toml` or
`Cargo.lock` tests every module.

ZAP runs its `zap_hooks.py` with `--hook`: every operation of the served spec must be reached, and non-public ones with
a non-401/403 answer. The contract declares `bearerAuth` (the only accepted credential) at the top level; public routes
(`/health`, `/check_apis`, the calendar's static lists) set `security: []`. `load-test.js` (user module and
orchestration) and `perf/<module>.js` build on `coverage.js` with **one handler per operation**: a new route without a
handler makes k6 abort at init. Scenarios: `crud` runs every handler through `coverage.run()` and carries the gate;
`reads` replays the GET handlers only, so GET handlers must read seeded fixtures, never `state`; `me_rush` (and each
module's rush) sends reads at a fixed arrival rate; `policy` runs once, alone, after the others, the operations that
change the instance policy or need allowed passkeys (`policyCoverage`, `isPolicy`; they restore the optional policy).
Fixtures that need a real session sign in on the auth service (`AUTH_URL`). Every operation gets a `p(95)` threshold
from its family (`budgetOf`). The perf stack's seeder also runs `init-perf.sql` (10 000 agents `500001`-`510000`, 2 000
groups `50000`-`51999` of 20 members, the Admin in 300 of them, sessions; per module: learners `200001`-`202000`,
calendar agents `300001`-`302000`, messaging agents `400001`-`402000`, project agents `100001`-`102000` and Responsables
`103001`-`103100`); the reads run as random seeded agents (tokens signed by `performance_test.sh` into the file mounted
at `/tokens.json`) and check that they got the seeded rows. Thresholds are strict: `checks == 100%`,
`http_req_failed == 0`, `dropped_iterations == 0`. `K6_PROFILE` sizes the load: `ci` (default, 30 readers, rush at
30/s) is what the 4 vCPU CI runner holds, `stress` (100 readers, 100/s) is run by hand. Keep `init-perf.sql` and the id
ranges of the k6 files in step.

Every `*_test.sh` sources `stack_secrets.sh`: a fresh Ed25519 key pair per run (the API signs the session JWTs with
`JWT_PRIVATE_KEY`, bff-mairie360 gets only `JWT_PUBLIC_KEY`, no `JWT_SECRET` anywhere), `ADMIN_JWT` (`sub=1`, 4 h) for
the ZAP replacer and k6, and `sign_jwt` / `sign_jwt_file` (node: k6 cannot sign Ed25519) for the other callers; the
compose files refuse to start without them, and no key or token is committed. The dev `docker-compose.yml` gives the BFF
no `JWT_SECRET`: the shell must provide the key pair (`source ./stack_secrets.sh` before `docker compose up`), otherwise
its `JWT_PUBLIC_KEY` is empty and the BFF does not start. The stacks run the fake Resend, drop the volumes before and after a run, and
`performance_test.sh` pins every service to the first `min(PERF_CPUS, nproc)` CPUs (4 by default, like the CI runner).
`.zap/rules.tsv` does not ignore `100000`: a 500 / 502 answered during the scan fails it. In `crud`, handlers run path
by path in contract order and, per path, get → put → post → delete → patch, so DELETE handlers work on a disposable
resource and `cleanup()` removes the kept ones. Quirk the fixtures rely on: admin-created users answer 412 + one-time
token on their first login (then `force_change_password`).

## Conventions

- `cargo lint_check` and `cargo check_code` (clippy `all` at warn, `-D warnings` in CI; `future_not_send` is allowed
  because actix handlers are `!Send`) must pass.
- Independent upstream calls start together; a loop that must stay sequential says why in a comment.
- Behaviour mirrors the Express BFF it replaced (zod messages, JavaScript number limits, `querystring` parsing): the
  doc comments name the Express behaviour a piece of code keeps. Keep the contract unchanged unless the change is
  intended.

## Logs

Logs come from the lib's logger (`tracing`, installed by `init_logging("bff-mairie360")` in `src/main.rs`): one JSON
object per line on stdout (`timestamp`, `level`, `target`, `message`, then the fields), or coloured text on a terminal.
`LOG_FORMAT` (`json` / `text`) and `LOG_LEVEL` override; `NO_COLOR` / `FORCE_COLOR` control the colours. Use
`tracing::{info, warn, error}!` with scalar fields only, never `println!`. `request_logger` writes one line per request
(`request_id`, `method`, matched route pattern, `status`, `duration_ms`; `/health` is not logged) and answers
`X-Request-Id` (kept from the caller when well-formed); `current_request_id()` gives it to other lines. An error is
logged through the lib's `describe_error`, never as is; never a header, a token, a body or a personal value.

## Pull request reviewers

Every PR requests a review from the whole team, minus its author: `CarolinHugo`, `LAURETbenjamin`, `MathTek` and
`Quentintnrl` (`gh pr create … --reviewer CarolinHugo,LAURETbenjamin,MathTek`). `.github/CODEOWNERS` makes GitHub
request them automatically as well.

## CI, promotion to staging and prod

`cicd.yml` calls the `APIs_cicd.yml` workflow of `mairie360/CICD` (the Rust APIs' pipeline: audit, clippy,
Semgrep / Gitleaks, `cargo open_api`, tests with the coverage gate, GDPR contract check; on `main` the dev image and the
`@mairie360/bff-mairie360-openapi` package). A push to `main` only releases dev (`cicd.yml` stops at `release-dev`).
Staging and prod are manual: `gh workflow run promote-staging.yml -R mairie360/Mairie360_BFF` (main's newest commit) or
`gh workflow run promote-staging.yml -R mairie360/Mairie360_BFF -f sha=SHA` (a given commit), then the same with
`promote-prod.yml` (environments `Staging` / `Prod`). Staging refuses a commit without `dev-<sha>` and a green main
run, and runs the integration (newman), ZAP and k6 stacks on that image; prod refuses one without `staging-<sha>` and
tags the version semantic-release computes for that commit. `cicd.yml`, `promote-staging.yml`, `promote-prod.yml`,
`nightly-gates.yml` and `gdpr-pr.yml` pin the same mairie360/CICD release.

## Shutdown

The binary is PID 1 of the image (no init process): on SIGTERM actix stops accepting connections and drains the
requests in flight for at most `SHUTDOWN_TIMEOUT_SECS` (10 s, lib), then stops. The WebSocket relay closes its sockets
with `1001` (`server shutdown`) on the signal so they do not hold the drain (`tests/message_websocket.rs`). The pod's
`preStop` (5 s) and grace period (30 s) live in `Devops/Deploiment`. No test sends SIGTERM to the real binary.

## Agent dev loop

`./agent_dev.sh` lets an agent run and observe the dev stack from a shell, without attaching to a terminal.
`compose.agent.yml` is the overlay it adds (Postgres on `127.0.0.1:5432`, Redis on `127.0.0.1:6379`, bounded logs).

```bash
./agent_dev.sh up                 # build + start detached, wait for healthy, start `docker compose watch` in the background
./agent_dev.sh wait               # after an edit: block until http://localhost:4000/health answers again (prints the app logs on timeout)
./agent_dev.sh logs bff-mairie360 100        # last 100 log lines (compile errors show up here)
./agent_dev.sh sql "SELECT id, email FROM users LIMIT 5"
./agent_dev.sh redis KEYS '*'
./agent_dev.sh http GET /path     # authenticated call (admin EdDSA JWT, sub=1, signed with the stack's Ed25519 key)
./agent_dev.sh status | restart | down [-v]
```

The loop is: edit, `wait` (the watcher rebuilds the image, so a Rust edit takes a release build), `http`/`sql` to check
the behaviour, `logs` when it fails. The watcher state and the stack's Ed25519 key pair (from `stack_secrets.sh`,
reused until `down -v`) live in `.agent/` (gitignored). It needs no `NODE_AUTH_TOKEN`. Core API runs in the same stack
on port 3000.
