-- Полный API: права токенов, внешние идентификаторы, идемпотентные записи истории

ALTER TABLE api_tokens ADD COLUMN scope TEXT NOT NULL DEFAULT 'write' CHECK (scope IN ('read', 'write'));

-- связь соискателя с записью во внешней системе (Retynex, hh.ru, …)
CREATE TABLE external_refs (
    candidate_id BIGINT NOT NULL REFERENCES candidates(id) ON DELETE CASCADE,
    system       TEXT NOT NULL,
    ext_id       TEXT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (system, ext_id)
);
CREATE INDEX external_refs_candidate_idx ON external_refs (candidate_id);

-- источник и внешний id записи истории: повторная отправка того же звонка/сообщения не создаёт дубль
ALTER TABLE activities ADD COLUMN source TEXT;
ALTER TABLE activities ADD COLUMN external_id TEXT;
CREATE UNIQUE INDEX activities_ext_uidx ON activities (source, external_id) WHERE external_id IS NOT NULL;
