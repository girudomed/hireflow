# HireFlow — внутренняя система найма (ATS/HRM)

Своя замена WorkHere: база соискателей, настраиваемые воронки со статусами, собеседования с календарём,
вакансии с канбаном, история общения, напоминания, отчёты. Один бинарник + Postgres.
Устройство повторяет WorkHere (см. [WORKHERE_ANALYSIS.md](WORKHERE_ANALYSIS.md)); данные из WorkHere не переносятся.

## 1. Стек

- **Rust**: `axum 0.7`, `tokio`, `sqlx 0.8` (Postgres, миграции встроены в бинарник).
- **PostgreSQL 17**: `pg_trgm` для поиска по подстроке, `text[]` + GIN для меток, `jsonb` для доп. полей.
- **Фронт**: серверный рендер (`minijinja`) + **HTMX** + **Tailwind** (CDN) + **SortableJS**. Без сборки фронта.
- **Auth**: логин/пароль (argon2), серверные сессии, HttpOnly SameSite=Lax cookie. Роли admin / recruiter.
- **Файлы**: диск (`UPLOAD_DIR`, в Docker — том `uploads`), метаданные в Postgres.
- **Деплой**: `docker compose up` (app + postgres + backup, Caddy для HTTPS); см. DEPLOY.md. Tailwind собирается в Dockerfile, без CDN.

## 2. Структура

```
migrations/0001_init.sql   схема
src/main.rs                старт, пул, миграции, роутер
src/funnel.rs              ядро воронки: apply_status, add_to_vacancy, sync_interview_status
src/api.rs (REST /api/v1, Bearer-токены), src/events.rs (исходящие вебхуки, HMAC), src/security.rs (CSRF, заголовки, лимит входа)
src/auth.rs, error.rs, util.rs, view.rs (фильтры и справочники для шаблонов)
src/routes/
  candidates.rs   список со вкладками-статусами, карточка, форма, массовые действия, экспорт
  extras.rs       файлы, офферы, доп. поля, согласие ПДн, удаление
  interviews.rs   календарь, создание, смена статуса
  vacancies.rs    таблица, форма, канбан, drag&drop
  settings.rs     воронки/статусы, причины отказа, доп. поля (admin)
  reports.rs      «Движение статусов», CSV
  tools.rs        шаблоны сообщений, дубли/слияние, публичная форма отклика, интеграции (токены, вебхуки), xlsx-экспорт
  tasks.rs        напоминания;  dashboard.rs — «Картина дня»;  import.rs — CSV;  team.rs, login.rs
templates/  static/
```

## 3. Модель данных

```
funnels ─< statuses (grp: work | reject | final | reserve; color; is_hired; interview_state)
reject_reasons          custom_fields (text/number/date/select)

vacancies  → funnel, owner(рекрутёр), city, address, plan_hires, deadline, status active|paused|archived
candidates → status_id (NULL = «Новый»), consent (none|requested|given), custom jsonb, viewed
applications = candidate × vacancy, status_id, reject_reason_id, reject_comment
status_log   = журнал переходов (источник для отчёта)
interviews   = candidate, vacancy, scheduled_at, kind, location, status (planned|confirmed|done|no_show|rescheduled|cancelled)
offers, files, activities (note|call|chat|email|meeting|stage|system), tasks (напоминания)
```

Правила (реализованы в `funnel.rs`):

1. **Один статус на соискателя/отклик.** `apply_status` меняет статус отклика (или последнего отклика, или самого
   соискателя), зеркалит его в `candidates.status_id`, пишет `status_log` и запись в историю.
2. **Группа «Отказ»** требует причину: диалог в UI, причина и комментарий сохраняются в отклике и в истории.
3. **Собеседование ↔ статус.** Статус собеседования переводит соискателя в статус воронки, у которого настроен
   `interview_state` (Запланировано → «Приглашён…», Подтверждено → «Подтвердил…», Проведено, Не пришёл, Перенос, Отмена).
4. **Принятый оффер** переводит в статус с флагом `is_hired`; «нанято / план» в вакансии считается по этому флагу.
5. «Новые» = без статуса и ещё не просмотрены (открытие карточки снимает с «Новых», как в WorkHere).
6. Поиск: `candidates.search` (нижний регистр: ФИО, контакты, должность, место, резюме, метки) + GIN trigram;
   дубли — по `email_norm` и `phone_norm` (8XXXXXXXXXX = +7XXXXXXXXXX).

