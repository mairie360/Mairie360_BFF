# Mairie360_BFF — Documentation technique

[Présentation du module](module.md) · [English](../en/technical.md) · [README](../../README.md)

## Architecture et traitement des requêtes

Service Rust sur actix-web 4, bâti sur la crate partagée `mairie360_bffs_lib` (enveloppe d’erreur, appels amont, contrôle de session, en-têtes de sécurité, journaux, aides de validation, limiteur de débit). Un module par ancien BFF vit dans `src/routes/<module>/` (`user`, `project`, `calendar`, `message`, `elearning`, `dashboard`, `settings`, `notification`), à côté de `health` et `check_apis`.

- `src/main.rs` : charge `.env`, installe le journal, exécute le contrôle de démarrage (`src/startup.rs`), puis écoute sur `0.0.0.0:PORT`.
- `src/app.rs` : l’application. Middlewares, du plus externe au plus interne : journal des requêtes et `X-Request-Id`, en-têtes de sécurité, enveloppe JSON des erreurs du framework (une mauvaise méthode répond le 404 JSON), barre oblique finale ignorée, lecture du corps JSON (`src/body.rs`, 100 Kio au plus : 413 au-delà, 400 s’il est mal formé). Puis le contrat (`/openapi.json`, `/swagger.json`), Swagger UI (`/docs`), les routes, et le 404 JSON `Route not found` pour tout le reste.
- `src/openapi.rs` : embarque `contracts/openapi.json` et le sert tel quel.
- `src/routes/mod.rs` : monte chaque module ; la messagerie vient en dernier car ses chemins sont à la racine.

Toute erreur a la forme `{ "error": { "code", "message", "details" } }`. Un échec amont devient : le 4xx que la route déclare (message générique), un 429 avec `Retry-After`, sinon un 502 ; le corps amont n’est jamais relayé. Un échec de validation est un 400 `Validation failed` avec un détail `{ path, message }` par problème.

## Données et persistance

Le BFF n’accède ni à une base de données ni à Redis. Toute lecture et toute écriture passent par une API amont avec la session de l’appelant : Core API (identité, sessions, utilisateurs, rôles, groupes, services, paramètres), Project API, Calendar API, Message API et E-learning API. Le seul état en mémoire est fait de caches de lecture courts (annuaire du calendrier) et du limiteur de débit des références métier.

## Installation et lancement local

Une chaîne Rust stable récente suffit (les images utilisent la version fixée dans `Dockerfile`) ; la crate partagée vient de crates.io, aucun jeton n’est nécessaire.

```bash
cp .env.example .env   # renseigner JWT_PUBLIC_KEY et les adresses amont
cargo run
```

`.env` est chargé au démarrage. Le serveur refuse de démarrer, avec une ligne d’erreur nommant ce qui manque, si l’une des six adresses amont manque ou si `JWT_PUBLIC_KEY` est absente ou invalide : il n’y a pas de valeur `localhost` par défaut.

```bash
curl --fail --silent --show-error http://localhost:4000/health
```

Swagger UI : `http://localhost:4000/docs`. Spécification JSON : `/openapi.json`, avec l’alias `/swagger.json`. `/health` vérifie le processus ; `/check_apis` interroge le `/health` de chaque service amont (5 s chacun ; 200 si tous répondent, 502 sinon).

## Configuration

Les valeurs ci-dessous sont des exemples locaux ou des comportements décrits, pas des identifiants de production.

