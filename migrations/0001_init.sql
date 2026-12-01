-- HireFlow: схема по образцу устройства WorkHere (воронки, статусы-группы, собеседования, отклики).
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- ───────── пользователи и сессии ─────────
CREATE TABLE users (
    id            BIGSERIAL PRIMARY KEY,
    email         TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role          TEXT NOT NULL DEFAULT 'recruiter' CHECK (role IN ('admin', 'recruiter')),
    active        BOOLEAN NOT NULL DEFAULT TRUE,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE sessions (
    token      TEXT PRIMARY KEY,
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX sessions_user_idx ON sessions(user_id);

-- ───────── воронки и статусы ─────────
CREATE TABLE funnels (
    id         BIGSERIAL PRIMARY KEY,
    name       TEXT NOT NULL,
    is_default BOOLEAN NOT NULL DEFAULT FALSE,
    archived   BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- grp: work = «В работе», reject = «Отказ», final = «Финальный», reserve = «Резерв»
-- interview_state: статус воронки, в который кандидат переходит при смене статуса собеседования
CREATE TABLE statuses (
    id              BIGSERIAL PRIMARY KEY,
    funnel_id       BIGINT NOT NULL REFERENCES funnels(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    grp             TEXT NOT NULL CHECK (grp IN ('work', 'reject', 'final', 'reserve')),
    sort            INT NOT NULL,
    color           TEXT NOT NULL DEFAULT 'slate',
    is_hired        BOOLEAN NOT NULL DEFAULT FALSE,
    interview_state TEXT CHECK (interview_state IN ('planned', 'confirmed', 'done', 'no_show', 'rescheduled', 'cancelled'))
);
CREATE INDEX statuses_funnel_idx ON statuses (funnel_id, sort);

CREATE TABLE reject_reasons (
    id     BIGSERIAL PRIMARY KEY,
    name   TEXT NOT NULL,
    sort   INT NOT NULL DEFAULT 0,
    active BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE custom_fields (
    id      BIGSERIAL PRIMARY KEY,
    name    TEXT NOT NULL,
    kind    TEXT NOT NULL DEFAULT 'text' CHECK (kind IN ('text', 'number', 'date', 'select')),
    options TEXT[] NOT NULL DEFAULT '{}',
    sort    INT NOT NULL DEFAULT 0
);

INSERT INTO funnels (name, is_default) VALUES ('Базовая воронка', TRUE);

INSERT INTO statuses (funnel_id, name, grp, sort, color, is_hired, interview_state)
SELECT f.id, v.name, v.grp, v.sort, v.color, v.is_hired, v.st
FROM funnels f, (VALUES
    ('Взят в работу',                         'work',    10,  'slate',   FALSE, NULL::text),
    ('Телефонное интервью',                   'work',    20,  'sky',     FALSE, NULL),
    ('Приглашён на собеседование',            'work',    30,  'indigo',  FALSE, 'planned'),
    ('Подтвердил собеседование',              'work',    40,  'violet',  FALSE, 'confirmed'),
    ('Перенос собеседования',                 'work',    50,  'amber',   FALSE, 'rescheduled'),
    ('Проведено собеседование',               'work',    60,  'teal',    FALSE, 'done'),
    ('Не пришёл на собеседование',            'work',    70,  'orange',  FALSE, 'no_show'),
    ('Вы отменили собеседование',             'work',    80,  'zinc',    FALSE, 'cancelled'),
    ('Приглашён / оффер',                     'final',  110,  'lime',    FALSE, NULL),
    ('Приглашение на работу принял',          'final',  120,  'emerald', TRUE,  NULL),
    ('Резерв',                                'reserve',150,  'yellow',  FALSE, NULL),
    ('Отказ после собеседования',             'reject', 210,  'rose',    FALSE, NULL),
    ('Соискатель отказался от собеседования', 'reject', 220,  'rose',    FALSE, NULL),
    ('Не подтвердил выход на работу',         'reject', 230,  'rose',    FALSE, NULL),
    ('Не подошёл',                            'reject', 240,  'red',     FALSE, NULL),
    ('Чёрный список',                         'reject', 250,  'gray',    FALSE, NULL)
) AS v(name, grp, sort, color, is_hired, st)
WHERE f.is_default;

INSERT INTO reject_reasons (name, sort) VALUES
    ('Не подходит по опыту', 10),
    ('Не подходит по зарплате', 20),
    ('Не подходит по графику / адресу', 30),
    ('Не выходит на связь', 40),
    ('Отказался сам', 50),
    ('Нашёл другую работу', 60),
    ('Другое', 100);

-- ───────── вакансии ─────────
CREATE TABLE vacancies (
    id          BIGSERIAL PRIMARY KEY,
    title       TEXT NOT NULL,
    company     TEXT,
    department  TEXT,
    city        TEXT,
    address     TEXT,
    employment  TEXT,
    salary_from INT,
    salary_to   INT,
    currency    TEXT NOT NULL DEFAULT 'RUB',
    description TEXT,
    status      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused', 'archived')),
    owner_id    BIGINT REFERENCES users(id) ON DELETE SET NULL,
    funnel_id   BIGINT NOT NULL REFERENCES funnels(id),
    plan_hires  INT NOT NULL DEFAULT 1,
    deadline    DATE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    archived_at TIMESTAMPTZ
);

-- ───────── кандидаты ─────────
CREATE TABLE candidates (
    id                 BIGSERIAL PRIMARY KEY,
    full_name          TEXT NOT NULL,
    birth_date         DATE,
    email              TEXT,
    phone              TEXT,
    telegram           TEXT,
    city               TEXT,
    job_title          TEXT,
    company            TEXT,                 -- прошлое / текущее место работы
    experience         TEXT CHECK (experience IN ('none', 'lt1', '1-3', '3-5', '5-10', '10plus')),
    salary_expectation INT,
    currency           TEXT NOT NULL DEFAULT 'RUB',
    source             TEXT,
    link               TEXT,
    summary            TEXT,
    tags               TEXT[] NOT NULL DEFAULT '{}',
    rating             INT NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
    owner_id           BIGINT REFERENCES users(id) ON DELETE SET NULL,
    status_id          BIGINT REFERENCES statuses(id) ON DELETE SET NULL,  -- NULL = «Новый», без статуса
    consent            TEXT NOT NULL DEFAULT 'none' CHECK (consent IN ('none', 'requested', 'given')),
    consent_at         TIMESTAMPTZ,
    custom             JSONB NOT NULL DEFAULT '{}',
    archived           BOOLEAN NOT NULL DEFAULT FALSE,
    viewed             BOOLEAN NOT NULL DEFAULT FALSE,
    search             TEXT NOT NULL DEFAULT '',
    email_norm         TEXT,
    phone_norm         TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX candidates_search_trgm ON candidates USING gin (search gin_trgm_ops);
CREATE INDEX candidates_tags_idx    ON candidates USING gin (tags);
CREATE INDEX candidates_status_idx  ON candidates (status_id);
CREATE INDEX candidates_source_idx  ON candidates (source);
CREATE INDEX candidates_city_idx    ON candidates (city);
CREATE INDEX candidates_owner_idx   ON candidates (owner_id);
CREATE INDEX candidates_updated_idx ON candidates (updated_at DESC);
CREATE INDEX candidates_email_idx   ON candidates (email_norm);
CREATE INDEX candidates_phone_idx   ON candidates (phone_norm);

-- ───────── отклики: кандидат × вакансия, со статусом воронки ─────────
CREATE TABLE applications (
    id               BIGSERIAL PRIMARY KEY,
    candidate_id     BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    vacancy_id       BIGINT NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    status_id        BIGINT REFERENCES statuses(id) ON DELETE SET NULL,   -- NULL = новый отклик
    sort             INT NOT NULL DEFAULT 0,
    reject_reason_id BIGINT REFERENCES reject_reasons(id) ON DELETE SET NULL,
    reject_comment   TEXT,
    cover_letter     TEXT,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    moved_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (candidate_id, vacancy_id)
);
CREATE INDEX applications_vacancy_idx ON applications (vacancy_id, status_id, sort);
CREATE INDEX applications_status_idx  ON applications (status_id);

-- журнал переходов между статусами (для отчёта «Движение статусов»)
CREATE TABLE status_log (
    id             BIGSERIAL PRIMARY KEY,
    candidate_id   BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    application_id BIGINT REFERENCES applications(id) ON DELETE SET NULL,
    vacancy_id     BIGINT REFERENCES vacancies(id) ON DELETE SET NULL,
    user_id        BIGINT REFERENCES users(id) ON DELETE SET NULL,
    from_status_id BIGINT REFERENCES statuses(id) ON DELETE SET NULL,
    to_status_id   BIGINT REFERENCES statuses(id) ON DELETE SET NULL,
    at             TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX status_log_at_idx ON status_log (at);
CREATE INDEX status_log_to_idx ON status_log (to_status_id, at);

-- ───────── история общения ─────────
CREATE TABLE activities (
    id             BIGSERIAL PRIMARY KEY,
    candidate_id   BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    application_id BIGINT REFERENCES applications(id) ON DELETE SET NULL,
    user_id        BIGINT REFERENCES users(id) ON DELETE SET NULL,
    kind           TEXT NOT NULL CHECK (kind IN ('note', 'call', 'chat', 'email', 'meeting', 'stage', 'system')),
    body           TEXT NOT NULL DEFAULT '',
    occurred_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX activities_candidate_idx ON activities (candidate_id, occurred_at DESC);
CREATE INDEX activities_recent_idx    ON activities (occurred_at DESC);

-- ───────── собеседования ─────────
CREATE TABLE interviews (
    id             BIGSERIAL PRIMARY KEY,
    candidate_id   BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    vacancy_id     BIGINT REFERENCES vacancies(id) ON DELETE SET NULL,
    scheduled_at   TIMESTAMPTZ NOT NULL,
    duration_min   INT NOT NULL DEFAULT 30,
    kind           TEXT NOT NULL DEFAULT 'office' CHECK (kind IN ('phone', 'office', 'video')),
    location       TEXT,
    status         TEXT NOT NULL DEFAULT 'planned'
                   CHECK (status IN ('planned', 'confirmed', 'done', 'no_show', 'rescheduled', 'cancelled')),
    interviewer_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
    comment        TEXT,
    created_by     BIGINT REFERENCES users(id) ON DELETE SET NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX interviews_time_idx      ON interviews (scheduled_at);
CREATE INDEX interviews_candidate_idx ON interviews (candidate_id);

-- ───────── офферы и файлы ─────────
CREATE TABLE offers (
    id           BIGSERIAL PRIMARY KEY,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    vacancy_id   BIGINT REFERENCES vacancies(id) ON DELETE SET NULL,
    position     TEXT NOT NULL,
    salary       INT,
    start_date   DATE,
    status       TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'sent', 'accepted', 'declined')),
    comment      TEXT,
    created_by   BIGINT REFERENCES users(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX offers_candidate_idx ON offers (candidate_id);

CREATE TABLE files (
    id           BIGSERIAL PRIMARY KEY,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    mime         TEXT,
    size         BIGINT NOT NULL DEFAULT 0,
    stored       TEXT NOT NULL,
    uploaded_by  BIGINT REFERENCES users(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX files_candidate_idx ON files (candidate_id);

-- ───────── напоминания (задачи) ─────────
CREATE TABLE tasks (
    id           BIGSERIAL PRIMARY KEY,
    title        TEXT NOT NULL,
    due_at       TIMESTAMPTZ,
    done         BOOLEAN NOT NULL DEFAULT FALSE,
    done_at      TIMESTAMPTZ,
    assignee_id  BIGINT REFERENCES users(id) ON DELETE SET NULL,
    candidate_id BIGINT REFERENCES candidates(id) ON DELETE CASCADE,
    created_by   BIGINT REFERENCES users(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX tasks_open_idx      ON tasks (assignee_id, due_at) WHERE NOT done;
CREATE INDEX tasks_candidate_idx ON tasks (candidate_id);
