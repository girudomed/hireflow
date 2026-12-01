-- ТОЛЬКО для демо-стенда: правдоподобные чаты, сообщения, звонки и разборы диалогов «как из Retynex»,
-- причины переносов/отмен/неявок и итоги собеседований. Запускать после demo_seed.py и demo_backdate.sql.
-- docker compose -p hireflow-demo ... exec -T db psql -U hireflow -v ON_ERROR_STOP=1 < ops/demo_retynex.sql
BEGIN;

INSERT INTO rx_operators (id, name, user_id) VALUES
    ('op-aliya', 'Алия (рекрутёр)', (SELECT id FROM users WHERE email = 'aliya@demo.local')),
    ('op-marat', 'Марат (рекрутёр)', (SELECT id FROM users WHERE email = 'marat@demo.local')),
    ('op-hr',    'HR-менеджер',      (SELECT id FROM users WHERE role = 'admin' ORDER BY id LIMIT 1))
ON CONFLICT (id) DO NOTHING;

-- ───────── чаты ─────────
INSERT INTO rx_chats (id, candidate_id, channel, phone10, title, last_message_at, unanswered)
SELECT 'chat-' || c.id, c.id,
       (ARRAY['whatsapp','whatsapp','whatsapp','whatsapp','telegram','telegram','max','avito'])[1 + floor(random() * 8)::int],
       c.phone10, c.full_name, c.created_at, 0
FROM candidates c WHERE c.phone10 IS NOT NULL AND random() < 0.72;

-- 1. приветствие от рекрутёра
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm1-' || ch.id, ch.id, ch.candidate_id, 'outbound',
       'Здравствуйте, ' || split_part(c.full_name, ' ', 2) || '! Мы получили ваш отклик на вакансию «' ||
       COALESCE((SELECT v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1), 'в нашей клинике') ||
       '». Удобно сейчас поговорить?',
       LEAST(c.created_at + interval '1 hour' + random() * interval '3 hours', now() - interval '30 minutes'), 'read'
FROM rx_chats ch JOIN candidates c ON c.id = ch.candidate_id;

-- 2. ответ кандидата (у ~78%)
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm2-' || ch.id, ch.id, ch.candidate_id, 'inbound',
       (ARRAY['Здравствуйте! Да, вакансия актуальна','Добрый день, можно после 18:00?','Здравствуйте, расскажите подробнее об условиях и графике','Да, готова обсудить, когда удобно?','Сейчас не могу говорить, напишите, пожалуйста','Здравствуйте! Интересует, какая зарплата?'])[1 + floor(random() * 6)::int],
       m.sent_at + interval '20 minutes' + random() * interval '5 hours', NULL
FROM rx_chats ch JOIN rx_messages m ON m.id = 'm1-' || ch.id WHERE random() < 0.78;

-- 3. рекрутёр отвечает и зовёт на собеседование
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm3-' || ch.id, ch.id, ch.candidate_id, 'outbound',
       'Спасибо! Работа в центре Казани, график 5/2, оплата от 45 000 ₽ + премии. Приглашаем на собеседование — когда вам удобно?',
       LEAST(m.sent_at + interval '10 minutes' + random() * interval '2 hours', now() - interval '20 minutes'), 'read'
FROM rx_chats ch JOIN rx_messages m ON m.id = 'm2-' || ch.id WHERE random() < 0.85;

-- 4. кандидат называет время
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm4-' || ch.id, ch.id, ch.candidate_id, 'inbound',
       (ARRAY['Завтра после обеда могу','В пятницу в 15:00 подойдёт','Могу в понедельник утром','Давайте на следующей неделе, сейчас в командировке'])[1 + floor(random() * 4)::int],
       m.sent_at + interval '15 minutes' + random() * interval '4 hours', NULL
FROM rx_chats ch JOIN rx_messages m ON m.id = 'm3-' || ch.id WHERE random() < 0.62;

-- 5. рекрутёр подтверждает запись
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm5-' || ch.id, ch.id, ch.candidate_id, 'outbound',
       'Записал вас на собеседование. Адрес: ул. Баумана, 51, 2 этаж. Подтвердите, пожалуйста, что придёте.',
       LEAST(m.sent_at + interval '10 minutes' + random() * interval '90 minutes', now() - interval '10 minutes'), 'delivered'
