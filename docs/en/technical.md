# Mairie360_BFF — Technical documentation

[Module overview](module.md) · [Français](../fr/technical.md) · [README](../../README.md)

## Architecture and request handling

Rust service on actix-web 4, built on the shared crate `mairie360_bffs_lib` (error envelope, upstream calls, session check, security headers, logs, validation helpers, rate limiter). One module per former BFF lives in `src/routes/<module>/` (`user`, `project`, `calendar`, `message`, `elearning`, `dashboard`, `settings`, `notification`), next to `health` and `check_apis`.

- `src/main.rs`: loads `.env`, installs the logger, runs the startup check (`src/startup.rs`), then listens on `0.0.0.0:PORT`.
- `src/app.rs`: the application. Middlewares, outermost first: request log and `X-Request-Id`, security headers, JSON error envelope of the framework errors (a wrong method answers the JSON 404), trailing slash ignored, JSON body parsing (`src/body.rs`, 100 KiB at most: 413 when larger, 400 when malformed). Then the contract (`/openapi.json`, `/swagger.json`), Swagger UI (`/docs`), the routes, and the JSON 404 `Route not found` for anything else.
- `src/openapi.rs`: embeds `contracts/openapi.json` and serves it as is.
- `src/routes/mod.rs`: mounts every module; the messaging module comes last because its paths are at the root.

Every error is `{ "error": { "code", "message", "details" } }`. An upstream failure becomes: the 4xx the route declares (generic message), a 429 with `Retry-After`, otherwise a 502; the upstream body is never relayed. A validation failure is a 400 `Validation failed` with one `{ path, message }` detail per issue.

## Data and persistence

The BFF has no database or Redis access. Every read and write goes through an upstream API with the caller's session: Core API (identity, sessions, users, roles, groups, services, settings), Project API, Calendar API, Message API and E-learning API. The only in-process state is short read caches (calendar directory) and the rate limiter of the business references.

## Installation and local startup

A recent stable Rust toolchain is enough (the images build with the version pinned in `Dockerfile`); the shared crate comes from crates.io, no token is needed.

```bash
cp .env.example .env   # set JWT_PUBLIC_KEY and the upstream addresses
cargo run
```

`.env` is loaded at startup. The server refuses to start, with one error line naming what is missing, when one of the six upstream addresses is missing or `JWT_PUBLIC_KEY` is unset or invalid: there is no `localhost` default.

```bash
curl --fail --silent --show-error http://localhost:4000/health
```

Swagger UI: `http://localhost:4000/docs`. JSON specification: `/openapi.json`, with `/swagger.json` as an alias. `/health` checks the process; `/check_apis` probes the `/health` of each upstream (5 s each; 200 when all answer, 502 otherwise).

## Configuration

Values below are local examples or described behaviour, not production credentials.

| Variable | Example / default | Purpose |
| --- | --- | --- |
| `PORT` | 4000 | Listening port. |
| `FEATURE_FLAGS` | — (no feature) | Features enabled on the instance, read once at startup: comma-separated feature names (lowercase kebab-case) or `*` for every feature. A disabled feature answers the 404 of an unknown route and its fields leave the answers. The local and test stacks set `*`. |
| `CORE_API_URL`, `PROJECT_API_URL`, `CALENDAR_API_URL`, `MESSAGE_API_URL`, `ELEARNING_API_URL`, `AUTH_API_URL` | `http://core-api:3000` | **Required**, no default. Address of each upstream (scheme optional), read on every call: a route whose upstream address disappears answers 503. |
| `CORE_API_PORT`, ... (`<SERVICE>_PORT`) | 3000 | Port appended when the address has none. |
| `JWT_PUBLIC_KEY` | — | **Required**. Ed25519 public key that signs the session tokens (PEM; several blocks during a rotation, `\n`-escaped line breaks accepted). `JWT_SECRET` is ignored. |
| `LOG_FORMAT`, `LOG_LEVEL` | unset; `info` | `json` or `text` (unset: text on a terminal, JSON otherwise); `debug`, `info`, `warn`, `error`. `NO_COLOR` / `FORCE_COLOR` control the colours. |
| `CALENDAR_TIME_ZONE` | Europe/Paris | Time zone of the calendar (IANA name). |
| `MESSAGE_WS_MAX_MS` | 1800000 | Longest life of a messaging WebSocket (± 10 %). |
| `BUSINESS_REFERENCES_RATE_LIMIT_MAX`, `BUSINESS_REFERENCES_RATE_LIMIT_WINDOW_MS`, `RATE_LIMIT_ENABLED` | unset; `true` | Per-caller limit of `/business-references` and `/link-suggestions`; `RATE_LIMIT_ENABLED=false` turns it off. |
| `TRUST_PROXY` | unset | Proxy hops trusted in `X-Forwarded-For` when that limiter keys on the client address; unset, the TCP peer is used. |
| `MAIRIE_NAME` | unset | Municipality name shown by the dashboard. |

