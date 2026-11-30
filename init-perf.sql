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
-- Fixed ids, ON CONFLICT DO NOTHING: the file is idempotent, like init-test.sql. The password is
-- the public argon2id hash of init-test.sql.

INSERT INTO users (id, first_name, last_name, email, password, status)
SELECT n,
       (ARRAY['Jean', 'Marie', 'Louis', 'Camille', 'Hugo', 'Léa', 'Paul', 'Chloé'])[1 + n % 8],
       (ARRAY['Martin', 'Bernard', 'Dubois', 'Thomas', 'Robert', 'Richard', 'Petit', 'Durand'])[1 + (n / 8) % 8] || ' ' || n,
       'perf.agent.' || n || '@mairie360.fr',
       '$argon2id$v=19$m=19456,t=2,p=1$/iKF9PbiDRDs4EKPjlIIhg$UKx9vfwwps250mEP/bYp63CXbEnQGULeUAhDq+az9Aw',
       'active'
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
