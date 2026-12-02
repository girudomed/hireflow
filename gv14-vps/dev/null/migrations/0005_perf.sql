-- Индексы под аналитику и списки на десятках тысяч соискателей
CREATE INDEX IF NOT EXISTS status_log_cand_idx   ON status_log (candidate_id, at);
CREATE INDEX IF NOT EXISTS candidates_created_idx ON candidates (created_at DESC);
CREATE INDEX IF NOT EXISTS applications_moved_idx ON applications (moved_at);
CREATE INDEX IF NOT EXISTS interviews_status_idx  ON interviews (status, scheduled_at);
CREATE INDEX IF NOT EXISTS audit_action_idx       ON audit_log (action, at DESC);