## 4. Экраны

Картина дня · Все соискатели (вкладки-статусы, фильтры, сортировка, массовые действия, статус в строке, CSV) ·
Карточка (шапка со статусом, вкладки: Собеседования / Комментарии / История / Доп. поля / Файлы / Офферы,
WhatsApp/Viber/Telegram, согласие ПДн) · Собеседования (календарь) · Вакансии (таблица + канбан) ·
Напоминания · Отчёты · Настройки (воронки, причины отказа, доп. поля) · Пользователи.

## 4a. Интеграции и API

- **API v1** (`src/api.rs`, 49 методов, описание — `src/openapi.json`, генерируется `ops/gen_openapi.py`): соискатели (список с фильтрами/пагинацией/`updated_since`,
  upsert по `external` → телефону → email, PATCH, архив, удаление, согласие ПДн, доп. поля, внешние id), отклики и смена статусов (по id или названию),
  история (идемпотентно по `external_id`), задачи, собеседования, офферы, файлы (multipart), вакансии (CRUD), справочники.
  Токены `hf_…` хранятся как sha256, права `read`/`write`, лимит 600 запросов/мин на токен (`API_RATE_PER_MIN`), ошибки `{"error": …}`.
- **Общие операции** (`src/ops.rs`): собеседования, офферы, история, файлы — одна логика для экранов и API, поэтому события вебхуков
  срабатывают независимо от источника изменения.
- **Вебхуки** (`src/events.rs`): `candidate.created|updated|status_changed`, `application.created`, `activity.created`,
  `interview.created|status_changed`, `offer.created|status_changed`; тело `{event, at, data}`, подпись `X-HireFlow-Signature: sha256=HMAC(body, secret)`.
  Доставка один раз, результат последней отправки виден в настройках.
- **Публичная форма**: `vacancies.apply_token` → `/apply/<token>`; honeypot-поле, лимит по IP, согласие ПДн обязательно.
- **Проверка**: `python3 ops/api_smoke.py` — 95 проверок на живом сервисе (права, фильтры, отклики, статусы, собеседования→воронка, офферы→«нанят», файлы, вебхуки с подписью, лимит).

## 4b. Безопасность, аудит, аналитика (итерация 4)
- `migrations/0004_enterprise.sql`: роль `viewer`, TOTP (`users.totp_*`, `pending_2fa`), метаданные сессий, `audit_log`, `scorecards`, `automations`; `0005_perf.sql` — индексы под аналитику на десятках тысяч записей.
- `src/totp.rs` (RFC 6238 + резервные коды), `src/audit.rs` (`audit::by(db, &user, action, entity, id, summary)`), `src/automations.rs` (вызывается из `funnel::apply_status`), `src/routes/{profile,audit_page,analytics,eval,automation,privacy,ui}.rs`.
- Роль `viewer` режется в одном месте — экстрактор `User` (любой не-GET, кроме выхода и профиля → 403); экспорты проверяют её отдельно.
- Дизайн-система: токены в `static/app.css` (CSS-переменные, светлая/тёмная тема), палитры Tailwind завязаны на них (`tailwind.config.js`), иконки — спрайт `static/icons.svg` (Lucide), шрифт Inter лежит в `static/fonts`. Цвет статуса — класс `c-<цвет>` + `.sbadge`/`.dot` (без динамических tailwind-классов).
- `ops/security_smoke.py` — 54 проверки безопасности/аудита/2FA/ПДн на тестовом стенде; `ops/demo_seed.py` + `ops/demo_backdate.sql` — демо-данные для проверки интерфейса (только отдельный проект: `docker compose -p hfdemo --env-file ops/demo.env`).

## 5. Не сделано (нужны внешние доступы или отдельные решения)

- **Интеграция hh.ru** (отклики, чат с кандидатом, «получатель откликов») — нужен API-доступ работодателя.
- **Telegram-бот** (привязка, уведомления), чаты с соискателями, почтовая вкладка, анкетирование, раздел «Заявки».
- Реальная отправка запроса согласия на ПДн (сейчас — отметка в карточке и истории).
- Слияние дублей, вкладка «На карте».
- Слияние дублей, 2FA, письма-восстановление пароля.