| Variable | Exemple / défaut | Rôle |
| --- | --- | --- |
| `PORT` | 4000 | Port d’écoute. |
| `FEATURE_FLAGS` | — (aucune fonctionnalité) | Fonctionnalités activées sur l’instance, lues une fois au démarrage : noms de fonctionnalités (minuscules, mots séparés par des tirets) séparés par des virgules, ou `*` pour toutes. Une fonctionnalité désactivée répond le 404 d’une route inconnue et ses champs disparaissent des réponses. Les stacks locales et de test mettent `*`. |
| `CORE_API_URL`, `PROJECT_API_URL`, `CALENDAR_API_URL`, `MESSAGE_API_URL`, `ELEARNING_API_URL`, `AUTH_API_URL` | `http://core-api:3000` | **Obligatoires**, sans défaut. Adresse de chaque service amont (schéma facultatif), lue à chaque appel : une route dont l’adresse amont disparaît répond 503. |
| `CORE_API_PORT`, ... (`<SERVICE>_PORT`) | 3000 | Port ajouté quand l’adresse n’en a pas. |
| `JWT_PUBLIC_KEY` | — | **Obligatoire**. Clé publique Ed25519 qui signe les jetons de session (PEM ; plusieurs blocs pendant une rotation, retours à la ligne échappés `\n` acceptés). `JWT_SECRET` est ignoré. |
| `LOG_FORMAT`, `LOG_LEVEL` | non défini ; `info` | `json` ou `text` (non défini : texte sur un terminal, JSON sinon) ; `debug`, `info`, `warn`, `error`. `NO_COLOR` / `FORCE_COLOR` règlent les couleurs. |
| `CALENDAR_TIME_ZONE` | Europe/Paris | Fuseau horaire du calendrier (nom IANA). |
| `MESSAGE_WS_MAX_MS` | 1800000 | Durée de vie maximale d’un WebSocket de messagerie (± 10 %). |
| `BUSINESS_REFERENCES_RATE_LIMIT_MAX`, `BUSINESS_REFERENCES_RATE_LIMIT_WINDOW_MS`, `RATE_LIMIT_ENABLED` | non défini ; `true` | Limite par appelant de `/business-references` et `/link-suggestions` ; `RATE_LIMIT_ENABLED=false` la désactive. |
| `TRUST_PROXY` | non défini | Nombre de proxys de confiance dans `X-Forwarded-For` quand ce limiteur utilise l’adresse du client ; non défini, le pair TCP est retenu. |
| `MAIRIE_NAME` | non défini | Nom de la commune affiché par le tableau de bord. |

L’export OpenTelemetry du BFF Express (`OTEL_*`) n’a pas été porté : le BFF Rust n’exporte ni traces ni métriques.

## Routes et contrat de données

`contracts/openapi.json` est la source du contrat. Il est écrit à la main (une modification de route, de schéma ou de statut le modifie dans le même commit), embarqué dans le binaire et servi tel quel, imprimé par `cargo open_api` pour la CI, qui le publie sous `@mairie360/bff-mairie360-openapi`. Il déclare `bearerAuth` sur toutes les opérations sauf les publiques (`/health`, `/check_apis`, `/calendar/categories`, `/calendar/services`).

Chaque tâche de `GET /projects-tasks` et des `tasks` de `GET /dashboard/bootstrap` porte `assignee` : `{ "id": "user-<n>", "name": "..." }`, ou `null` quand personne n’est assigné (archiver un compte désassigne ses tâches). Le nom vient du champ `assigned_to_name` de Project API ; avec une API qui ne l’envoie pas encore, `name` vaut `Inconnu`.

| Module | Chemins | Service amont | Opérations |
| --- | --- | --- | --- |
| Service et utilisateur | `/health`, `/check_apis`, `/me`, `/session/me`, `/user/*`, `/admin/*`, `/search` | Core API, Project API (`/search` : toutes les API métier) | 50 |
| Projets | `/projects`, `/projects-page`, `/projects-tasks`, `/project-templates`, `/project-groups` | Project API, Core API | 35 |
| Calendrier | `/calendar/*` | Calendar API, Core API | 12 |
| Messagerie | `/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/business-references`, `/link-suggestions`, `/messaging/*`, `/ws` | Message API, Core, Project et Calendar API | 25 |
| E-learning | `/elearning/*` | E-learning API, Core API | 18 |
| Tableau de bord | `/dashboard/*` | Core, Project, Calendar, Message et E-learning API (lecture seule) | 2 |
| Paramètres | `/settings/*` | Core API | 20 |
| Notifications | `/notifications`, `/notifications/*` | module de notification de l’API métier (`CORE_API_URL`) | 5 |

