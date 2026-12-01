-- ТОЛЬКО для демо-стенда: растягивает данные по времени, чтобы аналитика выглядела как у живой системы.
CREATE TEMP TABLE off AS SELECT id, (random() * 80) AS d FROM candidates;
UPDATE candidates c SET created_at = now() - (o.d || ' days')::interval FROM off o WHERE o.id = c.id;
UPDATE status_log l SET at = c.created_at + (random() * GREATEST(now() - c.created_at, interval '1 hour')) FROM candidates c WHERE c.id = l.candidate_id;
UPDATE activities a SET occurred_at = c.created_at + (random() * GREATEST(now() - c.created_at, interval '1 hour')) FROM candidates c WHERE c.id = a.candidate_id;
UPDATE applications ap SET moved_at = COALESCE((SELECT max(at) FROM status_log l WHERE l.application_id = ap.id), now());
UPDATE candidates c SET updated_at = GREATEST(c.created_at, COALESCE((SELECT max(at) FROM status_log l WHERE l.candidate_id = c.id), c.created_at));
UPDATE candidates SET owner_id = (SELECT id FROM users ORDER BY random() LIMIT 1) WHERE random() < 0.8;
UPDATE vacancies v SET created_at = now() - (random() * 70 || ' days')::interval;
