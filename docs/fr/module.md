# Mairie360_BFF — Présentation du module

[Documentation technique](technical.md) · [English](../en/module.md) · [README](../../README.md)

BFF unique du front métier Mairie360 : contexte de session et administration des comptes aujourd’hui, les autres modules (projets, calendrier, messagerie, e-learning, tableau de bord, paramètres) au fil de leur fusion. Il ne sert aucune route de connexion : le front Login se connecte auprès du service d’authentification, et ce BFF ne fait que vérifier le jeton de session qu’il reçoit.

## Public et utilité

Les équipes qui développent l’administration et les modules consommant une session utilisateur.

Domaine fonctionnel: Identité et administration.

## Fonctions disponibles

- Consultation de la session avec identité, groupes et rôles via `/me` et `/session/me`.
- Recherche globale de l’en-tête partagé (`/search`) : agents, projets et tâches, événements, conversations et messages, et formations, regroupés par module.
- Gestion des utilisateurs, rôles, groupes, membres et opérations de session sous `/admin`.
- Liste des projets restés sans groupe (`/admin/projects-without-group`, lue dans Project API) pour l’onglet Groupes.

## Parcours type

1. Le front Login connecte l’utilisateur auprès du service d’authentification et pose le cookie `accessToken`.
2. Le BFF échange avec Core ou déclenche le parcours de changement de mot de passe obligatoire.
3. Les interfaces réutilisent la session pour charger le contexte et effectuer les opérations autorisées.

## Place dans Mairie360

Dépôts associés: [Administrator_Web_Service](https://github.com/mairie360/Administrator_Web_Service), [Login_Web_Service](https://github.com/mairie360/Login_Web_Service).

Ce dépôt contient le serveur BFF et son contrat. Les web services associés portent les écrans; le BFF adapte les données et les règles serveur nécessaires à ces écrans.

## Données et état actuel

Core API fournit l’identité, les sessions, les utilisateurs, les rôles et les groupes : le BFF n’accède ni à une base de données ni à Redis, et toute lecture ou écriture passe par Core API. Les routes projets et la liste des projets sans groupe lisent Project API.

## Périmètre et limites

Les fonctions de supervision, sauvegarde, journaux applicatifs et politique système décrites dans les besoins d’administration ne sont pas garanties par ce contrat.

## Pour développer ou exploiter ce module

Le [guide technique](technical.md) détaille architecture, configuration, routes, session, persistance, tests et CI/CD. Il décrit les sources de vérité et les étapes de synchronisation des contrats avec les dépôts associés.
