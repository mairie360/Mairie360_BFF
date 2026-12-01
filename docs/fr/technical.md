# Mairie360_BFF — Documentation technique

[Présentation du module](module.md) · [English](../en/technical.md) · [README](../../README.md)

## Architecture et traitement des requêtes

Serveur Express 5.2.1 écrit en TypeScript. Les schémas Zod et leur registre OpenAPI décrivent les objets échangés; les routeurs adaptent les services amont aux besoins des interfaces.

Les routeurs `session`, `user`, `admin` et `search` sont montés dans `src/app.ts`, qui exporte l’application Express ; `src/index.ts` est le point d’entrée (`.env`, contrôle au démarrage, `listen`). La validation, le traitement des erreurs amont, `/check_apis`, les en-têtes de sécurité et les limiteurs de débit viennent de `@mairie360/bffs-lib`. `src/clients/coreClient.ts` normalise l’adresse de Core et fournit son client généré. Les adaptateurs conservent les réponses Core; les schémas d’administration fixent notamment les enveloppes de listes et de groupes.

## Données et persistance

Core API fournit l’identité, les sessions, les utilisateurs, les rôles et les groupes : le BFF n’accède ni à une base de données ni à Redis, et toute lecture ou écriture passe par Core API.

Les fonctions de supervision, sauvegarde, journaux applicatifs et politique système décrites dans les besoins d’administration ne sont pas garanties par ce contrat.

## Installation et lancement local

Utiliser Node.js 26.13.1 (comme les jobs CI et les images) pour reproduire le job de contrats et npm avec le fichier de verrouillage versionné. Les versions des autres jobs et de Docker sont précisées plus bas.

Les dépendances privées `@mairie360/*` nécessitent un accès GitHub Packages. Configurer `NODE_AUTH_TOKEN` dans l’environnement avec un jeton autorisé à lire ces packages, conformément à `.npmrc`. Ne pas enregistrer la valeur dans Git.

```bash
npm ci
```

Créer `.env` à la racine. Exemple de configuration HTTP locale à adapter aux services démarrés:

```dotenv
PORT=4000
CORE_API_URL=http://localhost:3000
JWT_PUBLIC_KEY=<la clé publique du Core API local (PEM)>
```

`.env` est chargé par la première ligne de `src/index.ts` (`import 'dotenv/config'`), avant tout autre module. Le serveur refuse de démarrer (une erreur nommant chaque variable manquante) si `CORE_API_URL` est absent ou invalide ou si `JWT_PUBLIC_KEY` n’est pas définie (bffs-lib >= 3 ignore `JWT_SECRET`) : il n’y a aucune valeur par défaut `localhost`.

Le BFF n’a besoin ni de base de données ni de Redis : tout passe par Core API. Les variables et les éventuels secrets listés ci-dessous restent à fournir; l’exemple HTTP ne prépare pas de données.

```bash
npm run start
```

`PORT` est optionnel; le repli de `src/index.ts` est `4000`.

Vérifier le processus puis consulter la documentation interactive:

```bash
curl --fail --silent --show-error http://localhost:4000/health
```

Interface Swagger: `http://localhost:4000/docs`. Spécification JSON: `/openapi.json`, avec l’alias `/swagger.json`. `/health` vérifie le processus; `/check_apis` est un diagnostic distinct des dépendances.

## Configuration

Les valeurs ci-dessous sont des exemples locaux ou des comportements explicitement indiqués, pas des identifiants de production.