FROM rx_chats ch JOIN rx_messages m ON m.id = 'm4-' || ch.id WHERE random() < 0.9;

-- 6. «ждут ответа»: свежие входящие, на которые мы ещё не ответили
WITH pick AS (SELECT ch.id, ch.candidate_id FROM rx_chats ch WHERE EXISTS (SELECT 1 FROM rx_messages m WHERE m.id = 'm3-' || ch.id) ORDER BY random() LIMIT 14)
INSERT INTO rx_messages (id, chat_id, candidate_id, direction, body, sent_at, delivery)
SELECT 'm6-' || p.id, p.id, p.candidate_id, 'inbound',
       (ARRAY['Подскажите, а можно перенести на другой день?','А есть ли удалённый формат?','Добрый день! Я пока не получила адрес, пришлите пожалуйста','Здравствуйте, вакансия ещё актуальна?','Могу прийти сегодня после 17:00, получится?'])[1 + floor(random() * 5)::int],
       now() - (random() * interval '30 hours') - interval '15 minutes', NULL
FROM pick p;

UPDATE rx_chats ch SET
    last_message_at = (SELECT max(sent_at) FROM rx_messages m WHERE m.chat_id = ch.id),
    msgs_synced_at = now(),
    unanswered = COALESCE((
        SELECT count(*) FROM rx_messages m WHERE m.chat_id = ch.id AND m.direction = 'inbound'
          AND m.sent_at > COALESCE((SELECT max(o.sent_at) FROM rx_messages o WHERE o.chat_id = ch.id AND o.direction = 'outbound'), '-infinity')), 0);

-- ───────── звонки ─────────
INSERT INTO rx_calls (id, candidate_id, direction, outcome, started_at, duration_sec, from_number, to_number, operator_id, analysis, booked, score, category)
SELECT 'call-' || c.id || '-' || n, c.id, 'outbound', o.outcome,
       LEAST(c.created_at + interval '30 minutes' + (n - 1) * interval '26 hours' + random() * interval '6 hours', now() - interval '5 minutes'),
       CASE WHEN o.outcome = 'talked' THEN 45 + floor(random() * 380)::int ELSE floor(random() * 25)::int END,
       '78432000100', '7' || c.phone10, (ARRAY['op-aliya','op-marat','op-hr'])[1 + floor(random() * 3)::int],
       'done', CASE WHEN o.outcome = 'talked' THEN random() < 0.42 ELSE NULL END,
       CASE WHEN o.outcome = 'talked' THEN round((3 + random() * 2)::numeric, 1) ELSE NULL END,
       CASE WHEN o.outcome = 'talked' THEN (ARRAY['Отклик на вакансию','Уточнение условий','Назначение собеседования'])[1 + floor(random() * 3)::int] ELSE NULL END
FROM candidates c
CROSS JOIN LATERAL generate_series(1, 1 + floor(random() * 4 + c.id * 0)::int) AS n
CROSS JOIN LATERAL (SELECT (ARRAY['talked','talked','no_answer','no_answer','no_answer','busy','abandoned'])[1 + floor(random() * 7 + n * 0 + c.id * 0)::int] AS outcome) o
WHERE c.phone10 IS NOT NULL AND random() < 0.78;

-- расшифровки разговоров (демо)
UPDATE rx_calls SET transcript = (ARRAY[
 E'Сотрудник: Здравствуйте! Это клиника, звоню по вашему отклику на вакансию. Удобно говорить?\nКандидат: Да, здравствуйте, слушаю.\nСотрудник: Расскажите, пожалуйста, о вашем опыте работы.\nКандидат: Работала три года в поликлинике, сейчас ищу место ближе к дому.\nСотрудник: Отлично, приглашаем вас на собеседование. Удобно завтра в 15:00?\nКандидат: Да, подойдёт.',
 E'Сотрудник: Добрый день! Вы откликались на вакансию. Подскажите, она ещё актуальна для вас?\nКандидат: Да, но меня интересует график.\nСотрудник: График 5/2 с 9 до 18, оплата от 45 000 рублей плюс премии.\nКандидат: Хорошо, давайте встретимся, только не раньше пятницы.',
 E'Сотрудник: Здравствуйте! Звоню уточнить, придёте ли вы на собеседование завтра.\nКандидат: Здравствуйте, к сожалению, заболела. Можно перенести?\nСотрудник: Конечно, на какой день вам удобно?\nКандидат: На следующую среду.'
])[1 + floor(random() * 3 + length(id) * 0)::int]
WHERE outcome = 'talked' AND duration_sec > 50;

