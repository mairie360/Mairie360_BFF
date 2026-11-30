-- Minimal seed for the isolated test stacks (performance / security) of Mairie360 BFF.
-- The test JWTs reference two users:
--   * sub = "1": Admin role. docker-compose-security.yml injects a static token for it
--     through the ZAP replacer, so every operation (including /admin/*) is scanned
--     authenticated;
--   * sub = "2": User role only. load-test.js signs a token for it on the fly.
-- The other rows are scan fixtures: ZAP fills a path parameter with its contract example, or
-- with 10 when there is none, so the admin routes reach Core API business logic instead of a 404:
--   * user 10, role 10, group 10 (with user 10 as member) are read and updated;
--   * user 11, role 11, group 11 are the examples of the DELETE routes;
--   * user 42 is the example of /user/{userId}/about and of a new group member;
--   * two sessions hold example refresh tokens: user 2's (the former /admin/sessions/refresh
--     example, kept as a valid session) and the one of /admin/sessions/revoke (user 1: Core API
--     only revokes the caller's own sessions).
--     Core API >= 2.0.0 stores the SHA-256 digest (lowercase hex) of the refresh token in token_hash
--     and rotates the token on every refresh.

-- Passwords must be argon2id hashes (chk_users_password_hashed, MAIR-169): this is the
-- Database template hash, nobody signs in with it (the tests use forged JWTs).
INSERT INTO users (id, first_name, last_name, email, password, status)
VALUES
    (1, 'Security', 'Admin', 'security-admin@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active'),
    (2, 'Perf', 'Tester', 'perf-tester@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active'),
    (3, 'Scan', 'Mayor', 'scan-mayor@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active'),
    (10, 'Scan', 'Target', 'scan-target@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active'),
    (11, 'Scan', 'Deleted', 'scan-deleted@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active'),
    (42, 'Scan', 'Member', 'scan-member@mairie360.fr', '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw', 'active')
ON CONFLICT (id) DO NOTHING;

INSERT INTO roles (id, name, description, can_be_deleted)
VALUES
    (10, 'Scan role', 'Role edited by the ZAP scan', TRUE),
    (11, 'Scan deleted role', 'Role deleted by the ZAP scan', TRUE)
ON CONFLICT (id) DO NOTHING;

INSERT INTO groups (id, owner_id, name, description)
VALUES
    (10, 1, 'Scan group', 'Group edited by the ZAP scan'),
    (11, 1, 'Scan deleted group', 'Group deleted by the ZAP scan')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
VALUES (10, 10)
ON CONFLICT DO NOTHING;

-- Core API >= 1.1.1 requires at least one role on the user for GET /user/me and
-- GET /user/{id} (otherwise Core panics with "index out of bounds" -> 502 on the BFF).
-- User 1 only holds Admin, so its `role` (the first of Core's `roles`) is Admin as well.
DELETE FROM user_roles
WHERE user_id = 1 AND role_id <> (SELECT id FROM roles WHERE lower(name) = 'admin');

INSERT INTO user_roles (user_id, role_id)
SELECT 1, r.id FROM roles r WHERE lower(r.name) = 'admin'
ON CONFLICT DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT u.id, r.id FROM roles r CROSS JOIN (VALUES (2), (10), (11), (42)) AS u(id) WHERE lower(r.name) = 'user'
ON CONFLICT DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
VALUES (10, 10)
ON CONFLICT DO NOTHING;

INSERT INTO sessions (user_id, token_hash, device_info, ip_address)
VALUES
    (2, encode(sha256('opaque-refresh-token'::bytea), 'hex'), 'ZAP scan', '127.0.0.1'),
    (1, encode(sha256('opaque-revoked-token'::bytea), 'hex'), 'ZAP scan', '127.0.0.1')
ON CONFLICT (token_hash) DO NOTHING;

-- Explicit ids do not advance the sequences: move them past the seeded rows so that the
-- rows created during the scan (users, roles, groups) do not collide.
SELECT setval(pg_get_serial_sequence('users', 'id'), (SELECT max(id) FROM users));
SELECT setval(pg_get_serial_sequence('roles', 'id'), (SELECT max(id) FROM roles));
SELECT setval(pg_get_serial_sequence('groups', 'id'), (SELECT max(id) FROM groups));

-- The mayor (user 3) holds the Maire role only: it may list the projects without a group, not the other /admin routes.
INSERT INTO user_roles (user_id, role_id)
SELECT 3, r.id FROM roles r WHERE r.name = 'Maire'
ON CONFLICT DO NOTHING;

-- A project with no group (as left by a group deleted in Core API), read by GET /admin/projects-without-group.
INSERT INTO projects (id, title, description, owner_id)
VALUES (900, 'Seeded project without a group', 'Listed by the administration groups tab', 1)
ON CONFLICT (id) DO NOTHING;

-- Project module ------------------------------------------------------------------------------------------------------
-- The migrations already create user 1 under another name: the member lists of the project journeys sort by name and
-- expect the names of this file.
UPDATE users SET first_name = 'Security', last_name = 'Admin' WHERE id = 1;

-- A plain agent that is a member of no seeded project (`bystander_user_id` of the newman collection).
INSERT INTO users (id, first_name, last_name, email, password, status)
SELECT 4, 'Newman', 'Bystander', 'newman-bystander@mairie360.fr', password, 'active' FROM users WHERE id = 1
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT 4, r.id FROM roles r WHERE lower(r.name) = 'user'
ON CONFLICT DO NOTHING;

-- Projects and tasks the ZAP scan and the k6 script read, update and delete.
INSERT INTO projects (id, title, description, owner_id, responsible_id)
VALUES
    (1, 'Scan project', 'Project read and updated by the ZAP scan', 1, 1),
    (2, 'Scan deleted project', 'Project deleted by the ZAP scan', 1, 1),
    (3, 'Scan statuses project', 'Project receiving the task statuses created by the ZAP scan', 1, 1),
    (4, 'Scan renamed statuses project', 'Project whose task status the ZAP scan renames', 1, 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO project_members (project_id, user_id)
VALUES (1, 1), (1, 2), (2, 1), (3, 1), (4, 1)
ON CONFLICT DO NOTHING;

INSERT INTO tasks (id, project_id, title, assigned_to)
VALUES
    (1, 1, 'Scan task', 1),
    (2, 1, 'Scan deleted task', 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO task_assignees (task_id, user_id)
VALUES (1, 1), (2, 1)
ON CONFLICT DO NOTHING;

-- Groups a project can be linked to: one of the agent, one of the administrator only. The agent owns its group: the
-- calendar journeys expect the agent to share a group with its Responsable only, never with the administrator.
INSERT INTO groups (id, owner_id, name, description)
VALUES (3, 2, 'Roads', 'Road maintenance agents'), (4, 1, 'Administration', 'Administrator only')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
VALUES (3, 2), (4, 1)
ON CONFLICT DO NOTHING;

SELECT setval(pg_get_serial_sequence('users', 'id'), (SELECT max(id) FROM users));
SELECT setval(pg_get_serial_sequence('projects', 'id'), (SELECT max(id) FROM projects));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), (SELECT max(id) FROM tasks));
SELECT setval(pg_get_serial_sequence('groups', 'id'), (SELECT max(id) FROM groups));

-- Calendar module -----------------------------------------------------------------------------------------------------
-- A Responsable sharing a group with the agent (user 2): `responsable_user_id` of the newman collection.
INSERT INTO users (id, first_name, last_name, email, password, status)
SELECT 5, 'Perf', 'Responsable', 'perf-responsable@mairie360.fr', password, 'active' FROM users WHERE id = 1
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT 5, r.id FROM roles r WHERE lower(r.name) = 'responsable'
ON CONFLICT DO NOTHING;

INSERT INTO groups (id, owner_id, name, description)
VALUES (20, 5, 'Perf service', 'Group shared by the perf user and their Responsable')
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
VALUES (20, 2), (20, 5)
ON CONFLICT DO NOTHING;

INSERT INTO events (id, name, description, start_date, end_date, created_by, owner_id, approval_status)
VALUES
    (101, 'Scan event', 'Event read and updated by the ZAP scan', '2030-06-15 09:00:00+00', '2030-06-15 10:00:00+00', 1, 1, 'validated'),
    (102, 'Scan deleted event', 'Event deleted by the ZAP scan', '2030-06-16 09:00:00+00', '2030-06-16 10:00:00+00', 1, 1, 'validated'),
    (110, 'Perf event', 'Event read by the k6 reads scenario', '2030-06-17 09:00:00+00', '2030-06-17 10:00:00+00', 2, 2, 'validated')
ON CONFLICT (id) DO NOTHING;

INSERT INTO event_members (event_id, user_id, validation_status)
SELECT e.id, 1, 'validated' FROM events e
WHERE e.id IN (101, 102)
  AND NOT EXISTS (SELECT 1 FROM event_members m WHERE m.event_id = e.id AND m.user_id = 1);

INSERT INTO event_members (event_id, user_id, validation_status)
SELECT 110, 2, 'validated'
WHERE NOT EXISTS (SELECT 1 FROM event_members m WHERE m.event_id = 110 AND m.user_id = 2);

SELECT setval(pg_get_serial_sequence('users', 'id'), (SELECT max(id) FROM users));
SELECT setval(pg_get_serial_sequence('events', 'id'), (SELECT max(id) FROM events));
SELECT setval(pg_get_serial_sequence('groups', 'id'), (SELECT max(id) FROM groups));

-- Messaging module ----------------------------------------------------------------------------------------------------
-- The contact of the messaging journeys (`jwt_third`): a plain agent, second member of the seeded conversations.
INSERT INTO users (id, first_name, last_name, email, password, status)
SELECT 6, 'Contact', 'Sample', 'contact-sample@mairie360.fr', password, 'active' FROM users WHERE id = 1
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT 6, r.id FROM roles r WHERE lower(r.name) = 'user'
ON CONFLICT DO NOTHING;

INSERT INTO conversations (id, title, kind)
VALUES
    (101, 'Scan conversation', 'group'),
    (102, 'Scan deleted conversation', 'group'),
    (201, 'Scan written conversation', 'group'),
    (203, 'Scan left conversation', 'group')
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id)
VALUES (101, 1), (101, 2), (101, 6), (102, 1), (102, 6), (201, 1), (201, 6), (203, 1), (203, 6)
ON CONFLICT DO NOTHING;

INSERT INTO messages (id, conversation_id, owner_id, content)
VALUES (1001, 101, 6, 'Message read by the ZAP scan'),
    (2001, 201, 1, 'Message edited by the ZAP scan'),
    (2002, 201, 1, 'Message deleted by the ZAP scan')
ON CONFLICT (id) DO NOTHING;

-- A project a message can be sent from (linked project of the messaging journeys).
INSERT INTO projects (id, title, owner_id)
VALUES (9001, 'Integration linked project', 1)
ON CONFLICT (id) DO NOTHING;

SELECT setval(pg_get_serial_sequence('users', 'id'), (SELECT max(id) FROM users));
SELECT setval(pg_get_serial_sequence('projects', 'id'), (SELECT max(id) FROM projects));
SELECT setval(pg_get_serial_sequence('conversations', 'id'), (SELECT max(id) FROM conversations));
SELECT setval(pg_get_serial_sequence('messages', 'id'), (SELECT max(id) FROM messages));

-- E-learning module ---------------------------------------------------------------------------------------------------
-- E-learning formation of the contract examples. The E-learning API has no route to create courses,
-- modules or attachments, so they are seeded with fixed ids. Progress of users 1 and 2 is reset so a
-- run on a persistent database starts from the same state.
INSERT INTO courses (id, title, description)
VALUES (4, 'RGPD pour les agents territoriaux', 'Obligations et bonnes pratiques')
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_modules (id, course_id, title, content, sort_order)
VALUES (11, 4, 'Les principes du RGPD', 'Liceite, minimisation, duree de conservation', 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_attachments (id, module_id, title, file_name, file_type, file_url, file_size_bytes)
VALUES (27, 11, 'Principes du RGPD', 'rgpd-principes.pdf', 'pdf', 'elearning/rgpd-principes.pdf', 482913)
ON CONFLICT (id) DO NOTHING;

DELETE FROM user_modules WHERE user_id IN (1, 2) AND module_id = 11;

INSERT INTO user_courses (user_id, course_id) VALUES (1, 4), (2, 4)
ON CONFLICT DO NOTHING;

-- MAIR-1150: scratch course of the administration routes. Their contract example is course 7 (nobody enrolled,
-- nothing else reads it), so the ZAP scan, which calls every operation on the examples, edits and deletes this
-- course and never the course 4 the learner routes read.
INSERT INTO courses (id, title, description)
VALUES (7, 'Scratch course of the administration routes', 'Edited and deleted by the scans')
ON CONFLICT (id) DO NOTHING;

-- The courses the administration routes create must not collide with the fixed ids above.
SELECT setval(pg_get_serial_sequence('courses', 'id'), GREATEST((SELECT max(id) FROM courses), 1000));
SELECT setval(pg_get_serial_sequence('course_modules', 'id'), GREATEST((SELECT max(id) FROM course_modules), 1000));
SELECT setval(pg_get_serial_sequence('course_attachments', 'id'), GREATEST((SELECT max(id) FROM course_attachments), 1000));
