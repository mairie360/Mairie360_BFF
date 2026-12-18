-- Volume seed of the performance stack (MAIR-474), run by the `seeder` service after
-- init-test.sql. Without it the admin listings read a handful of rows and `/me` a user with one
-- group, so the cost of the reads the BFF relays from Core API is never measured.
--
-- - 10 000 agents (`User`, ids 500001..510000) with 5 sessions each (4 revoked);
-- - 2 000 groups (ids 50000..51999) of 20 agents each: agent 500001 + r is in groups
--   50000 + (r % 2000) and the next ones; the Admin (user 1) is a member of the first 300;
-- - 1 000 revoked sessions of the Admin, for the session history.
-- load-test.js derives the same ids to read as an agent (tokens signed with the run's secret).
--
-- Fixed ids, ON CONFLICT DO NOTHING: the file is idempotent, like init-test.sql. The agents' password is the
-- argon2id hash of the one perf/settings.js sends (a session opened at Core, the second factor turned off).

INSERT INTO users (id, first_name, last_name, email, password, status, first_connect)
SELECT n,
       (ARRAY['Jean', 'Marie', 'Louis', 'Camille', 'Hugo', 'Léa', 'Paul', 'Chloé'])[1 + n % 8],
       (ARRAY['Martin', 'Bernard', 'Dubois', 'Thomas', 'Robert', 'Richard', 'Petit', 'Durand'])[1 + (n / 8) % 8] || ' ' || n,
       'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$FEGhwLJAeP1+8w1NLwbnSw$Pmce0qcwam3eVm7ZcDSkEV3+7RDhOZPylmHsL8JU3hs',
       'active',
       -- Past their first connection: Core answers the login of the k6 session fixture 200, not 412.
       FALSE
FROM generate_series(500001, 510000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(500001, 510000) AS n CROSS JOIN roles r WHERE lower(r.name) = 'user'
ON CONFLICT DO NOTHING;

INSERT INTO groups (id, owner_id, name, description)
SELECT 50000 + g, 500001 + g, 'Perf service ' || g, 'Performance seed'
FROM generate_series(0, 1999) AS g
ON CONFLICT (id) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
SELECT 50000 + g, 500001 + (g + 500 * k) % 10000
FROM generate_series(0, 1999) AS g CROSS JOIN generate_series(0, 19) AS k
ON CONFLICT DO NOTHING;

INSERT INTO group_members (group_id, user_id)
SELECT 50000 + g, 1 FROM generate_series(0, 299) AS g
ON CONFLICT DO NOTHING;

INSERT INTO sessions (user_id, token_hash, device_info, ip_address, created_at, revoked_at)
SELECT n, encode(sha256(convert_to(format('perf-session-%s-%s', n, s), 'UTF8')), 'hex'),
       'Firefox 141 on Windows 11', '10.20.0.1'::inet,
       now() - make_interval(hours => 5 - s),
       CASE WHEN s < 5 THEN now() - make_interval(hours => 5 - s) + interval '30 minutes' END
FROM generate_series(500001, 510000) AS n CROSS JOIN generate_series(1, 5) AS s
WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE user_id = 500001);

INSERT INTO sessions (user_id, token_hash, device_info, ip_address, created_at, revoked_at)
SELECT 1, encode(sha256(convert_to(format('perf-admin-session-%s', s), 'UTF8')), 'hex'),
       'Chrome 140 on macOS', '10.20.0.2'::inet,
       now() - make_interval(hours => s), now() - make_interval(hours => s) + interval '30 minutes'
FROM generate_series(1, 1000) AS s
WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE device_info = 'Chrome 140 on macOS' AND user_id = 1);

-- Notification module (MAIR-1398, perf/notification.js), written by the Admin: 20 unread notifications for each agent
-- 500001..509900 (the readers), 500 for each agent 509901..509950 (they consume one at a time), 5 for each agent
-- 509951..510000 (they consume all of theirs).
INSERT INTO notifications (recipient_id, type, actor_id, target, created_at)
SELECT n, 'task_assigned', 1,
       jsonb_build_object('kind', 'task', 'id', k, 'project_id', 1000, 'title', 'Perf task ' || k),
       TIMESTAMPTZ '2026-12-01 00:00:00+00' + k * interval '1 minute'
