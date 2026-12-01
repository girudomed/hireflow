-- Загрузка нормализованной выгрузки врачей (doctors.json → временная таблица imp(arr jsonb), см. make_load.py).
-- Идемпотентно: врач с тем же ключом профиля (external_refs: prodoctorov) повторно не создаётся.
-- Распределение: этап воронки, причина отказа, вакансия/отклик, история (звонки, сообщения, комментарии), задачи «перезвонить»,
-- медицинский профиль (candidates.med), теги и источник.

-- ── справочники ──
INSERT INTO statuses (funnel_id, name, grp, sort, color)
SELECT f.id, v.name, v.grp, v.sort, v.color
FROM funnels f, (VALUES ('Не дозвонились', 'work', 15, 'orange'), ('Не заинтересован', 'reject', 245, 'rose'), ('Неверный номер', 'reject', 246, 'gray')) v(name, grp, sort, color)
WHERE f.is_default AND NOT EXISTS (SELECT 1 FROM statuses s WHERE s.funnel_id = f.id AND s.name = v.name);

INSERT INTO reject_reasons (name, sort, kind)
SELECT v.n, 300 + v.o, 'reject' FROM (VALUES
    ('Нет времени / полная занятость', 1), ('Не ищет работу / не интересно', 2), ('Своя клиника / собственник', 3), ('В декрете', 4),
    ('Уехал(а) / сменил(а) сферу', 5), ('Не наша специализация', 6), ('Неверный номер', 7), ('Не подходит по требованиям', 8)) v(n, o)
WHERE NOT EXISTS (SELECT 1 FROM reject_reasons r WHERE r.name = v.n AND r.kind = 'reject');

INSERT INTO vacancies (title, company, city, funnel_id, plan_hires, status)
SELECT v.t, 'AZUR DENT', 'Казань', (SELECT id FROM funnels WHERE is_default AND NOT archived ORDER BY id LIMIT 1), 2, 'active'
FROM (VALUES ('Врач-стоматолог-терапевт'), ('Врач-стоматолог-ортопед'), ('Врач-стоматолог-хирург / имплантолог')) v(t)
WHERE NOT EXISTS (SELECT 1 FROM vacancies x WHERE x.title = v.t);

-- ── кандидаты ──
CREATE TEMP TABLE imp2 AS
SELECT j->>'key' AS key, j, nextval(pg_get_serial_sequence('candidates', 'id')) AS cid
FROM imp, jsonb_array_elements(imp.arr) AS e(j)
WHERE NOT EXISTS (SELECT 1 FROM external_refs er WHERE er.system = 'prodoctorov' AND er.ext_id = j->>'key');

INSERT INTO candidates (id, full_name, phone, city, job_title, experience, source, link, summary, tags, med, consent, viewed, phone_norm, search)
SELECT cid, j->>'name', j->>'phone', j->>'city', j->>'job_title', j->>'experience', j->>'source', j->>'link', NULLIF(j->>'summary', ''),
       ARRAY(SELECT jsonb_array_elements_text(j->'tags')), COALESCE(j->'med', '{}'::jsonb), 'none', TRUE,
       NULLIF(regexp_replace(COALESCE(j->>'phone', ''), '\D', '', 'g'), ''),
       lower(concat_ws(' ', j->>'name', j->>'phone', regexp_replace(COALESCE(j->>'phone', ''), '\D', '', 'g'), j->>'city', j->>'job_title', j->>'summary',
             array_to_string(ARRAY(SELECT jsonb_array_elements_text(j->'tags')), ' '),
             array_to_string(ARRAY(SELECT jsonb_array_elements_text(j->'med'->'specialties')), ' ')))
FROM imp2;

INSERT INTO external_refs (candidate_id, system, ext_id) SELECT cid, 'prodoctorov', key FROM imp2;

-- ── отклики и этапы ──
INSERT INTO applications (candidate_id, vacancy_id, sort)
SELECT i.cid, v.id, row_number() OVER (PARTITION BY v.id ORDER BY i.cid)
FROM imp2 i JOIN vacancies v ON v.title = i.j->>'vacancy' WHERE i.j->>'vacancy' IS NOT NULL;