| Variable ou priorité | Exemple / repli indiqué | Rôle |
| --- | --- | --- |
| `PORT` | 4000 | Port de cet exemple local. |
| `CORE_API_URL` | http://core-api:3000 | **Obligatoire**, sans valeur par défaut. Adresse de Core (schéma facultatif, `http` par défaut), relue à chaque appel : le serveur ne démarre pas sans elle, et une route qui appelle Core répond 503 si elle disparaît. |
| `CORE_API_PORT` | 3000 | Port ajouté si l’adresse ne contient pas de port. |
| `PROJECT_API_URL`, `CALENDAR_API_URL`, `MESSAGE_API_URL`, `ELEARNING_API_URL` (+ `*_PORT` facultatif) | http://project-api:3001 | API métier lues par `GET /search` seulement, à chaque appel : facultatives au démarrage, un module dont l’adresse manque est listé dans `unavailable`. |
| `PROJECT_API_URL` | http://project-api:3001 | Adresse de Project API, relue à chaque appel par le module projets et `GET /admin/projects-without-group`. Obligatoire : le BFF ne démarre pas sans elle. |
| `PROJECT_API_PORT` | 3001 | Port ajouté quand l’adresse n’en a pas. |
| `CALENDAR_API_URL` | http://calendar-api:3002 | Adresse de Calendar API, relue à chaque appel par le module calendrier. Obligatoire : le BFF ne démarre pas sans elle. |
| `MESSAGE_API_URL` | http://message-api:3003 | Adresse de Message API, relue à chaque appel par le module messagerie et le relais WebSocket. Obligatoire : le BFF ne démarre pas sans elle. |
| `ELEARNING_API_URL` | http://elearning-api:3006 | Adresse de E-learning API, relue à chaque appel par le module e-learning. Obligatoire : le BFF ne démarre pas sans elle. |
| `JWT_PUBLIC_KEY` | — | **Obligatoire** pour vérifier les jetons EdDSA de Core (MAIR-680 ; bffs-lib >= 3 refuse les jetons HS256 et ignore `JWT_SECRET`) : clé publique Ed25519 de Core (PEM ; plusieurs blocs pendant une rotation, retours à la ligne échappés en `\n` acceptés). Les jetons de session sont vérifiés localement avec elle (EdDSA, `kid`, `iss`, `aud`) ; le serveur ne démarre pas sans elle (503 sur `/admin/*` si elle disparaît). |
| `TRUST_PROXY` | non défini (aucun proxy de confiance) | `trust proxy` d’Express: nombre de sauts (`1`), `true`, ou adresses/sous-réseaux de confiance (`loopback, 10.0.0.0/8`). À définir derrière l’ingress pour que les limites s’appliquent par client et non par proxy; tant qu’elle n’est pas définie, la limite par IP est désactivée (avertissement au démarrage). |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | non défini (télémétrie désactivée) | Collecteur OpenTelemetry de l’instance, par ex. `http://otel-collector:4318` : les traces et les métriques HTTP y sont exportées en OTLP (MAIR-504). Seuls la méthode, le statut, la route paramétrée et l’hôte appelé sortent du BFF, jamais une URL, une query string, un en-tête, un identifiant ou une IP. |
| `OTEL_SERVICE_NAME`, `OTEL_RESOURCE_ATTRIBUTES` | `bff-mairie360` ; non défini | Remplacent le nom du service ; attributs de ressource supplémentaires comme `service.version=<tag de l’image>,deployment.environment.name=prod`. `OTEL_SDK_DISABLED=true` désactive la télémétrie. |

## Routes et contrat de données

Inventaire extrait de `contracts/openapi.json`. Les paramètres entre accolades sont remplacés par des identifiants réels. Les types détaillés, champs requis, réponses et exemples éventuels sont définis dans ce contrat; les statuts du tableau sont ceux déclarés, sans prétendre lister toutes les erreurs de transport ou de validation.

