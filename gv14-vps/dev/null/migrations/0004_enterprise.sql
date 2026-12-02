-- Безопасность, аудит, оценки, автоматизации ------------------------------------------------

-- роль «только просмотр»
ALTER TABLE users DROP CONSTRAINT IF EXISTS users_role_check;
ALTER TABLE users ADD CONSTRAINT users_role_check CHECK (role IN ('admin', 'recruiter', 'viewer'));

-- двухфакторная аутентификация (TOTP) и служебные поля
ALTER TABLE users
    ADD COLUMN totp_secret    TEXT,
    ADD COLUMN totp_enabled   BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN recovery_codes TEXT[] NOT NULL DEFAULT '{}',      -- sha256 одноразовых кодов
    ADD COLUMN last_login_at  TIMESTAMPTZ,
    ADD COLUMN pw_changed_at  TIMESTAMPTZ NOT NULL DEFAULT now();

-- сессии: откуда и когда (список в профиле, «выйти везде»)
ALTER TABLE sessions
    ADD COLUMN ip         TEXT,
    ADD COLUMN ua         TEXT,
    ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN last_seen  TIMESTAMPTZ NOT NULL DEFAULT now();

-- вход, прошедший пароль и ждущий код 2FA
CREATE TABLE pending_2fa (
    token      TEXT PRIMARY KEY,
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL,
    tries      INT NOT NULL DEFAULT 0
);

-- журнал действий (кто, что, когда, откуда) — не редактируется из интерфейса
CREATE TABLE audit_log (
    id        BIGSERIAL PRIMARY KEY,
    at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    user_id   BIGINT,
    user_name TEXT NOT NULL DEFAULT '',
    action    TEXT NOT NULL,
    entity    TEXT NOT NULL DEFAULT '',
    entity_id BIGINT,
    summary   TEXT NOT NULL DEFAULT '',
    ip        TEXT NOT NULL DEFAULT ''
);
CREATE INDEX audit_at_idx     ON audit_log (at DESC);
CREATE INDEX audit_entity_idx ON audit_log (entity, entity_id);
CREATE INDEX audit_user_idx   ON audit_log (user_id, at DESC);

-- структурная оценка кандидата (scorecard): оценки по критериям + рекомендация
CREATE TABLE scorecards (
    id             BIGSERIAL PRIMARY KEY,
    candidate_id   BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    vacancy_id     BIGINT REFERENCES vacancies(id) ON DELETE SET NULL,
    user_id        BIGINT REFERENCES users(id) ON DELETE SET NULL,
    recommendation TEXT NOT NULL CHECK (recommendation IN ('strong_yes', 'yes', 'no', 'strong_no')),
    criteria       JSONB NOT NULL DEFAULT '{}',
    comment        TEXT NOT NULL DEFAULT '',
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX scorecards_cand_idx ON scorecards (candidate_id, created_at DESC);

-- автоматизации: «когда соискатель попал в статус — создать задачу / записать комментарий»
CREATE TABLE automations (
    id        BIGSERIAL PRIMARY KEY,
    name      TEXT NOT NULL,
    status_id BIGINT NOT NULL REFERENCES statuses(id) ON DELETE CASCADE,
    action    TEXT NOT NULL CHECK (action IN ('task', 'note', 'assign_me')),
    title     TEXT NOT NULL DEFAULT '',
    due_hours INT NOT NULL DEFAULT 24,
    active    BOOLEAN NOT NULL DEFAULT TRUE,
    runs      INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX automations_status_idx ON automations (status_id) WHERE active;
