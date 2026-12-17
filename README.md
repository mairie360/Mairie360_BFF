# Mairie360_BFF

Single Backend-for-Frontend of the Mairie360 business front, written in Rust (actix-web): session context and administration, projects, calendar, messaging, e-learning, dashboard and settings, each relayed from its upstream API. It serves no sign-in route: the Login front signs in on the auth service, and this BFF only verifies the session token it receives. It only relays the renewal and the end of a session (`POST /auth/refresh`, `POST /auth/logout`) to the auth service, for the single front that owns the session cookies.

BFF unique du front métier Mairie360, écrit en Rust (actix-web) : contexte de session et administration, projets, calendrier, messagerie, e-learning, tableau de bord et paramètres, chacun relayé depuis son API amont. Il ne sert aucune route de connexion : le front Login se connecte auprès du service d’authentification, et ce BFF ne fait que vérifier le jeton de session qu’il reçoit.

## Documentation

| Language / Langue | Module | Technical / Technique |
| --- | --- | --- |
| English | [Module overview](docs/en/module.md) | [Technical documentation](docs/en/technical.md) |
| Français | [Présentation du module](docs/fr/module.md) | [Documentation technique](docs/fr/technical.md) |

The sections below are a quick reference in English; the French version of the setup, the routes and the checks is in [docs/fr/technical.md](docs/fr/technical.md).

Les sections ci-dessous sont un aide-mémoire en anglais ; leur version française (installation, routes, vérifications) est dans [docs/fr/technical.md](docs/fr/technical.md).

## Quick start

A recent stable Rust toolchain is enough (the images build with the version pinned in `Dockerfile`): the BFF uses no private package.

```bash
cp .env.example .env   # then set JWT_PUBLIC_KEY and the upstream addresses
cargo run
```

The BFF listens on port `4000`: `GET /health` checks the process, `GET /check_apis` its upstreams, `/docs` serves Swagger UI and `/openapi.json` the contract.

Configuration (every upstream is required, there is no `localhost` default, and the BFF does not start without Core's public key):

```dotenv
PORT=4000
CORE_API_URL=http://localhost:3000
PROJECT_API_URL=http://localhost:3000
CALENDAR_API_URL=http://localhost:3000
MESSAGE_API_URL=http://localhost:3000
ELEARNING_API_URL=http://localhost:3000
AUTH_API_URL=http://localhost:3007
JWT_PUBLIC_KEY=<the Ed25519 public key that signs the session tokens (PEM)>
FEATURE_FLAGS=*   # enabled features (names or *); unset = every feature disabled
```

## Routes

The contract is [`contracts/openapi.json`](contracts/openapi.json): it is the source (edited by hand with every route change), served as is at `/openapi.json`, and published on every release as `@mairie360/bff-mairie360-openapi` for the front. It holds 161 operations:

| Module | Paths | Upstream | Operations |
| --- | --- | --- | --- |
| Service and user | `/health`, `/check_apis`, `/me`, `/session/me`, `/user/*`, `/admin/*`, `/search` | Core API, Project API (`/search`: every business API) | 50 |
| Projects | `/projects`, `/projects-page`, `/project-templates`, `/project-groups` | Project API, Core API | 34 |
| Calendar | `/calendar/*` | Calendar API, Core API | 12 |
| Messaging | `/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/business-references`, `/link-suggestions`, `/messaging/*`, `/ws` | Message API, Core, Project and Calendar API | 25 |
| E-learning | `/elearning/*` | E-learning API, Core API | 18 |
| Dashboard | `/dashboard/*` | Core, Project, Calendar, Message and E-learning API (read-only) | 2 |
| Settings | `/settings/*` | Core API | 20 |

The full list, with schemas and statuses, is in Swagger UI (`/docs`).

## Commands

```bash
cargo test           # tests of the whole app, upstreams mocked with wiremock
cargo lint_check     # rustfmt check
cargo check_code     # clippy, warnings are errors
cargo cov_test       # tests + 60 % line coverage gate
cargo open_api       # prints the served contract
```

Docker stacks, one at a time (they need Docker, Node.js on the host for the token signing scripts, and pull access to `ghcr.io/mairie360`):

- `./integration_test.sh`: newman collection against the stack of `docker-compose-integration.yml`
- `./security_test.sh`: OWASP ZAP scan of `/openapi.json` (`docker-compose-security.yml`)
- `./performance_test.sh`: k6 load test (`docker-compose-performance.yml`)
- `./gdpr_marker_test.sh`: GDPR marker check (`docker-compose-gdpr-marker.yml`)
- `./gdpr_simulation_test.sh`: GDPR erasure simulation (`docker-compose-gdpr-simulation.yml`)

CI is the reusable `APIs_cicd.yml` workflow of `mairie360/CICD`, called by `.github/workflows/cicd.yml`.

## Contracts and background / Contrats et compléments

- [CONTRACT.md](CONTRACT.md)
- [contracts/openapi.json](contracts/openapi.json)
