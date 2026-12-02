-- Дописывает недостающие номера уже загруженным врачам (по ключу профиля), не трогая то, что правили в кабинете.
-- Использование: make_load.py-подобная обёртка: BEGIN; CREATE TEMP TABLE imp (arr jsonb); INSERT ...; \i patch_phones.sql; COMMIT;
UPDATE candidates c SET
    phone = COALESCE(NULLIF(c.phone, ''), e.j->>'phone'),
    med = CASE WHEN e.j->'med' ? 'extra_phones' THEN c.med || jsonb_build_object('extra_phones',
              (SELECT jsonb_agg(DISTINCT x) FROM jsonb_array_elements_text(COALESCE(c.med->'extra_phones', '[]'::jsonb) || (e.j->'med'->'extra_phones')) x)) ELSE c.med END,
    updated_at = now()
FROM imp, jsonb_array_elements(imp.arr) AS e(j), external_refs er
WHERE er.system = 'prodoctorov' AND er.ext_id = e.j->>'key' AND er.candidate_id = c.id
  AND ((c.phone IS NULL OR c.phone = '') AND e.j->>'phone' IS NOT NULL OR (e.j->'med' ? 'extra_phones' AND NOT (COALESCE(c.med->'extra_phones', '[]'::jsonb) @> (e.j->'med'->'extra_phones'))));
SELECT 'всего с телефоном', count(*) FROM candidates WHERE phone IS NOT NULL AND phone <> '';
