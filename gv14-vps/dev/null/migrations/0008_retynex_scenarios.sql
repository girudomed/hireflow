-- Retynex: чаты, сообщения, звонки и разборы диалогов — ТОЛЬКО по контактам, которые есть в HireFlow.
-- Сценарии обработки (обзвон базы, дожим), типы задач и привязка к календарю.

-- ключ сопоставления с Retynex: последние 10 цифр телефона (считает триггер, работает для импорта/API/слияния)
ALTER TABLE candidates ADD COLUMN phone10 TEXT;
CREATE OR REPLACE FUNCTION candidates_set_phone10() RETURNS trigger AS $$
DECLARE d TEXT;
BEGIN
    d := regexp_replace(COALESCE(NEW.phone, ''), '\D', '', 'g');
    NEW.phone10 := CASE WHEN length(d) >= 10 THEN right(d, 10) ELSE NULL END;
    RETURN NEW;
END $$ LANGUAGE plpgsql;
CREATE TRIGGER candidates_phone10_trg BEFORE INSERT OR UPDATE OF phone ON candidates
    FOR EACH ROW EXECUTE FUNCTION candidates_set_phone10();
UPDATE candidates SET phone = phone WHERE phone IS NOT NULL;
CREATE INDEX candidates_phone10_idx ON candidates (phone10) WHERE phone10 IS NOT NULL;
-- когда последний раз искали историю этого номера в Retynex (NULL — ещё не искали, нужен полный проход)
ALTER TABLE candidates ADD COLUMN rx_checked_at TIMESTAMPTZ;