Comportements notables :

- `GET /me` et `GET /session/me` renvoient l’identité, les groupes, les rôles et les modules de la session ; `GET /messaging/me` est le profil de messagerie.
- `GET /search?q=&limit=` interroge en parallèle chaque API métier sur son propre chemin de recherche (1,5 s au plus) et répond `{ groups: [{ module, items }], unavailable }` : un module en échec, hors délai ou hors contrat est listé dans `unavailable` ; un 401 de l’un d’eux est un 401. Le terme recherché n’est jamais journalisé.
- `/admin/*` exige un administrateur : l’indicateur `is_admin` du profil Core API de l’appelant, lu après le contrôle du jeton (un rôle personnalisé nommé « Administrateur » ou « admin » n’en est jamais un) ; `GET /admin/projects-without-group` accepte aussi le maire. `GET /admin/groups` liste tous les groupes de la plateforme (`/api/v1/admin/groups/`, que Core API réserve aux administrateurs), que l’administrateur en soit membre ou non ; `GET /me` garde les groupes de l’appelant. `GET /admin/groups` et `/admin/sessions/history` transmettent `limit` (1 à 500) et `offset` (0 à 1 000 000).
- `/notifications` est la cloche de chaque écran (MAIR-1398) : une page des notifications de l’appelant (`limit` de 1 à 100, curseur `before`), chacune avec une phrase en français (`label`) et le lien (`href`) de la page du front qui ouvre l’objet exact (`/messagerie?conversation=&message=`, `/projets?project=&task=`, `/calendrier?date=&event=`, `/e-learning?course=`, `/parametres?tab=sessions`) ; `GET /notifications/unread-count` donne le compteur ; `DELETE /notifications/{notificationId}` et `DELETE /notifications` consomment (suppriment) une notification ou toutes ; `GET /notifications/ws` relaie le flux de l’API par le même relais que `/ws` (`src/realtime.rs`). Une notification d’un type que le BFF ne connaît pas est laissée de côté.
- `GET /ws` relaie le WebSocket temps réel de Message API : du serveur vers le client uniquement, ping toutes les 15 s, fermeture en `1001` après 45 s sans pong, à la fin de sa durée de vie et à l’arrêt.
- `PATCH /elearning/profile` n’est pas servi (404 JSON) : le profil se modifie dans les paramètres.
- `contracts/bff.d.ts` (types TypeScript) reste versionné pour le front, mais plus rien dans ce dépôt ne le régénère ni ne le vérifie ; après une modification du contrat, le régénérer avec `npm exec --yes --package=openapi-typescript@7.10.1 -- openapi-typescript contracts/openapi.json --output contracts/bff.d.ts`.

## Session, permissions et erreurs

Connexion, second facteur, connexion par passkey et récupération du mot de passe relèvent du service d’authentification, que le front Login appelle directement : ces routes `/auth/*` répondent ici le 404 JSON. Seuls le renouvellement et la fin d’une session sont relayés, pour le front unique, qui détient les cookies de session : `POST /auth/refresh` et `POST /auth/logout` prennent `{ refresh_token }` et répondent exactement comme le service d’authentification (`/api/v1/sessions/refresh` : 200, nouveau JWT dans `Authorization`, `refresh_token` renouvelé dans le corps ; `/api/v1/auth/logout` : 204), avec le `User-Agent`, le `X-Forwarded-For` et le `X-Real-IP` de l’appelant. Les cookies de session sont host-only : la session passe de Login au front métier par un code à usage unique, que Login obtient du service d’authentification (`/api/v1/auth/session/handoff`) et que le serveur du front métier échange par `POST /auth/exchange` (`{ code }`, relayé vers `/api/v1/auth/session/exchange`, réponse identique au renouvellement ; un code déjà utilisé ou expiré donne un 401). Le BFF ne lit et ne pose aucun cookie. Il n’y a pas d’inscription publique : les comptes sont créés par les administrateurs via `/admin/users`, qui accepte un `role_id` optionnel : le BFF vérifie le rôle, crée le compte, puis lui attribue le rôle (Guest, que Core a déjà donné, n’est pas un conflit). Si le compte existe mais que l’attribution a échoué, la réponse est un 201 avec `role_assigned: false` et les rôles du compte.

