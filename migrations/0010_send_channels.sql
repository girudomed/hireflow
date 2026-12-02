-- Отправка сообщений из HireFlow через Green API (WhatsApp): каналы, журнал отправленного, кэш проверки номеров.
CREATE TABLE send_channels (
    id             BIGSERIAL PRIMARY KEY,
    name           TEXT NOT NULL,
    kind           TEXT NOT NULL DEFAULT 'whatsapp' CHECK (kind IN ('whatsapp')),
    api_url        TEXT NOT NULL DEFAULT 'https://api.green-api.com',
    id_instance    TEXT NOT NULL,
    token_enc      TEXT NOT NULL,           -- AES-256-GCM, ключ SECRETS_KEY из окружения
    active         BOOLEAN NOT NULL DEFAULT TRUE,
    last_state     TEXT,
    last_checked   TIMESTAMPTZ,
    last_sent_at   TIMESTAMPTZ,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- всё, что отправлено из HireFlow
CREATE TABLE hf_messages (
    id           BIGSERIAL PRIMARY KEY,
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    channel      TEXT NOT NULL DEFAULT 'whatsapp',
    channel_id   BIGINT REFERENCES send_channels(id) ON DELETE SET NULL,
    user_id      BIGINT REFERENCES users(id) ON DELETE SET NULL,
    body         TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'sent' CHECK (status IN ('sent', 'failed')),
    provider_id  TEXT,
    error        TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX hf_messages_cand_idx ON hf_messages (candidate_id, created_at);

-- есть ли номер в мессенджере (результат проверки Green API)
CREATE TABLE contact_checks (
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    phone10      TEXT NOT NULL,
    exists_      BOOLEAN NOT NULL,
    checked_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (candidate_id, kind)
);

-- единый поток сообщений для статистики: Retynex + отправленное из HireFlow
-- (отправленное дублируется Retynex при следующей синхронизации — дубль отбрасываем по тексту и времени)
CREATE VIEW v_messages AS
SELECT id, chat_id, candidate_id, direction, body, sent_at FROM rx_messages
UNION ALL
SELECT 'hf-' || h.id, NULL, h.candidate_id, 'outbound', h.body, h.created_at FROM hf_messages h
WHERE h.status = 'sent' AND NOT EXISTS (
    SELECT 1 FROM rx_messages m WHERE m.candidate_id = h.candidate_id AND m.direction = 'outbound' AND m.body = h.body
      AND abs(extract(epoch FROM m.sent_at - h.created_at)) < 600);
