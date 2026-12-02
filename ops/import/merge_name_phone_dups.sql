-- Карточки, где номер телефона был записан прямо в ФИО («Иванов Иван - 7917…»): склеить с основной карточкой врача
-- (этап, отклик, история, задачи переходят к ней), дубль удалить. Если основной карточки нет — очистить имя и ключ.
-- Номера дописываются отдельно: patch_phones.sql с новой нормализацией.
CREATE TEMP TABLE dup AS
SELECT c.id AS dirty, trim(both ' -,' FROM regexp_replace(c.full_name, '\s+-\s+.*$|\s*📱.*$', '')) AS clean
FROM candidates c WHERE c.full_name ~ '[0-9]{6}'
UNION
-- строки выгрузки без ссылки на профиль, у которых есть карточка того же врача с профилем
SELECT c.id, c.full_name FROM candidates c JOIN external_refs er ON er.candidate_id = c.id AND er.system = 'prodoctorov' AND er.ext_id LIKE 'n:%'
WHERE EXISTS (SELECT 1 FROM candidates k JOIN external_refs ek ON ek.candidate_id = k.id AND ek.system = 'prodoctorov' AND ek.ext_id LIKE 'p%' WHERE lower(k.full_name) = lower(c.full_name) AND k.id <> c.id);

ALTER TABLE dup ADD COLUMN target BIGINT;
UPDATE dup d SET target = (SELECT c.id FROM candidates c JOIN external_refs er ON er.candidate_id = c.id AND er.system = 'prodoctorov' AND er.ext_id LIKE 'p%'
                           WHERE lower(c.full_name) = lower(d.clean) AND c.id <> d.dirty ORDER BY c.id LIMIT 1);

-- перенос к основной карточке
UPDATE applications ap SET candidate_id = d.target FROM dup d
 WHERE ap.candidate_id = d.dirty AND d.target IS NOT NULL AND NOT EXISTS (SELECT 1 FROM applications x WHERE x.candidate_id = d.target AND x.vacancy_id = ap.vacancy_id);
UPDATE candidates t SET status_id = COALESCE(t.status_id, s.status_id), tags = ARRAY(SELECT DISTINCT unnest(t.tags || s.tags)), updated_at = now()
  FROM dup d JOIN candidates s ON s.id = d.dirty WHERE t.id = d.target;
UPDATE activities a SET candidate_id = d.target, external_id = CASE WHEN a.external_id IS NULL THEN NULL ELSE a.external_id || ':m' END FROM dup d WHERE a.candidate_id = d.dirty AND d.target IS NOT NULL;
UPDATE tasks t SET candidate_id = d.target FROM dup d WHERE t.candidate_id = d.dirty AND d.target IS NOT NULL;
UPDATE status_log l SET candidate_id = d.target FROM dup d WHERE l.candidate_id = d.dirty AND d.target IS NOT NULL;
DELETE FROM candidates c USING dup d WHERE c.id = d.dirty AND d.target IS NOT NULL;

-- без основной карточки: очистить имя, ключ и поиск
UPDATE external_refs er SET ext_id = 'n:' || lower(d.clean) FROM dup d WHERE er.candidate_id = d.dirty AND d.target IS NULL AND er.system = 'prodoctorov';
UPDATE candidates c SET full_name = d.clean, search = regexp_replace(c.search, '\s+-\s+.*$', ''), updated_at = now() FROM dup d WHERE c.id = d.dirty AND d.target IS NULL;

SELECT 'склеено с основной карточкой', count(*) FROM dup WHERE target IS NOT NULL
UNION ALL SELECT 'очищено имя', count(*) FROM dup WHERE target IS NULL;