CREATE TABLE rx_state (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE rx_chats (
    id              TEXT PRIMARY KEY,
    candidate_id    BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    channel         TEXT NOT NULL DEFAULT 'unknown',
    phone10         TEXT,
    title           TEXT,
    last_message_at TIMESTAMPTZ,
    unanswered      INT NOT NULL DEFAULT 0,
    msgs_synced_at  TIMESTAMPTZ
);
CREATE INDEX rx_chats_cand_idx ON rx_chats (candidate_id);
CREATE INDEX rx_chats_last_idx ON rx_chats (last_message_at DESC);

CREATE TABLE rx_messages (
    id           TEXT PRIMARY KEY,
    chat_id      TEXT NOT NULL REFERENCES rx_chats(id) ON DELETE CASCADE,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    direction    TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound')),
    kind         TEXT,
    body         TEXT,
    sent_at      TIMESTAMPTZ NOT NULL,
    delivery     TEXT,
    is_deleted   BOOLEAN NOT NULL DEFAULT FALSE,
    is_edited    BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX rx_messages_chat_idx ON rx_messages (chat_id, sent_at);
CREATE INDEX rx_messages_cand_idx ON rx_messages (candidate_id, sent_at);

CREATE TABLE rx_calls (
    id           TEXT PRIMARY KEY,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    direction    TEXT NOT NULL,
    outcome      TEXT NOT NULL DEFAULT 'unknown',
    started_at   TIMESTAMPTZ NOT NULL,
    duration_sec INT,
    from_number  TEXT,
    to_number    TEXT,
    operator_id  TEXT,
    analysis     TEXT,
    booked       BOOLEAN,
    score        NUMERIC,
    category     TEXT,
    transcript   TEXT
);
CREATE INDEX rx_calls_cand_idx ON rx_calls (candidate_id, started_at DESC);
CREATE INDEX rx_calls_time_idx ON rx_calls (started_at DESC);

CREATE TABLE rx_dialogs (
    id               TEXT PRIMARY KEY,
    candidate_id     BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    chat_id          TEXT,
    started_at       TIMESTAMPTZ,
    ended_at         TIMESTAMPTZ,
    state            TEXT,
    needs_attention  BOOLEAN NOT NULL DEFAULT FALSE,
    deal_probability INT,
    operator_score   INT,
    quality_score    INT,
    intent           TEXT,
    conclusion       TEXT,
    next_action      TEXT,
    messages         INT,
    category         TEXT,
    operator_id      TEXT,
    operator_name    TEXT
);
CREATE INDEX rx_dialogs_cand_idx ON rx_dialogs (candidate_id, started_at DESC);
CREATE INDEX rx_dialogs_chat_idx ON rx_dialogs (chat_id);

-- кто есть кто в Retynex → сотрудник HireFlow (для статистики по рекрутёрам)
CREATE TABLE rx_operators (
    id      TEXT PRIMARY KEY,
    name    TEXT NOT NULL,
    user_id BIGINT REFERENCES users(id) ON DELETE SET NULL
);

-- ───────── сценарии обработки ─────────
-- steps: [{"day": 0, "time": "11:00", "kind": "call|message|task", "title": "…", "body": "текст сообщения"}]
CREATE TABLE scenarios (
    id            BIGSERIAL PRIMARY KEY,
    name          TEXT NOT NULL,
    description   TEXT,
    steps         JSONB NOT NULL DEFAULT '[]',
    skip_weekends BOOLEAN NOT NULL DEFAULT TRUE,
    stop_on_reply BOOLEAN NOT NULL DEFAULT TRUE,
    active        BOOLEAN NOT NULL DEFAULT TRUE,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE scenario_runs (
    id           BIGSERIAL PRIMARY KEY,
    scenario_id  BIGINT NOT NULL REFERENCES scenarios(id) ON DELETE CASCADE,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    started_by   BIGINT REFERENCES users(id) ON DELETE SET NULL,
    started_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'done', 'stopped')),
    stop_reason  TEXT,
    finished_at  TIMESTAMPTZ
);
CREATE INDEX scenario_runs_cand_idx ON scenario_runs (candidate_id, status);
CREATE UNIQUE INDEX scenario_runs_active_uidx ON scenario_runs (scenario_id, candidate_id) WHERE status = 'active';

-- задачи: тип (звонок/сообщение/встреча), привязка к шагу сценария, результат, длительность для календаря
ALTER TABLE tasks
    ADD COLUMN kind         TEXT NOT NULL DEFAULT 'task' CHECK (kind IN ('task', 'call', 'message', 'visit')),
    ADD COLUMN run_id       BIGINT REFERENCES scenario_runs(id) ON DELETE CASCADE,
    ADD COLUMN step         INT,
    ADD COLUMN body         TEXT,
    ADD COLUMN outcome      TEXT,
    ADD COLUMN duration_min INT NOT NULL DEFAULT 15;
CREATE INDEX tasks_run_idx ON tasks (run_id) WHERE run_id IS NOT NULL;
CREATE INDEX tasks_due_idx ON tasks (due_at) WHERE NOT done;

-- ссылка на календарь в телефоне (ICS): личный секретный токен
ALTER TABLE users ADD COLUMN ics_token TEXT UNIQUE;

-- готовые сценарии
INSERT INTO scenarios (name, description, steps, skip_weekends, stop_on_reply) VALUES
('Обзвон базы (холодный контакт)', 'Первичный обзвон из базы: звонок, сообщение, повторные попытки и закрытие.',
 '[{"day":0,"time":"11:00","kind":"call","title":"Первичный звонок: представиться, уточнить интерес к вакансии"},
   {"day":0,"time":"14:00","kind":"message","title":"Если не дозвонились — написать в мессенджер","body":"Здравствуйте, {имя}! Звонили вам по поводу работы. Удобно ли сейчас поговорить? Когда лучше перезвонить?"},
   {"day":1,"time":"16:00","kind":"call","title":"Повторный звонок (другое время)"},
   {"day":3,"time":"12:00","kind":"call","title":"Третья попытка дозвона"},
   {"day":7,"time":"11:00","kind":"message","title":"Финальное сообщение","body":"{имя}, вакансия ещё актуальна. Если интересно — напишите, подберём удобное время для встречи."}]',
 TRUE, TRUE),
('Приглашение на собеседование', 'После положительного разговора: подтвердить встречу, напомнить, выяснить причину неявки.',
 '[{"day":0,"time":"12:00","kind":"message","title":"Отправить адрес и время собеседования","body":"{имя}, ждём вас на собеседование. Адрес и время отправили выше. Подтвердите, пожалуйста, что сможете прийти."},
   {"day":1,"time":"10:00","kind":"call","title":"Позвонить и подтвердить собеседование"},
   {"day":2,"time":"10:00","kind":"message","title":"Напоминание накануне","body":"{имя}, напоминаем про собеседование. Если планы изменились — напишите, перенесём."}]',
 FALSE, TRUE),
('Возврат из резерва', 'Вернуться к кандидату из резерва: узнать актуальность и предложить вакансию.',
 '[{"day":0,"time":"11:00","kind":"call","title":"Позвонить: актуален ли поиск работы"},
   {"day":2,"time":"15:00","kind":"message","title":"Сообщение с актуальными вакансиями","body":"{имя}, добрый день! У нас открылись вакансии, возможно, подойдут вам. Интересно?"}]',
 TRUE, TRUE);
