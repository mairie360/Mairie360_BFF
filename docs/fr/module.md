# Mairie360_BFF — Présentation du module

[Documentation technique](technical.md) · [English](../en/module.md) · [README](../../README.md)

BFF unique du front métier Mairie360 : contexte de session et administration, projets, calendrier, messagerie, e-learning, tableau de bord et paramètres. Il ne sert aucune route de connexion : le front Login se connecte auprès du service d’authentification, et ce BFF ne fait que vérifier le jeton de session qu’il reçoit.

## Public et utilité

Les équipes qui développent le front métier, qui n’appelle que ce BFF : il met en forme les données des API amont pour les écrans et applique les règles serveur dont ces écrans ont besoin (contrôle de la session, rôles, validation, agrégation).

## Fonctions disponibles

- Consultation de la session avec identité, groupes, rôles et modules via `/me` et `/session/me`.
- Recherche globale de l’en-tête partagé (`/search`) : agents, projets et tâches, événements, conversations et messages, et formations, regroupés par module.
- Gestion des utilisateurs, rôles, groupes, services, membres, sessions et alertes de sécurité sous `/admin`, ainsi que la liste des projets restés sans groupe.
- Projets, modèles, groupes, tâches, membres et jalons (`/projects`, `/projects-page`, `/projects-tasks`, `/project-templates`, `/project-groups`).
- Événements du calendrier, invitations, validation et participation (`/calendar`).
- Messagerie : conversations, messages directs, groupes, contacts, références métier et WebSocket temps réel (`/ws`).
- E-learning : catalogue, inscription, progression, notes, attestations et administration des formations (`/elearning`).
- Tâches en cours des projets visibles par l’appelant, dans « Mes tâches » et sur le tableau de bord, avec le nom de l’agent à qui chacune est assignée : toutes les tâches pour un Admin, le Maire ou un Responsable, seulement les siennes pour les autres.
- Tableau de bord de l’agent connecté (`/dashboard`), en lecture seule.
- Paramètres de l’agent connecté : profil, préférences, second facteur, clés d’accès, sessions et mot de passe (`/settings`), dont la façon de recevoir les notifications par e-mail (une par une, ou un récapitulatif horaire ou quotidien).
- Notifications de l’agent connecté, la cloche de chaque écran : liste, compteur, consommation et flux temps réel (`/notifications`).

## Parcours type

1. Le front Login connecte l’utilisateur auprès du service d’authentification et pose le cookie `accessToken`.
2. Le proxy du front métier transforme ce cookie en en-tête `Authorization: Bearer` ; le BFF vérifie le jeton avec la clé publique de signature avant tout appel amont.
3. Le BFF appelle les API amont avec la session de l’appelant et renvoie la forme attendue par les écrans.

## Place dans Mairie360

Dépôt associé : le front métier, [Mairie360_Web_Service](https://github.com/mairie360/Mairie360_Web_Service), qui consomme le contrat publié `@mairie360/bff-mairie360-openapi`.

Ce dépôt contient le serveur BFF et son contrat. Le front porte les écrans ; le BFF adapte les données et les règles serveur nécessaires à ces écrans.

## Données et état actuel

Le BFF n’accède ni à une base de données ni à Redis. L’identité, les sessions, les utilisateurs, les rôles et les groupes viennent de Core API ; chaque module métier lit et écrit via son API (Project, Calendar, Message, E-learning) ; le tableau de bord les agrège en lecture seule.

## Périmètre et limites

Les fonctions de supervision, sauvegarde et politique système décrites dans les besoins d’administration ne sont pas garanties par ce contrat. Le BFF écrit des journaux structurés mais n’exporte ni traces ni métriques.

## Pour développer ou exploiter ce module

Le [guide technique](technical.md) détaille architecture, configuration, routes, session, tests et CI/CD.
