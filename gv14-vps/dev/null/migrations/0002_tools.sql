-- Шаблоны сообщений, публичная ссылка отклика, API-токены и вебхуки

CREATE TABLE message_templates (
    id         BIGSERIAL PRIMARY KEY,
    name       TEXT NOT NULL,
    body       TEXT NOT NULL,
    sort       INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO message_templates (name, body, sort) VALUES
 ('Первый контакт', 'Здравствуйте, {имя}! Меня зовут {рекрутёр}. Увидели ваш отклик на вакансию «{вакансия}». Удобно сейчас коротко пообщаться?', 1),
 ('Приглашение на собеседование', 'Здравствуйте, {имя}! Приглашаем вас на собеседование по вакансии «{вакансия}»{дата}. Адрес: {адрес}. Подтвердите, пожалуйста, что вам удобно.', 2),
 ('Напоминание о собеседовании', 'Здравствуйте, {имя}! Напоминаем про собеседование{дата}. Адрес: {адрес}. Если планы изменились — напишите, перенесём.', 3),
 ('Предложение о работе', 'Здравствуйте, {имя}! По итогам собеседования хотим предложить вам должность «{вакансия}». Когда вам удобно обсудить условия?', 4),
 ('Вежливый отказ', 'Здравствуйте, {имя}! Спасибо, что откликнулись на вакансию «{вакансия}». К сожалению, сейчас мы не готовы сделать предложение, но сохраним ваше резюме в базе и обязательно вернёмся при подходящей вакансии.', 5);

-- публичная ссылка для откликов: /apply/<token>; NULL = выключена
ALTER TABLE vacancies ADD COLUMN apply_token TEXT UNIQUE;

CREATE TABLE api_tokens (
    id           BIGSERIAL PRIMARY KEY,
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,   -- sha256 токена; сам токен показывается один раз
    prefix       TEXT NOT NULL,
    active       BOOLEAN NOT NULL DEFAULT TRUE,
    created_by   BIGINT REFERENCES users(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ
);

CREATE TABLE webhooks (
    id          BIGSERIAL PRIMARY KEY,
    name        TEXT NOT NULL,
    url         TEXT NOT NULL,
    secret      TEXT NOT NULL,
    events      TEXT[] NOT NULL DEFAULT '{}',   -- пусто = все события
    active      BOOLEAN NOT NULL DEFAULT TRUE,
    last_status INT,
    last_error  TEXT,
    last_at     TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