CREATE TEMP TABLE imp_st AS
SELECT i.cid, s.id AS status_id, (SELECT r.id FROM reject_reasons r WHERE r.name = i.j->>'reason' AND r.kind = 'reject' ORDER BY r.id LIMIT 1) AS reason_id,
       left(array_to_string(ARRAY(SELECT jsonb_array_elements_text(i.j->'comments')), ' | '), 500) AS cmt
FROM imp2 i JOIN statuses s ON s.name = i.j->>'status' AND s.funnel_id = (SELECT id FROM funnels WHERE is_default AND NOT archived ORDER BY id LIMIT 1)
WHERE i.j->>'status' IS NOT NULL;

UPDATE candidates c SET status_id = t.status_id FROM imp_st t WHERE c.id = t.cid;
UPDATE applications ap SET status_id = t.status_id,
       reject_reason_id = CASE WHEN s.grp = 'reject' THEN t.reason_id END, reject_comment = CASE WHEN s.grp = 'reject' THEN t.cmt END
FROM imp_st t JOIN statuses s ON s.id = t.status_id WHERE ap.candidate_id = t.cid;
INSERT INTO status_log (candidate_id, application_id, vacancy_id, to_status_id)
SELECT t.cid, ap.id, ap.vacancy_id, t.status_id FROM imp_st t LEFT JOIN applications ap ON ap.candidate_id = t.cid;

-- ── история ──
INSERT INTO activities (candidate_id, kind, body, source, external_id)
SELECT cid, 'system', 'Импортирован из выгрузки врачей (ПроДокторов), листы: ' || array_to_string(ARRAY(SELECT jsonb_array_elements_text(j->'sheets')), ', '), 'import', 'imp:' || key FROM imp2;

INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id)
SELECT cid, 'note', 'Из выгрузки (комментарий): ' || c.txt, now(), 'import', 'imp:' || key || ':c' || c.n
FROM imp2, LATERAL jsonb_array_elements_text(j->'comments') WITH ORDINALITY AS c(txt, n);

-- звонки и сообщения: с датой — как звонок/чат, без даты — заметка (чтобы не искажать «последний контакт»)
INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id)
SELECT cid, CASE WHEN j->>'call_date' IS NOT NULL THEN 'call' ELSE 'note' END,
       'Из выгрузки: звонили' || CASE WHEN (j->>'reached')::boolean THEN ', дозвонились' ELSE ', не дозвонились' END || CASE WHEN j->>'call_date' IS NULL THEN ' (дата в выгрузке не указана)' ELSE '' END,
       COALESCE((j->>'call_date')::timestamptz, now()), 'import', 'imp:' || key || ':call'
FROM imp2 WHERE (j->>'called')::boolean OR (j->>'reached')::boolean;
INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id)
SELECT cid, CASE WHEN j->>'msg_date' IS NOT NULL THEN 'chat' ELSE 'note' END,
       'Из выгрузки: отправили сообщение в мессенджер' || CASE WHEN j->>'msg_date' IS NULL THEN ' (дата в выгрузке не указана)' ELSE '' END,
       COALESCE((j->>'msg_date')::timestamptz, now()), 'import', 'imp:' || key || ':msg'
FROM imp2 WHERE (j->>'msg')::boolean;

-- собеседования, у которых в выгрузке есть даты
INSERT INTO interviews (candidate_id, vacancy_id, scheduled_at, status, comment)
SELECT i.cid, ap.vacancy_id, COALESCE((i.j->>'came_date')::timestamptz, (i.j->>'ready_date')::timestamptz),
       CASE WHEN i.j->>'came_date' IS NOT NULL THEN 'done' ELSE 'planned' END, 'Из выгрузки врачей'
FROM imp2 i LEFT JOIN applications ap ON ap.candidate_id = i.cid WHERE i.j->>'came_date' IS NOT NULL OR i.j->>'ready_date' IS NOT NULL;

-- «перезвонить» из комментариев → задачи без срока (видны в «Напоминания», срок назначит рекрутёр)
INSERT INTO tasks (title, candidate_id, kind)
SELECT 'Перезвонить: ' || left(array_to_string(ARRAY(SELECT jsonb_array_elements_text(j->'comments')), ' | '), 140), cid, 'call'
FROM imp2 WHERE (j->>'task_callback')::boolean;

SELECT 'загружено врачей' AS итог, count(*) FROM imp2
UNION ALL SELECT 'пропущено (уже были)', (SELECT jsonb_array_length(arr) FROM imp LIMIT 1) - (SELECT count(*) FROM imp2);