| Méthode | Chemin | Corps déclaré | Statuts déclarés |
| --- | --- | --- | --- |
| GET | `/health` | — | 200 |
| GET | `/check_apis` | — | 200, 502 |
| GET | `/user/{userId}/about` | — | 200, 400, 401, 404, 500, 502 |
| GET | `/admin/users` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/admin/users` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| PATCH | `/admin/users/{userId}` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/users/{userId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| POST | `/admin/users/{userId}/roles` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/users/{userId}/roles/{roleId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/users/{userId}/sessions` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| DELETE | `/admin/users/{userId}/sessions` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/users/{userId}/sessions/{sessionId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| POST | `/admin/users/{userId}/suspend` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| PUT | `/admin/users/{userId}/service` | `AdminUserServiceBody` | 200, 201, 204, 400, 401, 403, 404, 429, 500, 502, 503 |
| GET | `/admin/services` | — | 200, 201, 204, 400, 401, 403, 404, 429, 500, 502, 503 |
| POST | `/admin/services` | `AdminServiceWriteBody` | 200, 201, 204, 400, 401, 403, 404, 409, 429, 500, 502, 503 |
| PATCH | `/admin/services/{serviceId}` | `AdminServiceRenameBody` | 200, 201, 204, 400, 401, 403, 404, 409, 429, 500, 502, 503 |
| DELETE | `/admin/services/{serviceId}` | — | 200, 201, 204, 400, 401, 403, 404, 429, 500, 502, 503 |
| POST | `/admin/users/{userId}/reactivate` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/projects-without-group` | — | 200, 401, 403, 429, 500, 502, 503 |
| GET | `/admin/roles` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/admin/roles` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| PUT | `/admin/roles/{roleId}` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| PATCH | `/admin/roles/{roleId}` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/roles/{roleId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/groups` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/admin/groups` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/groups/{groupId}` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| PATCH | `/admin/groups/{groupId}` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/groups/{groupId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/groups/{groupId}/users` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/admin/groups/{groupId}/users` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| DELETE | `/admin/groups/{groupId}/users/{userId}` | — | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/sessions` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| GET | `/admin/sessions/history` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/admin/sessions/revoke` | application/json | 200, 201, 204, 400, 401, 403, 404, 409, 500, 502 |
| GET | `/admin/security-alerts` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| GET | `/admin/users/{userId}/connection-logs` | — | 200, 201, 204, 400, 401, 403, 404, 500, 502 |
| POST | `/user/me/sessions/report` | `ReportSessionView` | 200, 400, 401, 429, 500, 502, 503 |
| GET | `/user/me/security-alert` | — | 200, 204, 401, 429, 500, 502, 503 |
| POST | `/user/me/security-alert/{alertId}/acknowledge` | — | 204, 400, 401, 404, 429, 500, 502, 503 |
| GET | `/me` | — | 200, 401, 502 |
| GET | `/session/me` | — | 200, 401, 502 |
| GET | `/search` | — | 200, 400, 401, 500, 503 |

Recherche globale de l’en-tête partagé : `GET /search?q=&limit=` (`q` de 2 à 100 caractères une fois rogné, `limit` de 1 à 20, 8 par défaut) est servie par `globalSearchHandler` de `@mairie360/bffs-lib`. Elle interroge en parallèle `GET /api/v1/search` des cinq API métier avec la session de l’appelant (Core API pour les agents, puis Project, Calendar, Message et E-learning API, via `CORE_API_URL`, `PROJECT_API_URL`, `CALENDAR_API_URL`, `MESSAGE_API_URL`, `ELEARNING_API_URL`), jamais un autre BFF, et répond `{ groups: [{ module, items }], unavailable }` : un module dont l’API échoue, dépasse le délai ou n’est pas configurée est listé dans `unavailable` au lieu de faire échouer la recherche, et une session refusée par une API donne un 401. Rien n’est stocké ni journalisé, hormis les modules indisponibles.

`GET /admin/groups` et `GET /admin/sessions/history` renvoient une page de la liste de Core, choisie par le front avec `limit` (1 à 500) et `offset` (0 à 1000000), les bornes de Core API : une valeur hors bornes donne un 400, et sans eux Core renvoie ses 100 premiers éléments. Les vérifications faites par le BFF lui-même (les groupes de `/me`, la lecture des membres avant d'ajouter ou de retirer un membre d'un groupe) lisent la plus grande page de Core, 500 éléments.



Sessions volées (MAIR-773) : les proxys des fronts signalent l’usage d’une session depuis un autre appareil avec `POST /user/me/sessions/report` (`level` = `certain` / `possible` / `ip_change`, `ip_address`, `device_info`), relayé à Core avec la session : `certain` et `possible` la ferment (`revoked: true`) et préviennent l’agent et les administrateurs. `GET /user/me/security-alert` renvoie la dernière alerte non lue de l’agent (`204` s’il n’y en a pas) et `POST /user/me/security-alert/{alertId}/acknowledge` la marque lue, pour l’écran « Activité inhabituelle » de Login. `GET /admin/security-alerts` (30 jours, avec l’agent) et `GET /admin/users/{userId}/connection-logs` (100 dernières lignes) alimentent l’onglet Sécurité de l’administration.

L’administration V2 (MAIR-584, MAIR-904) : `GET /admin/users` accepte aussi `account_status` (`active`, `invited`, `inactive` = archivé, `suspended`), `role_id` et `sort` (`name`, `-name`), transmis à Core, et chaque ligne porte `account_status`, `active_sessions` (sessions ouvertes), `last_login_at` et `two_factor` (`methods`, `last_verified_at`, jamais un secret). `GET /admin/users/{userId}/sessions` renvoie les 100 dernières sessions de l’utilisateur (lues dans sa fiche Core), `DELETE /admin/users/{userId}/sessions[/{sessionId}]` le déconnecte de tous ses appareils ou d’un seul, `POST /admin/users/{userId}/suspend` / `reactivate` suspendent le compte (sessions fermées, connexion refusée) et lèvent la suspension ; Core refuse son propre compte avec un 409.

Modules des rôles, services et couleurs des groupes (MAIR-916, MAIR-923) : les écritures de rôle acceptent `modules` (`dashboard`, `projects`, `calendar`, `messages`, `training`, `admin`, `settings`), `GET /admin/roles` les renvoie et `GET /me` / `/session/me` répondent les `modules` de la session pour la navigation partagée. `GET` / `POST /admin/services`, `PATCH` / `DELETE /admin/services/{serviceId}` gèrent les services de la mairie (nom unique, 409), `PUT /admin/users/{userId}/service` rattache un agent à l’un d’eux (`service_id`, `null` le détache) ; les lignes de l’administration portent `service`. Les groupes prennent une `color` de la palette de la charte (`blue`, `teal`, `green`, `orange`, `purple`, `pink`, `neutral`, `null` = couleur par défaut) et répondent `project_count`.

## Session, permissions et erreurs


## Synchronisation et vérifications

```bash
npm run contracts:generate
npm run contracts:check
npm test -- --runInBand
npm run lint
npm run build
```

Ce BFF ne sert aucune route `/auth/*` (elles répondent le 404 JSON) : la connexion, le rafraîchissement, la déconnexion et la récupération de mot de passe relèvent du service d’authentification, que le front Login appelle directement. Il n’existe pas d’inscription publique : les comptes sont créés par les administrateurs via `/admin/users`. Le module projets (`/projects`, `/projects-page`, `/project-templates`, `/project-groups`) appelle Project API (`PROJECT_API_URL`, obligatoire au démarrage) ; `GET /admin/projects-without-group` le lit en interne, aucun BFF n’en appelle un autre. Le module calendrier (`/calendar`) appelle Calendar API (`CALENDAR_API_URL`, obligatoire au démarrage) et l’annuaire de Core. Le module messagerie (`/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/messaging/*`, `/ws`) appelle Message API (`MESSAGE_API_URL`, obligatoire au démarrage) ; sa route de profil est `GET /messaging/me`, `GET /me` restant la route de session. Le module e-learning (`/elearning/*`) appelle E-learning API (`ELEARNING_API_URL`, obligatoire au démarrage). Le module tableau de bord (`/dashboard/*`) agrège les API métier en lecture seule ; `MAIRIE_NAME` (facultatif) nomme la commune dans sa réponse. Le module paramètres (`/settings/*`) sert le profil, les préférences et la sécurité de l’agent (second facteur, passkeys, sessions, mot de passe) via Core API. Le seul identifiant accepté est l’en-tête `Authorization: Bearer <jwt>`, vérifié localement avec `JWT_PUBLIC_KEY` avant tout appel amont.

Les tests de `tests/user.upstream-mocks.test.ts` exécutent toute l'application et le vrai client Core API contre un mock HTTP local piloté par le contrat Core API, reconstruit depuis le paquet `@mairie360/mairie360-api-openapi` installé (types orval, version épinglée dans `package.json`): chaque requête (chemin, paramètres, corps JSON) et chaque réponse de succès simulée est validée contre ce contrat, et chaque réponse du BFF contre `contracts/openapi.json`. Monter la version du paquet suffit à tester le nouveau contrat; les statuts d'erreur ne sont pas typés par orval et sont simulés explicitement. Les repositories PostgreSQL et Redis restent simulés par `jest.mock`. Les routes servies par Core API v1.1.1 mais absentes du contrat publié sont listées, avec leur justification, dans `tests/support/core-fixtures.ts`.

`contracts:generate` exporte le registre runtime dans `contracts/openapi.json` et régénère `contracts/bff.d.ts`. `contracts:check` échoue si le contrat ou les types sont périmés. Exécuter ensuite `npm run contracts:sync` dans chaque web service associé et livrer les modifications de contrat ensemble.

Le générateur de types est fixé à `openapi-typescript@7.10.1` dans `scripts/contracts.mjs` et s’exécute via npm. Pour une modification uniquement documentaire, vérifier les liens, l’exactitude des deux langues et `git diff --check`; ne pas régénérer les contrats sans modification de leur source.

## CI/CD et exécution Docker

Le job `contracts.yml` utilise Node.js 26.13.1, `actions/checkout@v7` et `actions/setup-node@v7`. Il s’exécute sur push, pull request et lancement manuel; il installe avec `npm ci`, contrôle les contrats et lance les tests dédiés.

`cicd.yml` appelle `mairie360/CICD/.github/workflows/BFFs-cicd.yml@v5.16.1`, avec `cicd_version: v5.16.1` et `node_version: "26.13.1"`. Les étapes réutilisables et les environnements GitHub déterminent les contrôles, publications et déploiements effectifs. Un push sur `main` s’arrête après `release-dev` ; staging et prod passent par les workflows manuels `promote-staging.yml` / `promote-prod.yml` (MAIR-494).

Le `Dockerfile` (construction et exécution) et `development.Dockerfile` utilisent `node:26.13.1-alpine` épinglé par digest, la même version de Node.js que les jobs CI ; la commande de l’image de production est `["node", "dist/index.js"]` (les paquets `@mairie360/*-openapi` sont intégrés au bundle par esbuild, rien n’est compilé à l’exécution) et l’image de développement lance `npm run start` (`tsx watch`).

`integration_test.sh` (MAIR-262) lance la stack de `docker-compose-integration.yml`: l’image publiée de Core API, la base avec ses migrations et `init-test.sql`, Redis, le faux Resend, l’image du BFF sous test et un service `newman` qui rejoue `tests/postman/collection.json` (environnement `tests/postman/environment.json`) contre le BFF avec `--bail`. Son code de sortie est celui de newman. La collection contient des vérifications de fonctionnement (le BFF démarre, `/health`, `/check_apis`, `/openapi.json`, la session résolue auprès de Core API pour l’Admin et l’agent seedés) et les parcours métier du cycle de vie d’un compte (création par un administrateur, première connexion avec changement de mot de passe, connexion par cookies seulement, refresh avec rotation, rôles, groupes, sessions, réinitialisation du mot de passe par e-mail via le journal du faux Resend (un administrateur ne peut pas changer un mot de passe : l’ancienne route d’administration répond 404), déconnexion, suppression). Les comptes seedés sont incarnés par des JWT EdDSA que `integration_test.sh` signe comme Core avec la clé Ed25519 du run (`stack_secrets.sh`, MAIR-680) et passe par `--env-var` ; la collection vérifie qu’un jeton HS256 et un jeton signé avec une autre clé sont refusés. L’environnement commité ne contient ni clé ni jeton. En CI cette stack est la porte `integration_tests` de la promotion staging: elle bloque la promotion en cas d’échec et publie le rapport junit (`newman-reports/newman.xml`) en résumé de job et en artefact. Le test jest `tests/integration-collection.test.ts` vérifie que chaque opération de `contracts/openapi.json` a une requête dans la collection et que chaque requête vérifie quelque chose.

Répartition des tests: jest couvre les routes avec un Core API simulé (tests unitaires, tests upstream-mock contre le contrat installé, refus de jetons); la collection newman couvre les parcours sur un vrai Core API; ZAP et k6 couvrent la sécurité et la performance. Une correction de bug ajoute son test de non-régression au niveau le plus bas qui l’observe (jest d’abord, la collection quand seul un vrai Core le montre).

`security_test.sh` et `performance_test.sh` testent l’image désignée par `IMAGE_REF`: en CI, `release-dev` publie l’image `dev-<sha>`, et `promote-staging.yml` lance les deux tests sur cette image avant que ce même artefact soit promu en staging puis en prod (MAIR-494). Quand `IMAGE_REF` est vide (usage local), ils construisent d’abord `bff-mairie360:local` depuis `development.Dockerfile`, ce qui demande `NODE_AUTH_TOKEN` et `./.npmrc`.

`security_test.sh` lance la stack OWASP ZAP de `docker-compose-security.yml`: ZAP rejoue chaque opération de `/openapi.json` avec le JWT admin du run (`ADMIN_JWT`, `sub=1`, EdDSA signé par `stack_secrets.sh` avec la clé du run, MAIR-680) et remplit corps et paramètres de chemin avec les exemples du contrat. `init-test.sql` crée les ressources que ces exemples désignent (utilisateurs 1, 2, 10, 11, 42, rôles et groupes 10 et 11, deux sessions); garder exemples et seed alignés en ajoutant une route.

Les deux stacks portent la gate de couverture OpenAPI de `mairie360/CICD` (`tests/zap/zap_hooks.py`, `tests/k6/coverage.js`), extraite dans `cicd-repo/` par les jobs CI et clonée au même endroit par les scripts au `cicd_version` épinglé (`CICD_VERSION` le remplace). Après le scan, le hook ZAP échoue si une opération du contrat n’a jamais été atteinte, ou si une opération qui exige `bearerAuth` n’a reçu que des 401/403 ; les opérations publiques déclarent `security: []` dans leur `registerPath`. `load-test.js` contient un handler par opération de `contracts/openapi.json` : k6 s’arrête à l’init s’il en manque un et échoue sur le seuil `operations_uncovered` si un handler n’envoie pas sa requête. **Ajouter une route implique d’ajouter son handler dans `load-test.js`** (et `security: []` si elle est publique).

`load-test.js` lance deux scénarios. `crud` (2 VUs) appelle chaque handler une fois par itération, écritures comprises, sous forme d’un scénario admin autonome qui supprime ce qu’il crée. `reads` (jusqu’à 20 VUs) ne rejoue que les handlers GET sur les fixtures de `init-test.sql`. Chaque opération a un seuil `p(95)` fixé par sa famille : 50 ms pour `/health`, 150 ms pour `/check_apis`, 500 ms pour les lectures, 800 ms pour `/auth/*` et les écritures admin ; `http_req_failed` doit rester sous 1 %.

Avant un lancement Docker, vérifier les variables de service, les secrets de build et les réseaux dans les fichiers du dépôt. Une CI verte valide ses jobs; elle ne prouve pas la disponibilité des services métier dans un environnement distant.

## Journaux

Chaque journal est un objet JSON par ligne sur la sortie standard (MAIR-531, `createLogger` de `@mairie360/bffs-lib`, `src/logger.ts`), au format des APIs avec `LOG_FORMAT=json` : `timestamp`, `level`, `target` (`bff-mairie360`), `message`, puis les champs.

- Une ligne `request completed` par requête (`requestLogger`, premier middleware de `src/app.ts`) : `request_id`, `method`, `path` (la route reconnue, par exemple `/users/:userId` ; jamais la query string), `status`, `duration_ms`. Les 5xx sont écrites en `ERROR` ; `/health` n'est pas journalisé.
- `request_id` reprend l'en-tête `X-Request-Id` quand l'appelant en envoie un bien formé, sinon il est généré ; il est renvoyé dans `X-Request-Id` et répété sur chaque ligne de la requête (`request failed`, `upstream unreachable`...), une seule recherche les retrouve toutes.
- `request failed` (5xx) et `upstream unreachable` (`/check_apis`) portent `error` = `describeError(error)` : type, statut, méthode et chemin de l'appel amont, message masqué. Jamais d'en-tête, de jeton, de corps ni de donnée personnelle (MAIR-290).
- `LOG_LEVEL` (`debug`, `info`, `warn`, `error` ; `info` par défaut) filtre les lignes.
- `LOG_FORMAT` (`json` ou `text`) : non défini, les lignes sont du texte coloré quand stdout est un terminal (`npm run start`), du JSON sinon (conteneurs, tests). `NO_COLOR` / `FORCE_COLOR` règlent les couleurs (MAIR-555).

## Diagnostic

Si la connexion fonctionne mais que l’administration échoue, vérifier `JWT_PUBLIC_KEY` (la clé publique actuelle de Core), et le rôle enregistré.

## Repères dans le dépôt

- [src/app.ts](../../src/app.ts)
- [src/index.ts](../../src/index.ts)
- [src/routes/session.ts](../../src/routes/session.ts)
- [src/routes/admin.ts](../../src/routes/admin.ts)
- [src/routes/admin_schemas.ts](../../src/routes/admin_schemas.ts)
- [src/repositories/adminRepository.ts](../../src/repositories/adminRepository.ts)
- [src/repositories/firstConnectionRepository.ts](../../src/repositories/firstConnectionRepository.ts)
- [src/clients/coreClient.ts](../../src/clients/coreClient.ts)
- [contracts/openapi.json](../../contracts/openapi.json)
- [contracts/bff.d.ts](../../contracts/bff.d.ts)
- [scripts/contracts.mjs](../../scripts/contracts.mjs)
- [package.json](../../package.json)
- [.github/workflows/contracts.yml](../../.github/workflows/contracts.yml)
- [.github/workflows/cicd.yml](../../.github/workflows/cicd.yml)
- [Dockerfile](../../Dockerfile)
- [docker-compose.yml](../../docker-compose.yml)

Compléments historiques: [CONTRACT.md](../../CONTRACT.md). Les besoins proposés doivent rester distincts du comportement effectivement implémenté.