Le seul identifiant accepté est l’en-tête `Authorization: Bearer <jwt>` (les cookies et autres schémas sont ignorés). Le jeton est vérifié localement avant toute validation ou tout appel amont : signature EdDSA avec `JWT_PUBLIC_KEY` (`kid`, émetteur `mairie360-core`, audience `mairie360` ; HS256 est toujours refusé), expiration et `sub` positif. Un jeton absent, falsifié ou expiré donne un 401 sans aucun appel amont ; le service amont vérifie encore la révocation et les comptes archivés. Les réponses liées à la session portent `Cache-Control: no-store`. Chaque réponse porte les en-têtes de sécurité et un `X-Request-Id`.

## Tests

```bash
cargo test           # tous les tests
cargo lint_check     # vérification rustfmt
cargo check_code     # clippy, avertissements bloquants
cargo cov_test       # tests + seuil de couverture de 60 % des lignes
```

Les tests de `tests/*.rs` exécutent l’application entière et remplacent les API amont par des serveurs `wiremock` ; chaque réponse du BFF qu’ils vérifient est validée contre le schéma de `contracts/openapi.json` (`assert_contract`, JSON Schema 2020-12). `tests/contract_routes.rs` vérifie que chaque opération du contrat est routée, `tests/user_token_refusals.rs` que chaque opération du module utilisateur refuse les jetons absents ou falsifiés sans appeler Core, et `tests/integration_collection.rs` que la collection newman couvre chaque opération, vérifie quelque chose dans chaque requête et ne contient aucun secret.

## CI/CD et exécution Docker

`cicd.yml` appelle `mairie360/CICD/.github/workflows/APIs_cicd.yml@v5.16.1` (la chaîne des API Rust : audit, clippy, Semgrep / Gitleaks, `cargo open_api`, tests avec seuil de couverture, contrôle RGPD du contrat ; sur `main`, l’image dev et le paquet du contrat). Un push sur `main` s’arrête après `release-dev` ; staging et prod passent par les workflows manuels `promote-staging.yml` / `promote-prod.yml`.

`Dockerfile` et `development.Dockerfile` compilent un binaire release statique (musl) dans `rust:*-alpine` et l’exécutent dans `alpine` avec `curl` (pour les healthchecks des stacks), sous un utilisateur non root. Le binaire est le PID 1 : sur SIGTERM, il cesse d’accepter des connexions et termine les requêtes en cours pendant 10 s au plus.

Les stacks Docker testent l’image désignée par `IMAGE_REF` (en CI, l’image `dev-<sha>` publiée ; en local, `bff-mairie360:local`, construite depuis `development.Dockerfile` quand elle est vide). Elles lancent la base avec ses migrations et ses données de test, Redis, un faux Resend, le service d’authentification (`auth-api`) et l’API métier (`mairie360-api`, adresse des cinq services amont métier ; `auth-api` est `AUTH_API_URL`), signent leurs jetons avec une clé Ed25519 neuve à chaque exécution (`stack_secrets.sh`, qui a besoin de Node.js sur la machine) et suppriment leurs volumes avant et après. La stack de développement (`docker-compose.yml`) lance encore une image par API, plus le service d’authentification (`auth`, port hôte 3007).

