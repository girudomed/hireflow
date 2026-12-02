-- Приводит нестандартные названия специальностей к справочнику (без дублей внутри одного врача).
WITH m(src, dst) AS (VALUES
  ('Имплантолог', 'Стоматолог-имплантолог'), ('Больше ортопед', 'Стоматолог-ортопед'), ('Хирург', 'Стоматолог-хирург'),
  ('Стоматолог ортопед', 'Стоматолог-ортопед'), ('Ортопед', 'Стоматолог-ортопед'), ('Стоматолог ортопед хирург', 'Стоматолог-ортопед|Стоматолог-хирург')),
fixed AS (
  SELECT c.id, jsonb_agg(DISTINCT x ORDER BY x) AS specs
  FROM candidates c, jsonb_array_elements_text(c.med->'specialties') sp
  LEFT JOIN m ON m.src = sp, LATERAL unnest(string_to_array(COALESCE(m.dst, sp), '|')) x
  WHERE c.med ? 'specialties' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(c.med->'specialties') s2 JOIN m ON m.src = s2)
  GROUP BY c.id)
UPDATE candidates c SET med = jsonb_set(c.med, '{specialties}', f.specs) FROM fixed f WHERE f.id = c.id;