-- входящие звонки от кандидатов
INSERT INTO rx_calls (id, candidate_id, direction, outcome, started_at, duration_sec, from_number, to_number, operator_id, analysis, booked, score, category)
SELECT 'callin-' || c.id, c.id, 'inbound', 'talked', LEAST(c.created_at + interval '2 days' + random() * interval '3 days', now() - interval '5 minutes'),
       60 + floor(random() * 240)::int, '7' || c.phone10, '78432000100', (ARRAY['op-aliya','op-marat'])[1 + floor(random() * 2)::int], 'done', random() < 0.5,
       round((3.5 + random() * 1.5)::numeric, 1), 'Входящий вопрос по вакансии'
FROM candidates c WHERE c.phone10 IS NOT NULL AND random() < 0.14;

-- ───────── разборы диалогов ─────────
INSERT INTO rx_dialogs (id, candidate_id, chat_id, started_at, ended_at, state, needs_attention, deal_probability, operator_score, quality_score, intent, conclusion, next_action, messages, category, operator_id, operator_name)
SELECT 'dlg-' || ch.id, ch.candidate_id, ch.id, (SELECT min(sent_at) FROM rx_messages m WHERE m.chat_id = ch.id), ch.last_message_at,
       CASE WHEN ch.unanswered > 0 THEN 'needs_reply' ELSE 'closed' END, ch.unanswered > 0 AND random() < 0.6,
       10 + floor(random() * 85)::int, 62 + floor(random() * 37)::int, 60 + floor(random() * 38)::int,
       (ARRAY['Хочет узнать условия и зарплату','Готов(а) прийти на собеседование','Выбирает время для встречи','Сравнивает с другими предложениями','Интересуется графиком работы'])[1 + floor(random() * 5)::int],
       (ARRAY['Кандидат вовлечён, договорились о собеседовании','Нужно уточнить время и подтвердить запись','Кандидат сомневается: ждёт предложение по зарплате','Диалог идёт, кандидат отвечает быстро'])[1 + floor(random() * 4)::int],
       (ARRAY['Подтвердить собеседование звонком','Отправить адрес и схему проезда','Ответить на вопрос о переносе','Уточнить зарплатные ожидания','Предложить другой график'])[1 + floor(random() * 5)::int],
       (SELECT count(*) FROM rx_messages m WHERE m.chat_id = ch.id), 'Подбор персонала', o.id, o.name
FROM rx_chats ch CROSS JOIN LATERAL (SELECT id, name FROM rx_operators ORDER BY random() + length(ch.id) * 0 LIMIT 1) o
WHERE EXISTS (SELECT 1 FROM rx_messages m WHERE m.chat_id = ch.id AND m.direction = 'inbound');

-- ───────── история соискателя: звонки и дневные сводки переписки (как делает синхронизация) ─────────
INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id)
SELECT rc.candidate_id, 'call',
       CASE rc.direction WHEN 'inbound' THEN 'Входящий' ELSE 'Исходящий' END || ' звонок — ' ||
       CASE rc.outcome WHEN 'talked' THEN 'разговор состоялся' WHEN 'no_answer' THEN 'не взяли трубку' WHEN 'busy' THEN 'занято' ELSE 'сброшен' END ||
       CASE WHEN rc.duration_sec > 0 THEN ', ' || (rc.duration_sec / 60) || ':' || lpad((rc.duration_sec % 60)::text, 2, '0') ELSE '' END,
       rc.started_at, 'retynex', 'call:' || rc.id
FROM rx_calls rc ON CONFLICT DO NOTHING;
INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id)
SELECT m.candidate_id, 'chat', 'Переписка: исходящих ' || count(*) FILTER (WHERE m.direction = 'outbound') || ', входящих ' || count(*) FILTER (WHERE m.direction = 'inbound'),
       max(m.sent_at), 'retynex', 'chat:' || m.chat_id || ':' || to_char(date_trunc('day', m.sent_at), 'YYYY-MM-DD')