The Express BFF's OpenTelemetry export (`OTEL_*`) was not ported: the Rust BFF exports no traces or metrics.

## Routes and data contract

`contracts/openapi.json` is the source of the contract. It is written by hand (a route, schema or status change edits it in the same commit), embedded in the binary and served as is, printed by `cargo open_api` for the CI, which publishes it as `@mairie360/bff-mairie360-openapi`. It declares `bearerAuth` on every operation except the public ones (`/health`, `/check_apis`, `/calendar/categories`, `/calendar/services`).

Each task of `GET /projects-tasks` and of the `tasks` of `GET /dashboard/bootstrap` carries `assignee`: `{ "id": "user-<n>", "name": "..." }`, or `null` when nobody is assigned (archiving an account unassigns its tasks). The name comes from Project API's `assigned_to_name`; with an API that does not send it yet, `name` is `Inconnu`.

| Module | Paths | Upstream | Operations |
| --- | --- | --- | --- |
| Service and user | `/health`, `/check_apis`, `/me`, `/session/me`, `/user/*`, `/admin/*`, `/search` | Core API, Project API (`/search`: every business API) | 50 |
| Projects | `/projects`, `/projects-page`, `/projects-tasks`, `/project-templates`, `/project-groups` | Project API, Core API | 35 |
| Calendar | `/calendar/*` | Calendar API, Core API | 12 |
| Messaging | `/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/business-references`, `/link-suggestions`, `/messaging/*`, `/ws` | Message API, Core, Project and Calendar API | 25 |
| E-learning | `/elearning/*` | E-learning API, Core API | 18 |
| Dashboard | `/dashboard/*` | Core, Project, Calendar, Message and E-learning API (read-only) | 2 |
| Settings | `/settings/*` | Core API | 20 |
| Notifications | `/notifications`, `/notifications/*` | notification module of the business API (`CORE_API_URL`) | 5 |

Notable behaviours:

- `GET /me` and `GET /session/me` return the identity, groups, roles and modules of the session; `GET /messaging/me` is the messaging profile.
- `GET /search?q=&limit=` asks each business API on its own search path in parallel (1.5 s at most) and answers `{ groups: [{ module, items }], unavailable }`: a module that fails, times out or answers out of contract is listed in `unavailable`; a 401 from any of them is a 401. The search term is never logged.
- `/admin/*` requires an administrator: the `is_admin` flag of the caller's Core API profile, read after the token check (a custom role named "Administrateur" or "admin" is never one); `GET /admin/projects-without-group` also accepts the mayor. `GET /admin/groups` lists every group of the platform (`/api/v1/admin/groups/`, which Core API reserves to administrators), whether or not the administrator is a member; `GET /me` keeps the groups of the caller. `GET /admin/groups` and `/admin/sessions/history` forward `limit` (1 to 500) and `offset` (0 to 1 000 000).
- `GET /ws` relays the real-time WebSocket of Message API: server to client only, pings every 15 s, closed with `1001` after 45 s without a pong, at the end of its lifetime and on shutdown.
- `/notifications` is the bell of every screen (MAIR-1398): a page of the caller's notifications (`limit` 1 to 100, cursor `before`), each with a French `label` and the `href` of the front page that opens its exact object (`/messagerie?conversation=&message=`, `/projets?project=&task=`, `/calendrier?date=&event=`, `/e-learning?course=`, `/parametres?tab=sessions`); `GET /notifications/unread-count` is the badge; `DELETE /notifications/{notificationId}` and `DELETE /notifications` consume (delete) one or all; `GET /notifications/ws` relays the stream of the API through the same relay as `/ws` (`src/realtime.rs`). A notification of a type the BFF does not know is left out.
- `PATCH /elearning/profile` is not served (JSON 404): the profile is edited in the settings.
- `contracts/bff.d.ts` (TypeScript types) is still committed for the front but nothing in this repository regenerates or checks it; after a contract change regenerate it with `npm exec --yes --package=openapi-typescript@7.10.1 -- openapi-typescript contracts/openapi.json --output contracts/bff.d.ts`.