FROM generate_series(500001, 510000) AS n
CROSS JOIN LATERAL generate_series(1, CASE WHEN n <= 509900 THEN 20 WHEN n <= 509950 THEN 500 ELSE 5 END) AS k
WHERE NOT EXISTS (SELECT 1 FROM notifications WHERE recipient_id = n);

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('groups', 'id'), GREATEST((SELECT MAX(id) FROM groups), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE groups;
ANALYZE group_members;
ANALYZE sessions;

-- Project module (perf/project.js) -------------------------------------------------------------------------------
-- Same volume as Project API's own perf seed, so that the BFF reads Project API on real data.
--

INSERT INTO projects (id, title, description, owner_id, responsible_id)
VALUES (12, 'Réfection de la place du marché', 'Travaux de voirie 2026', 1, 1)
ON CONFLICT (id) DO NOTHING;

INSERT INTO tasks (id, project_id, title, status, priority, assigned_to)
VALUES (87, 12, 'Consulter les riverains', 'in_progress', 'high', 1)
ON CONFLICT (id) DO NOTHING;

-- Explicit ids do not advance the sequences: move them past 12 and 87 before the bulk inserts.
SELECT setval(pg_get_serial_sequence('projects', 'id'), GREATEST((SELECT MAX(id) FROM projects), 1));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), GREATEST((SELECT MAX(id) FROM tasks), 1));

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(100001, 102000) AS n
UNION ALL
SELECT n, 'Responsable', 'Perf ' || n, 'perf.manager.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(103001, 103100) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(100001, 102000) AS n CROSS JOIN roles r WHERE r.name = 'User'
UNION ALL
SELECT n, r.id FROM generate_series(103001, 103100) AS n CROSS JOIN roles r WHERE r.name = 'Responsable'
ON CONFLICT DO NOTHING;

-- Group g (0..99) is owned by Responsable 103001 + g and holds agents 100001 + 20g .. + 19.
INSERT INTO groups (owner_id, name, description)
SELECT 103001 + g, 'Perf service ' || g, 'Performance seed'
FROM generate_series(0, 99) AS g
ON CONFLICT (name) DO NOTHING;

INSERT INTO group_members (group_id, user_id)
SELECT gr.id, m.user_id
FROM generate_series(0, 99) AS g
JOIN groups gr ON gr.name = 'Perf service ' || g
CROSS JOIN LATERAL (
    SELECT 103001 + g AS user_id
    UNION ALL
    SELECT 100001 + 20 * g + i FROM generate_series(0, 19) AS i
) m
ON CONFLICT DO NOTHING;

-- Project 1000 + p is owned by agent 100001 + p % 2000, created over the last 500 days. Its
-- priority is its own (MAIR-558): one project in three is high, project 0 first, so every
-- `q=perf project <n>` of the filtered projects-page (n < 50) matches a high project.
INSERT INTO projects (id, title, description, owner_id, created_at, priority)
SELECT 1000 + p, 'Perf project ' || p, 'Performance seed',
       100001 + p % 2000, now() - (p % 500) * interval '1 day' - p * interval '1 second',
       (ARRAY['high', 'medium', 'low'])[1 + p % 3]::task_priority
FROM generate_series(0, 4999) AS p
ON CONFLICT (id) DO NOTHING;

-- Its members: the next 5 agents.
INSERT INTO project_members (project_id, user_id)
SELECT 1000 + p, 100001 + (p + k) % 2000
FROM generate_series(0, 4999) AS p CROSS JOIN generate_series(1, 5) AS k
ON CONFLICT DO NOTHING;

INSERT INTO tasks (project_id, title, status, priority, assigned_to, updated_by)
SELECT 1000 + p, 'Perf task ' || t,
       (ARRAY['todo', 'in_progress', 'completed'])[1 + t % 3]::task_status,
       (ARRAY['low', 'medium', 'high'])[1 + t % 3]::task_priority,
       100001 + (p + 1) % 2000, 100001 + p % 2000
FROM generate_series(0, 4999) AS p CROSS JOIN generate_series(1, 10) AS t
WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE project_id = 1000);

-- The hot project.
INSERT INTO project_members (project_id, user_id)
SELECT 12, n FROM generate_series(100001, 100300) AS n
ON CONFLICT DO NOTHING;