FROM rx_messages m GROUP BY m.candidate_id, m.chat_id, date_trunc('day', m.sent_at) ON CONFLICT DO NOTHING;

-- ───────── собеседования: итоги, причины переносов / отмен / неявок ─────────
UPDATE interviews i SET status = 'no_show', reason_id = (SELECT r.id FROM reject_reasons r WHERE r.kind = 'no_show' AND i.id IS NOT NULL ORDER BY random() LIMIT 1)
WHERE i.id IN (SELECT id FROM interviews WHERE scheduled_at < now() ORDER BY random() LIMIT 7);
UPDATE interviews i SET status = 'cancelled', initiator = (ARRAY['candidate','company'])[1 + floor(random() * 2)::int],
       reason_id = (SELECT r.id FROM reject_reasons r WHERE r.kind = 'cancel' AND i.id IS NOT NULL ORDER BY random() LIMIT 1)
WHERE i.id IN (SELECT id FROM interviews WHERE status = 'planned' ORDER BY random() LIMIT 6);
UPDATE interviews i SET status = 'done', done_at = i.scheduled_at + interval '1 hour', outcome = (ARRAY['suitable','suitable','maybe','unsuitable'])[1 + floor(random() * 4)::int],
       result_comment = (ARRAY['Опыт подходит, готов выйти через неделю','Коммуникабельный, нужна стажировка','Сомнения по графику','Не подходит по требованиям'])[1 + floor(random() * 4)::int]
WHERE i.id IN (SELECT id FROM interviews WHERE scheduled_at < now() AND status IN ('planned','confirmed') ORDER BY random() LIMIT 14);
UPDATE interviews i SET status = 'rescheduled', reschedule_count = 1, initiator = (ARRAY['candidate','candidate','company'])[1 + floor(random() * 3)::int],
       reason_id = (SELECT r.id FROM reject_reasons r WHERE r.kind = 'reschedule' AND i.id IS NOT NULL ORDER BY random() LIMIT 1), scheduled_at = i.scheduled_at + interval '2 days'
WHERE i.id IN (SELECT id FROM interviews WHERE scheduled_at > now() AND status = 'planned' ORDER BY random() LIMIT 6);
UPDATE interviews SET status = 'confirmed', confirmed_at = now() - interval '5 hours', confirmed_via = (ARRAY['call','messenger','sms'])[1 + floor(random() * 3)::int]
WHERE id IN (SELECT id FROM interviews WHERE scheduled_at > now() AND status = 'planned' ORDER BY random() LIMIT 8);

INSERT INTO interview_log (interview_id, event, from_at, to_at, reason_id, initiator, at)
SELECT id, 'rescheduled', scheduled_at - interval '2 days', scheduled_at, reason_id, initiator, now() - interval '1 day' FROM interviews WHERE status = 'rescheduled';
INSERT INTO interview_log (interview_id, event, reason_id, initiator, at) SELECT id, status, reason_id, initiator, scheduled_at FROM interviews WHERE status IN ('no_show', 'cancelled');
INSERT INTO interview_log (interview_id, event, at) SELECT id, status, COALESCE(done_at, confirmed_at, now()) FROM interviews WHERE status IN ('done', 'confirmed');

-- ───────── сценарии: часть шагов уже выполнена, часть просрочена, часть впереди ─────────
UPDATE tasks t SET done = TRUE, done_at = LEAST(t.due_at + interval '10 minutes', now()),
       outcome = (ARRAY['no_answer','no_answer','busy','reached','sent'])[1 + floor(random() * 5)::int]
WHERE t.run_id IS NOT NULL AND t.step = 0 AND t.kind IN ('call', 'message') AND random() < 0.7;
UPDATE tasks SET outcome = 'sent' WHERE run_id IS NOT NULL AND done AND kind = 'message';
UPDATE tasks SET outcome = (ARRAY['no_answer','busy','reached'])[1 + floor(random() * 3)::int] WHERE run_id IS NOT NULL AND done AND kind = 'call' AND outcome = 'sent';
UPDATE tasks SET due_at = due_at - interval '1 day' WHERE run_id IS NOT NULL AND NOT done AND step = 1 AND random() < 0.5;

COMMIT;
