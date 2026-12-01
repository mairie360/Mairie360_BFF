# Contrat BFF / web service

Web service associé : **Mairie360_Web_Service**, le front métier unique, qui consomme le paquet `@mairie360/bff-mairie360-openapi`.

Le document [OpenAPI](contracts/openapi.json) est la source du contrat : il est écrit à la main, embarqué dans le binaire par `src/openapi.rs` et servi tel quel sur `/openapi.json` et `/swagger.json` (Swagger UI sur `/docs`). `cargo open_api` l’imprime pour la CI, qui le publie sous `@mairie360/bff-mairie360-openapi` à chaque release. Les [types TypeScript](contracts/bff.d.ts) restent versionnés, mais plus rien dans ce dépôt ne les régénère ni ne les vérifie.

## Routes implémentées

Les chemins sont relatifs au BFF. Ce BFF ne sert aucune route `/auth/*` : la connexion passe par le service d’authentification. La liste complète des 161 opérations, avec schémas et statuts, est dans le contrat.

| Module | Chemins | Opérations |
| --- | --- | --- |
| Service et utilisateur | `/health`, `/check_apis`, `/me`, `/session/me`, `/user/*`, `/admin/*`, `/search` | 50 |
| Projets | `/projects`, `/projects-page`, `/project-templates`, `/project-groups` | 34 |
| Calendrier | `/calendar/*` | 12 |
| Messagerie | `/conversations`, `/direct-messages`, `/groups`, `/contacts`, `/attachments`, `/business-references`, `/link-suggestions`, `/messaging/*`, `/ws` | 25 |
| E-learning | `/elearning/*` | 18 |
| Tableau de bord | `/dashboard/*` | 2 |
| Paramètres | `/settings/*` | 20 |

## Mise à jour et validation

Une modification de route, de schéma ou de statut modifie `contracts/openapi.json` dans le même commit que le code. Les tests le vérifient : `tests/contract_routes.rs` (chaque opération du contrat est routée), `assert_contract` de `tests/support/mod.rs` (chaque réponse testée respecte son schéma) et `tests/integration_collection.rs` (chaque opération a sa requête dans la collection newman).

Régénérer ensuite `contracts/bff.d.ts` à la main avec le générateur fixé à `openapi-typescript@7.10.1` :

```bash
npm exec --yes --package=openapi-typescript@7.10.1 -- openapi-typescript contracts/openapi.json --output contracts/bff.d.ts
```

Le front reçoit le nouveau contrat en montant la version de `@mairie360/bff-mairie360-openapi` une fois la release publiée. Aucun jeton privé ne figure dans les contrats.