## Session, permissions and errors

Sign-in, second factor, passkey sign-in and password recovery belong to the auth service, which the Login front calls directly: those `/auth/*` routes answer the JSON 404 here. Only the renewal and the end of a session are relayed, for the single front, which owns the session cookies: `POST /auth/refresh` and `POST /auth/logout` take `{ refresh_token }` and answer exactly like the auth service (`/api/v1/sessions/refresh`: 200, new JWT in `Authorization`, rotated `refresh_token` in the body; `/api/v1/auth/logout`: 204), with the caller's `User-Agent`, `X-Forwarded-For` and `X-Real-IP`. The session cookies are host-only, so the session crosses from Login to the business front with a one-time code: Login gets it from the auth service (`/api/v1/auth/session/handoff`), and the business front's server exchanges it with `POST /auth/exchange` (`{ code }`, relayed to `/api/v1/auth/session/exchange`, answered like the renewal; a spent or expired code is a 401). The BFF reads and sets no cookie. There is no public self-registration: accounts are created by administrators through `/admin/users`, which takes an optional `role_id`: the BFF checks the role, creates the account, then grants the role (Guest, which Core already gave, is not a conflict). If the account exists but the grant failed, the answer is a 201 with `role_assigned: false` and the roles the account holds.

The only accepted credential is the `Authorization: Bearer <jwt>` header (cookies and other schemes are ignored). The token is verified locally before any validation or upstream call: EdDSA signature with `JWT_PUBLIC_KEY` (`kid`, issuer `mairie360-core`, audience `mairie360`; HS256 is always refused), expiry and a positive `sub`. A missing, forged or expired token is a 401 without any upstream call; the upstream still checks revocation and archived accounts. Session-bound answers carry `Cache-Control: no-store`. Every answer carries the security headers and an `X-Request-Id`.

## Tests

```bash
cargo test           # every test
cargo lint_check     # rustfmt check
cargo check_code     # clippy, warnings are errors
cargo cov_test       # tests + 60 % line coverage gate
```

The tests in `tests/*.rs` run the whole application and stand for the upstream APIs with `wiremock` servers; every BFF answer they check is validated against the schema of `contracts/openapi.json` (`assert_contract`, JSON Schema 2020-12). `tests/contract_routes.rs` checks that every operation of the contract is routed, `tests/user_token_refusals.rs` that every operation of the user module refuses missing and forged tokens without calling Core, and `tests/integration_collection.rs` that the newman collection covers every operation, asserts something in every request and commits no secret.

## CI/CD and Docker execution