- `integration_test.sh` : un service `newman` rejoue `tests/postman/collection.json` contre le BFF (`--bail`) ; s’il réussit, le parcours WebSocket puis le parcours clé d’accès s’exécutent. La collection contient les vérifications de fonctionnement (le BFF démarre, `/health`, `/check_apis`, `/openapi.json`, la session résolue pour les comptes de test) et les parcours métier de chaque module ; les parcours qui ont besoin d’une vraie session se connectent auprès du service d’authentification. C’est la porte `integration_tests` de la promotion en staging ; elle publie le rapport junit `newman-reports/newman.xml`.
- `security_test.sh` : OWASP ZAP parcourt le contrat avec le jeton administrateur de l’exécution ; chaque opération doit être atteinte, et les opérations protégées avec une réponse autre que 401/403.
- `performance_test.sh` : k6 exécute un gestionnaire par opération du contrat (`load-test.js`, `perf/<module>.js`) avec des seuils stricts (`checks == 100%`, aucune requête en échec, aucune itération abandonnée) et un `p(95)` par famille d’opérations, sur le volume créé par `init-perf.sql`.

ZAP et k6 s’exécutent module par module (`scripts/select-modules.sh`, `scripts/module-selection.sh`, `scripts/test-modules.mjs`), uniquement pour les modules concernés par une modification, sauf si `TEST_MODULES` les nomme (une liste séparée par des virgules ou des espaces, ou `all`). La promotion en staging lance un job par module, en parallèle : `scripts/test-modules.sh zap|k6` affiche les modules qu’une exécution testerait (un par ligne, sans `npm ci`) et chaque job lance le script avec `TEST_MODULES=<module>`, sur sa propre stack et son propre découpage du contrat. **Ajouter une route** implique de modifier le contrat, d’ajouter sa requête à la collection newman et son gestionnaire au fichier k6 de son module (et `security: []` si elle est publique).

Répartition des tests : les tests cargo couvrent les routes avec des services amont simulés ; la collection newman couvre les parcours sur les vraies API ; ZAP et k6 couvrent la sécurité et les performances. Une correction de bug ajoute son test de non-régression à la couche la plus basse qui l’observe.

## Journaux

Chaque journal est un objet JSON par ligne sur la sortie standard (ou du texte coloré sur un terminal) : `timestamp`, `level`, `target` (`bff-mairie360`), `message`, puis les champs.

- Une ligne `request completed` par requête : `request_id`, `method`, le motif de la route reconnue (jamais la chaîne de requête), `status`, `duration_ms`. `/health` n’est pas journalisé.
- `request_id` reprend l’en-tête `X-Request-Id` quand l’appelant en envoie un bien formé, sinon il est généré ; il est renvoyé dans `X-Request-Id` et répété sur les autres lignes de la requête.
- Les erreurs sont décrites par type, statut, méthode et chemin amont ; jamais un en-tête, un jeton, un corps ni une valeur personnelle.

## Dépannage

- Le BFF s’arrête au démarrage : la ligne d’erreur nomme l’adresse amont manquante ou la `JWT_PUBLIC_KEY` invalide.
- Une route répond le 404 JSON `Route not found` alors qu’elle est dans le contrat : sa fonctionnalité n’est pas dans `FEATURE_FLAGS` (la ligne de démarrage `feature flags` liste celles activées).
- Toutes les routes répondent 401 avec une session valide : `JWT_PUBLIC_KEY` n’est pas la clé qui signe les jetons.
- `/admin/*` répond 403 : Core API n’indique pas l’appelant comme administrateur (`is_admin` faux : seul le rôle système `Admin` d’un compte actif en est un).
- `/check_apis` répond 502 : un service amont ne répond pas sur son `/health` (la ligne de journal le nomme).

## Références du dépôt

- [src/main.rs](../../src/main.rs), [src/app.rs](../../src/app.rs), [src/startup.rs](../../src/startup.rs), [src/body.rs](../../src/body.rs), [src/openapi.rs](../../src/openapi.rs)
- [src/routes/](../../src/routes/)
- [tests/](../../tests/)
- [contracts/openapi.json](../../contracts/openapi.json), [contracts/bff.d.ts](../../contracts/bff.d.ts)
- [Cargo.toml](../../Cargo.toml), [.cargo/config.toml](../../.cargo/config.toml)
- [.github/workflows/cicd.yml](../../.github/workflows/cicd.yml)
- [Dockerfile](../../Dockerfile), [docker-compose.yml](../../docker-compose.yml)

Compléments : [CONTRACT.md](../../CONTRACT.md).