-- MAIR-502: like a long-lived project, most of them are done, hence archived by the database
-- (tasks.archived_at): 200 active tasks (t % 10 = 0), 1 800 archived. Same as Project_API.
INSERT INTO tasks (project_id, title, status, priority, assigned_to, updated_by)
SELECT 12, 'Perf hot task ' || t,
       (CASE WHEN t % 10 = 0 THEN 'todo' ELSE 'completed' END)::task_status,
       'medium', 100001 + t % 300, 1
FROM generate_series(1, 2000) AS t
WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE project_id = 12 AND title = 'Perf hot task 1');

INSERT INTO task_comments (task_id, author_id, message, created_at)
SELECT 87, 100001 + c % 300, 'Perf comment ' || c, now() - c * interval '1 minute'
FROM generate_series(1, 1000) AS c
WHERE NOT EXISTS (SELECT 1 FROM task_comments WHERE task_id = 87 AND message = 'Perf comment 1');

-- 1 000 status changes of task 87, logged by fn_log_task_change like real writes. Only the three
-- categories still in use: since MAIR-566 the database reads `review` as `in_progress`, so a cycle
-- through it would skip one change in four.
DO $$
BEGIN
    IF (SELECT count(*) FROM task_history WHERE task_id = 87) < 1000 THEN
        FOR i IN 1..1000 LOOP
            UPDATE tasks
            SET status = (ARRAY['todo', 'in_progress', 'completed'])[1 + i % 3]::task_status,
                updated_by = 1
            WHERE id = 87;
        END LOOP;
    END IF;