`cicd.yml` calls `mairie360/CICD/.github/workflows/APIs_cicd.yml@v5.16.1` (the Rust APIs' pipeline: audit, clippy, Semgrep / Gitleaks, `cargo open_api`, tests with the coverage gate, GDPR contract check; on `main` the dev image and the contract package). A push to `main` stops after `release-dev`; staging and prod go through the manual `promote-staging.yml` / `promote-prod.yml` workflows.

The `Dockerfile` and `development.Dockerfile` build a static (musl) release binary in `rust:*-alpine` and run it in `alpine` with `curl` (for the stacks' healthchecks) as a non-root user. The binary is PID 1: on SIGTERM it stops accepting connections and drains the requests in flight for at most 10 s.

The Docker stacks test the image named by `IMAGE_REF` (in CI the published `dev-<sha>` image; locally `bff-mairie360:local`, built from `development.Dockerfile` when it is empty). They run the database with its migrations and seeds, Redis, a fake Resend, the auth service (`auth-api`) and the business API (`mairie360-api`, the address of the five business upstreams; `auth-api` is `AUTH_API_URL`), sign their tokens with a fresh Ed25519 key per run (`stack_secrets.sh`, which needs Node.js on the host) and drop their volumes before and after. The local dev stack (`docker-compose.yml`) still runs one image per API, plus the auth service (`auth`, host port 3007).

- `integration_test.sh`: a `newman` service replays `tests/postman/collection.json` against the BFF (`--bail`); once it passes, the WebSocket journey and the passkey journey run. The collection holds working checks (the BFF starts, `/health`, `/check_apis`, `/openapi.json`, the session resolved for the seeded accounts) and the business journeys of every module; journeys that need a real session sign in on the auth service. It is the `integration_tests` gate of the staging promotion and publishes the junit report `newman-reports/newman.xml`.
- `security_test.sh`: OWASP ZAP scans the contract with the run's admin token; every operation must be reached, and protected ones with an answer other than 401/403.
- `performance_test.sh`: k6 runs one handler per operation of the contract (`load-test.js`, `perf/<module>.js`) with strict thresholds (`checks == 100%`, no failed request, no dropped iteration) and a `p(95)` per operation family, over the volume seeded by `init-perf.sql`.

ZAP and k6 run module by module (`scripts/select-modules.sh`, `scripts/module-selection.sh`, `scripts/test-modules.mjs`), only the modules a change calls for unless `TEST_MODULES` names them (a comma or space list, or `all`). The staging promotion runs one job per module, in parallel: `scripts/test-modules.sh zap|k6` prints the modules a run would test (one per line, no `npm ci` needed) and each job runs the script with `TEST_MODULES=<module>`, on its own stack and its own contract cut. **Adding a route** means editing the contract, adding its request to the newman collection and its handler to the k6 file of its module (and `security: []` when it is public).

Split of the tests: the cargo tests cover the routes with mocked upstreams; the newman collection covers the journeys on the real APIs; ZAP and k6 cover security and performance. A bug fix adds its non-regression test at the lowest layer that observes it.

## Logs

Every log is one JSON object per line on stdout (or coloured text on a terminal): `timestamp`, `level`, `target` (`bff-mairie360`), `message`, then the fields.

- One `request completed` line per request: `request_id`, `method`, the matched route pattern (never the query string), `status`, `duration_ms`. `/health` is not logged.
- `request_id` comes from the `X-Request-Id` header when the caller sends a well-formed one, otherwise it is generated; it is answered in `X-Request-Id` and repeated on the other lines of the request.
- Errors are described by type, status, upstream method and path; never a header, a token, a body or a personal value.

## Troubleshooting

- The BFF exits at startup: the error line names the missing upstream address or the invalid `JWT_PUBLIC_KEY`.
- A route answers the JSON 404 `Route not found` although it is in the contract: its feature is not in `FEATURE_FLAGS` (the startup log line `feature flags` lists the enabled ones).
- Every route answers 401 with a valid session: `JWT_PUBLIC_KEY` is not the key that signs the tokens.
- `/admin/*` answers 403: Core API does not flag the caller as an administrator (`is_admin` false: only the system role `Admin` on an active account is one).
- `/check_apis` answers 502: one upstream does not answer its `/health` (the log line names it).

## Repository reference

- [src/main.rs](../../src/main.rs), [src/app.rs](../../src/app.rs), [src/startup.rs](../../src/startup.rs), [src/body.rs](../../src/body.rs), [src/openapi.rs](../../src/openapi.rs)
- [src/routes/](../../src/routes/)
- [tests/](../../tests/)
- [contracts/openapi.json](../../contracts/openapi.json), [contracts/bff.d.ts](../../contracts/bff.d.ts)
- [Cargo.toml](../../Cargo.toml), [.cargo/config.toml](../../.cargo/config.toml)
- [.github/workflows/cicd.yml](../../.github/workflows/cicd.yml)
- [Dockerfile](../../Dockerfile), [docker-compose.yml](../../docker-compose.yml)

Supplements: [CONTRACT.md](../../CONTRACT.md).
