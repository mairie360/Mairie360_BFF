# Mairie360_BFF — Module overview

[Technical documentation](technical.md) · [Français](../fr/module.md) · [README](../../README.md)

Single Backend-for-Frontend of the Mairie360 business front: session context and administration, projects, calendar, messaging, e-learning, dashboard and settings. It serves no sign-in route: the Login front signs in on the auth service, and this BFF only verifies the session token it receives.

## Audience and value

Teams developing the business front, which calls only this BFF: it shapes the upstream APIs' data for the screens and applies the server rules those screens need (session check, roles, validation, aggregation).

## Available capabilities

- Session lookup with identity, groups, roles and modules through `/me` and `/session/me`.
- Global search of the shared header (`/search`): agents, projects and tasks, events, conversations and messages, and courses, grouped by module.
- User, role, group, service, membership, session and security-alert operations under `/admin`, plus the list of the projects left without a group.
- Projects, templates, groups, tasks, members and milestones (`/projects`, `/projects-page`, `/projects-tasks`, `/project-templates`, `/project-groups`).
- Calendar events, invitations, approval and participation (`/calendar`).
- Messaging: conversations, direct messages, groups, contacts, business references and the real-time WebSocket (`/ws`).
- E-learning: catalogue, enrolment, progression, ratings, certificates and course administration (`/elearning`).
- Pending tasks of the projects the caller can see, in « Mes tâches » and on the dashboard, with the name of the agent each is assigned to: every task for an Admin, the Maire or a Responsable, only their own for anyone else.
- Dashboard of the signed-in agent (`/dashboard`), read-only.
- Settings of the signed-in agent: profile, preferences, second factor, passkeys, sessions and password (`/settings`), including how the notifications are e-mailed (one each, or an hourly or daily digest).
- Notifications of the signed-in agent, the bell of every screen: list, badge, consumption and real-time stream (`/notifications`).

## Typical workflow

1. The Login front signs the user in on the auth service and sets the `accessToken` cookie.
2. The business front's proxy turns that cookie into an `Authorization: Bearer` header; the BFF verifies the token with the signing public key before any upstream call.
3. The BFF calls the upstream APIs with the caller's session and answers the shape the screens expect.

## Role within Mairie360

Associated repository: the business front, [Mairie360_Web_Service](https://github.com/mairie360/Mairie360_Web_Service), which consumes the published contract `@mairie360/bff-mairie360-openapi`.

This repository contains the BFF server and its contract. The front owns the screens; the BFF adapts data and server rules needed by those screens.

## Data and current state

The BFF has no database or Redis access. Identity, sessions, users, roles and groups come from Core API; each business module reads and writes through its API (Project, Calendar, Message, E-learning); the dashboard aggregates them read-only.

## Scope and limitations

Monitoring, backups and system policy described in administration requirements are not guaranteed by this contract. The BFF writes structured logs but exports no traces or metrics.

## Developing or operating this module

The [technical guide](technical.md) covers architecture, configuration, routes, session handling, tests and CI/CD.