END $$;

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('projects', 'id'), GREATEST((SELECT MAX(id) FROM projects), 1));
SELECT setval(pg_get_serial_sequence('tasks', 'id'), GREATEST((SELECT MAX(id) FROM tasks), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE groups;
ANALYZE group_members;
ANALYZE projects;
ANALYZE project_members;
ANALYZE tasks;
ANALYZE task_comments;
ANALYZE task_history;

-- Calendar module (perf/calendar.js) ------------------------------------------------------------------------------
-- Volume seed of the performance stack (MAIR-474), run by the `seeder` service after
-- init-test.sql. Without it `GET /calendar` reads one event, so the cost of its range query
-- (visibility OR owner OR membership, OR an overlapping recurrence rule) is never measured.
--
-- - 2 000 agents (`User`, ids 300001..302000);
-- - 50 000 events over 2026 and 2027 (ids 100000 + g, g = 0..49999): event g is owned by agent
--   300001 + g % 2000, public when g % 50 = 25 (2 %, about 40 a month), private otherwise, with 3
--   members;
-- - 500 weekly recurrence rules, each carried by one private event (g % 100 = 0): a public series
--   would land in every calendar of the two years.
-- load-test.js derives the same ids to read as an agent its own calendar, events and members.
--
-- Fixed ids, ON CONFLICT DO NOTHING: the file is idempotent, like init-test.sql.

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(300001, 302000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(300001, 302000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO recurrence_rules (id, type_recurrence, start_date, end_date, start_time, duration,
                              owner_id, visibility)
SELECT 100000 + r, 'weekly', TIMESTAMPTZ '2026-01-05 09:00:00+00' + (r % 7) * interval '1 day',
       TIMESTAMPTZ '2028-01-01 00:00:00+00', TIME '09:00', interval '1 hour',
       300001 + (40 * r) % 2000, 'private'
FROM generate_series(0, 499) AS r
ON CONFLICT (id) DO NOTHING;

-- Event g starts on day g % 730 of 2026-2027, at a time of day spread by g.
INSERT INTO events (id, name, start_date, end_date, created_by, visibility, owner_id, category,
                    approval_status, approval_decided_by, approval_decided_at, recurrence_id,
                    is_exception)
SELECT 100000 + g, 'Perf event ' || g, d, d + interval '1 hour' * (1 + g % 3),
       300001 + g % 2000,
       CASE WHEN g % 50 = 25 THEN 'public' ELSE 'private' END::event_visibility,
       300001 + g % 2000,
       (ARRAY['meeting', 'activity', 'ceremony', 'other'])[1 + g % 4],
       'validated', 1, d - interval '1 day',
       CASE WHEN g % 100 = 0 THEN 100000 + g / 100 END,
       CASE WHEN g % 100 = 0 THEN FALSE END
FROM (SELECT g, TIMESTAMPTZ '2026-01-01 07:00:00+00' + (g % 730) * interval '1 day'
                + (g % 11) * interval '1 hour' AS d
      FROM generate_series(0, 49999) AS g) s
ON CONFLICT (id) DO NOTHING;

INSERT INTO event_members (event_id, user_id, validation_status)
SELECT 100000 + g, 300001 + (g + 1 + 97 * k) % 2000, 'validated'
FROM generate_series(0, 49999) AS g CROSS JOIN generate_series(0, 2) AS k
WHERE NOT EXISTS (SELECT 1 FROM event_members WHERE event_id = 100000);

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('events', 'id'), GREATEST((SELECT MAX(id) FROM events), 1));
SELECT setval(pg_get_serial_sequence('recurrence_rules', 'id'), GREATEST((SELECT MAX(id) FROM recurrence_rules), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE recurrence_rules;
ANALYZE events;
ANALYZE event_members;

-- Messaging module (perf/message.js) -----------------------------------------------------------------------------
-- Volume seed of the performance stack (MAIR-474), run by the `seeder` service after
-- init-test.sql. Without it k6 reads one chat with one message, so the chat lists (OFFSET), the
-- message pages and the unread counters are never measured on a real volume.
--
-- - 2 000 agents (`User`, ids 400001..402000);
-- - 4 000 group chats (ids 100000 + c, c = 0..3999) created by agent 400001 + c % 2000, with the
--   8 members 400001 + (c + 250 * k) % 2000 (k = 0..7): every agent is in 16 chats, and agent
--   400001 + r is a member of chat 100000 + r (k = 0);
-- - 1 000 direct chats (ids 200000 + d) between agents 400001 + d and 401001 + d;
-- - 25 messages in every group chat and 10 000 in chat 100000 (the hot chat, read page by page),
--   written through the database triggers like real posts (unread counters included).
-- load-test.js derives the same ids to read as an agent.
--
-- Fixed ids, ON CONFLICT DO NOTHING / NOT EXISTS: the file is idempotent, like init-test.sql.

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Agent', 'Perf ' || n, 'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(400001, 402000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(400001, 402000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO conversations (id, title, kind, created_by, created_at)
SELECT 100000 + c, 'Perf chat ' || c, 'group', 400001 + c % 2000,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + c * interval '1 hour'
FROM generate_series(0, 3999) AS c
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id)
SELECT 100000 + c, 400001 + (c + 250 * k) % 2000
FROM generate_series(0, 3999) AS c CROSS JOIN generate_series(0, 7) AS k
ON CONFLICT DO NOTHING;

INSERT INTO conversations (id, kind, created_by, direct_user_low, direct_user_high, created_at)
SELECT 200000 + d, 'direct', 400001 + d, 400001 + d, 401001 + d,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + d * interval '1 hour'
FROM generate_series(0, 999) AS d
ON CONFLICT (id) DO NOTHING;

INSERT INTO conversation_members (conversation_id, user_id)
SELECT 200000 + d, u
FROM generate_series(0, 999) AS d CROSS JOIN LATERAL (VALUES (400001 + d), (401001 + d)) AS m(u)
ON CONFLICT DO NOTHING;

INSERT INTO messages (conversation_id, owner_id, content, created_at)
SELECT 100000 + c, 400001 + (c + 250 * (m % 8)) % 2000, 'Perf message ' || m,
       TIMESTAMPTZ '2026-01-01 00:00:00+00' + c * interval '1 hour' + m * interval '1 minute'
FROM generate_series(0, 3999) AS c CROSS JOIN generate_series(1, 25) AS m
WHERE NOT EXISTS (SELECT 1 FROM messages WHERE conversation_id = 100001);

INSERT INTO messages (conversation_id, owner_id, content, created_at)
SELECT 100000, 400001 + 250 * (m % 8), 'Perf hot message ' || m,
       TIMESTAMPTZ '2026-02-01 00:00:00+00' + m * interval '1 minute'
FROM generate_series(1, 10000) AS m
WHERE NOT EXISTS (SELECT 1 FROM messages WHERE conversation_id = 100000 AND content = 'Perf hot message 1');

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('conversations', 'id'), GREATEST((SELECT MAX(id) FROM conversations), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE conversations;
ANALYZE conversation_members;
ANALYZE messages;
ANALYZE unread_counters;

-- E-learning module (perf/elearning.js) --------------------------------------------------------------------------
-- Copied from ELearning_API (init-perf.sql of its main branch, MAIR-474): keep both in step, and the id
-- ranges at the top of load-test.js. The BFF reads these rows through Elearning API.
--
-- Volume seed of the performance stack (MAIR-474), run by the `seeder` service after
-- init-test.sql. Without it k6 reads two formations and a few dozen users, so the costs that grow
-- with the catalogue (admin lists paged with OFFSET over nested aggregates, a learner's progress
-- across their formations) are never measured.
--
-- - 300 formations (ids 5000..5299) of 10 modules each (module 10000 + 10 * f + m, `f` the
--   formation's rank, `m` 0..9) and 2 attachments per module (20000 + 2 * module rank + a);
-- - 2 000 learners (`User`, ids 200001..202000). Learner `i` (rank 0..1999) is enrolled in the 15
--   formations 5000 + (i + 20 * k) % 300, k = 0..14, and has completed the first 5 modules of each
--   (150 000 completions). load-test.js derives the same ids to read as a learner.
--
-- Fixed ids, ON CONFLICT DO NOTHING: the file is idempotent, like init-test.sql.

INSERT INTO users (id, first_name, last_name, email, password, status, is_archived)
SELECT n, 'Apprenant', 'Perf ' || n, 'perf.learner.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active', FALSE
FROM generate_series(200001, 202000) AS n
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_roles (user_id, role_id)
SELECT n, r.id FROM generate_series(200001, 202000) AS n CROSS JOIN roles r WHERE r.name = 'User'
ON CONFLICT DO NOTHING;

INSERT INTO courses (id, title, description, category, level)
SELECT 5000 + f, 'Formation perf ' || f, 'Performance seed',
       (ARRAY['RGPD', 'Accueil', 'Urbanisme', 'Finances'])[1 + f % 4],
       (ARRAY['beginner', 'intermediate', 'advanced'])[1 + f % 3]
FROM generate_series(0, 299) AS f
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_modules (id, course_id, title, content, sort_order)
SELECT 10000 + 10 * f + m, 5000 + f, 'Module ' || m, 'Performance seed', m + 1
FROM generate_series(0, 299) AS f CROSS JOIN generate_series(0, 9) AS m
ON CONFLICT (id) DO NOTHING;

INSERT INTO course_attachments (id, module_id, title, file_name, file_type, file_url, file_size_bytes)
SELECT 20000 + 2 * (10 * f + m) + a, 10000 + 10 * f + m, 'Support ' || a, 'support-' || a || '.pdf',
       'pdf', 'elearning/perf/' || f || '/' || m || '/support-' || a || '.pdf', 482913
FROM generate_series(0, 299) AS f CROSS JOIN generate_series(0, 9) AS m CROSS JOIN generate_series(0, 1) AS a
ON CONFLICT (id) DO NOTHING;

INSERT INTO user_courses (user_id, course_id, status, started_at)
SELECT 200001 + i, 5000 + (i + 20 * k) % 300, 'in_progress', now() - k * interval '1 day'
FROM generate_series(0, 1999) AS i CROSS JOIN generate_series(0, 14) AS k
ON CONFLICT DO NOTHING;

INSERT INTO user_modules (user_id, module_id, is_completed, completed_at)
SELECT 200001 + i, 10000 + 10 * ((i + 20 * k) % 300) + m, TRUE, now() - m * interval '1 hour'
FROM generate_series(0, 1999) AS i CROSS JOIN generate_series(0, 14) AS k
CROSS JOIN generate_series(0, 4) AS m
ON CONFLICT DO NOTHING;

SELECT setval(pg_get_serial_sequence('users', 'id'), GREATEST((SELECT MAX(id) FROM users), 1));
SELECT setval(pg_get_serial_sequence('courses', 'id'), GREATEST((SELECT MAX(id) FROM courses), 1));
SELECT setval(pg_get_serial_sequence('course_modules', 'id'), GREATEST((SELECT MAX(id) FROM course_modules), 1));
SELECT setval(pg_get_serial_sequence('course_attachments', 'id'), GREATEST((SELECT MAX(id) FROM course_attachments), 1));

ANALYZE users;
ANALYZE user_roles;
ANALYZE courses;
ANALYZE course_modules;
ANALYZE course_attachments;
ANALYZE user_courses;
ANALYZE user_modules;
ANALYZE notifications;
