-- Диалоги при смене этапа: причины по типам, детали собеседований, журнал переносов, «резерв до».

-- справочник причин теперь общий: kind = для какого действия причина
ALTER TABLE reject_reasons ADD COLUMN kind TEXT NOT NULL DEFAULT 'reject'
    CHECK (kind IN ('reject', 'cancel', 'no_show', 'reschedule'));

INSERT INTO reject_reasons (name, sort, kind) VALUES
    ('Соискатель отказался', 10, 'cancel'),
    ('Нашёл другую работу', 20, 'cancel'),
    ('Вакансия закрыта / закрыли набор', 30, 'cancel'),
    ('Не подходит по условиям', 40, 'cancel'),
    ('Мы выбрали другого кандидата', 50, 'cancel'),
    ('Другое', 100, 'cancel'),
    ('Не отвечает на звонки и сообщения', 10, 'no_show'),
    ('Забыл / перепутал время', 20, 'no_show'),
    ('Заболел / семейные обстоятельства', 30, 'no_show'),
    ('Не смог добраться', 40, 'no_show'),
    ('Передумал, но не предупредил', 50, 'no_show'),
    ('Другое', 100, 'no_show'),
    ('Просит соискатель: неудобное время', 10, 'reschedule'),
    ('Просит соискатель: заболел', 20, 'reschedule'),
    ('Просит соискатель: другие дела', 30, 'reschedule'),
    ('Перенос с нашей стороны: занят интервьюер', 40, 'reschedule'),
    ('Перенос с нашей стороны: помещение / технические причины', 50, 'reschedule'),
    ('Другое', 100, 'reschedule');

-- детали собеседования
ALTER TABLE interviews
    ADD COLUMN reason_id        BIGINT REFERENCES reject_reasons(id) ON DELETE SET NULL,
    ADD COLUMN initiator        TEXT CHECK (initiator IN ('candidate', 'company')),
    ADD COLUMN outcome          TEXT CHECK (outcome IN ('suitable', 'maybe', 'unsuitable')),
    ADD COLUMN result_comment   TEXT,
    ADD COLUMN confirmed_at     TIMESTAMPTZ,
    ADD COLUMN confirmed_via    TEXT,
    ADD COLUMN done_at          TIMESTAMPTZ,
    ADD COLUMN reschedule_count INT NOT NULL DEFAULT 0;

-- история действий по собеседованию (перенос: было → стало, причины, кто)
CREATE TABLE interview_log (
    id           BIGSERIAL PRIMARY KEY,
    interview_id BIGINT NOT NULL REFERENCES interviews(id) ON DELETE CASCADE,
    user_id      BIGINT REFERENCES users(id) ON DELETE SET NULL,
    at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    event        TEXT NOT NULL,
    from_at      TIMESTAMPTZ,
    to_at        TIMESTAMPTZ,
    reason_id    BIGINT REFERENCES reject_reasons(id) ON DELETE SET NULL,
    initiator    TEXT,
    comment      TEXT
);
CREATE INDEX interview_log_iv_idx ON interview_log (interview_id, at);

-- резерв: до какой даты, когда вернуться к кандидату
ALTER TABLE applications ADD COLUMN reserve_until DATE;
