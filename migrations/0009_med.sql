-- Медицинский профиль соискателя (врачи): специальности, стаж, категория, график, занятость.
-- med = {"specialties": [...], "exp_years": 12, "category": "...", "degree": "...", "reviews": 47, "profile_url": "...",
--        "schedule": "текст", "schedule_status": "offered|agreed", "employment": "...", "extra_phones": [...]}
ALTER TABLE candidates ADD COLUMN med JSONB NOT NULL DEFAULT '{}';
CREATE INDEX candidates_med_gin ON candidates USING gin (med jsonb_path_ops);
