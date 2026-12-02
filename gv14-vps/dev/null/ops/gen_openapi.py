#!/usr/bin/env python3
"""Генерирует src/openapi.json (OpenAPI 3.0) из компактного описания ниже.  python3 ops/gen_openapi.py"""
import json, re, pathlib

PAG = [("limit", "integer", "1–200, по умолчанию 50"), ("offset", "integer", "смещение")]
def P(*a): return list(a)

CAND_BODY = {
 "full_name": ("string", "ФИО (обязательно при создании)"), "phone": ("string", "телефон; по нему ищутся дубли"),
 "email": ("string", "email; по нему ищутся дубли"), "telegram": ("string", "@username"), "city": ("string", ""),
 "job_title": ("string", "должность"), "company": ("string", "прошлое/текущее место работы"),
 "birth_date": ("string", "YYYY-MM-DD"), "experience": ("string", "none | lt1 | 1-3 | 3-5 | 5-10 | 10plus"),
 "salary_expectation": ("integer", "₽/мес"), "source": ("string", "источник; по умолчанию — имя токена"),
 "link": ("string", "ссылка на резюме/профиль"), "summary": ("string", "о кандидате"), "tags": ("array", "метки, массив строк"),
 "rating": ("integer", "0–5"), "owner_id": ("integer", "ответственный (id пользователя)"),
}

E = []
def e(method, path, summary, tag, write=False, query=(), body=None, required=(), desc=""):
    E.append(dict(method=method, path=path, summary=summary, tag=tag, write=write, query=list(query), body=body, required=list(required), desc=desc))

e("get", "/ping", "Проверка токена", "Служебное")
e("get", "/me", "Информация о токене (имя, права)", "Служебное")
e("get", "/vacancies", "Список вакансий", "Справочники и вакансии", query=[("status", "string", "active | paused | archived (по умолчанию все, кроме архива)"), ("sort", "string", "created | title"), ("dir", "string", "asc | desc"), *PAG])
e("post", "/vacancies", "Создать вакансию", "Справочники и вакансии", True, body={
  "title": ("string", "название"), "company": ("string", ""), "department": ("string", ""), "city": ("string", ""), "address": ("string", ""),
  "employment": ("string", "тип занятости"), "salary_from": ("integer", ""), "salary_to": ("integer", ""), "description": ("string", ""),
  "status": ("string", "active | paused | archived"), "owner_id": ("integer", "рекрутёр"), "funnel_id": ("integer", "воронка; по умолчанию базовая"),
  "plan_hires": ("integer", "план найма"), "deadline": ("string", "YYYY-MM-DD")}, required=["title"])
e("get", "/vacancies/{id}", "Вакансия", "Справочники и вакансии")
e("patch", "/vacancies/{id}", "Изменить вакансию (только присланные поля)", "Справочники и вакансии", True, body={"title": ("string", ""), "status": ("string", "active | paused | archived"), "plan_hires": ("integer", ""), "…": ("", "остальные поля как при создании")})
e("get", "/funnels", "Воронки со статусами", "Справочники и вакансии")
e("get", "/statuses", "Все статусы воронок (id, группа work|final|reserve|reject)", "Справочники и вакансии")
e("get", "/reject-reasons", "Причины отказа", "Справочники и вакансии")
e("get", "/users", "Сотрудники", "Справочники и вакансии")
e("get", "/custom-fields", "Дополнительные поля карточки", "Справочники и вакансии")
e("get", "/message-templates", "Шаблоны сообщений", "Справочники и вакансии")

e("get", "/candidates", "Список соискателей с фильтрами", "Соискатели", query=[
  ("q", "string", "поиск по имени, контактам, должности, меткам"), ("status_id", "integer", ""), ("vacancy_id", "integer", "есть отклик на вакансию"),
  ("owner_id", "integer", ""), ("source", "string", ""), ("city", "string", ""), ("tag", "string", ""),
  ("phone", "string", "точный поиск по телефону (форматы 8…/+7… равнозначны)"), ("email", "string", ""),
  ("external_system", "string", "вместе с external_id"), ("external_id", "string", "id во внешней системе"),
  ("archived", "string", "false (по умолчанию) | true | all"), ("updated_since", "string", "RFC 3339 — для инкрементальной синхронизации"),
  ("created_since", "string", "RFC 3339"), ("sort", "string", "id | updated | created | name"), ("dir", "string", "asc | desc"), *PAG])
e("post", "/candidates", "Создать или найти соискателя (upsert) и при желании отклик", "Соискатели", True, body={
  **CAND_BODY,
  "vacancy_id": ("integer", "сразу создать отклик на вакансию"),
  "external": ("object", "{\"system\":\"retynex\",\"id\":\"123\"} — привязка к записи во внешней системе; повторный запрос найдёт того же соискателя"),
  "update_existing": ("boolean", "true — обновить найденного присланными полями")}, required=["full_name"],
  desc="Поиск существующего: external → телефон → email. Ответ: {id, created, application_created}.")
e("get", "/candidates/{id}", "Карточка: поля, отклики, внешние id", "Соискатели")
e("patch", "/candidates/{id}", "Изменить соискателя (только присланные поля; null очищает)", "Соискатели", True, body=CAND_BODY, desc="409, если новый телефон/email уже у другого соискателя.")
e("delete", "/candidates/{id}", "Удалить соискателя навсегда (вместе с историей и файлами)", "Соискатели", True)
e("post", "/candidates/{id}/archive", "В архив", "Соискатели", True)
e("post", "/candidates/{id}/unarchive", "Вернуть из архива", "Соискатели", True)
e("post", "/candidates/{id}/consent", "Согласие на обработку ПДн", "Соискатели", True, body={"state": ("string", "none | requested | given")}, required=["state"])
e("post", "/candidates/{id}/custom", "Значения доп. полей", "Соискатели", True, body={"<id поля>": ("string", "значение; null — очистить")}, desc="Ключи — id из /custom-fields.")
e("post", "/candidates/{id}/external", "Привязать внешний id", "Соискатели", True, body={"system": ("string", "retynex, hh, …"), "id": ("string", "")}, required=["system", "id"])

e("get", "/applications", "Отклики на вакансии (для синхронизации доски)", "Отклики и статусы", query=[("vacancy_id", "integer", ""), ("candidate_id", "integer", ""), ("status_id", "integer", ""), ("moved_since", "string", "RFC 3339"), ("sort", "string", "moved | created"), ("dir", "string", ""), *PAG])
e("get", "/candidates/{id}/applications", "Отклики соискателя", "Отклики и статусы")
e("post", "/candidates/{id}/applications", "Взять на вакансию", "Отклики и статусы", True, body={"vacancy_id": ("integer", ""), "status_id": ("integer", "не задан — «Новый отклик»")}, required=["vacancy_id"])
e("post", "/candidates/{id}/status", "Сменить статус", "Отклики и статусы", True, body={
  "vacancy_id": ("integer", "чей отклик менять (или application_id); без них — последний отклик"), "application_id": ("integer", ""),
  "status_id": ("integer", "null — «Новый»"), "status_name": ("string", "альтернатива status_id: название в воронке вакансии"),
  "reason": ("string", "причина отказа (название) для статусов группы «Отказ»"), "reason_id": ("integer", ""), "comment": ("string", "")},
  desc="Статус двигает соискателя по воронке, пишет историю и событие candidate.status_changed.")
e("post", "/applications/{id}/status", "Сменить статус отклика", "Отклики и статусы", True, body={"status_id": ("integer", ""), "status_name": ("string", ""), "reason": ("string", ""), "comment": ("string", "")})
e("delete", "/applications/{id}", "Убрать из вакансии", "Отклики и статусы", True)

e("get", "/candidates/{id}/activities", "История: звонки, переписка, заметки, этапы", "История, задачи, собеседования", query=[("kind", "string", "note|call|chat|email|meeting|stage|system"), ("dir", "string", "asc | desc (по умолчанию desc)"), *PAG])
e("post", "/candidates/{id}/activities", "Записать звонок / переписку / письмо / заметку", "История, задачи, собеседования", True, body={
  "kind": ("string", "call | chat | email | meeting | note"), "body": ("string", "текст, расшифровка"), "occurred_at": ("string", "RFC 3339; по умолчанию сейчас"),
  "external_id": ("string", "id записи у вас — повторная отправка вернёт {duplicate:true}, дубля не будет"), "source": ("string", "по умолчанию имя токена")},
  required=["kind", "body"])
e("delete", "/activities/{id}", "Удалить запись истории (не этапы и не системные)", "История, задачи, собеседования", True)
e("get", "/candidates/{id}/scorecards", "Структурные оценки кандидата (рекомендация, критерии 1–5, средний балл)", "История, задачи, собеседования")
e("post", "/candidates/{id}/scorecards", "Добавить оценку", "История, задачи, собеседования", True, body={
  "recommendation": ("string", "strong_yes | yes | no | strong_no"),
  "criteria": ("object", "оценки 1–5: skills, experience, communication, motivation, fit"),
  "comment": ("string", ""), "vacancy_id": ("integer", "")}, required=["recommendation"])
e("get", "/tasks", "Напоминания", "История, задачи, собеседования", query=[("candidate_id", "integer", ""), ("assignee_id", "integer", ""), ("done", "boolean", ""), ("due_from", "string", ""), ("due_to", "string", ""), ("sort", "string", "due"), *PAG])
e("post", "/tasks", "Создать напоминание", "История, задачи, собеседования", True, body={"title": ("string", ""), "due_at": ("string", "RFC 3339"), "candidate_id": ("integer", ""), "assignee_id": ("integer", "по умолчанию ответственный за соискателя")}, required=["title"])
e("post", "/candidates/{id}/tasks", "Создать напоминание по соискателю", "История, задачи, собеседования", True, body={"title": ("string", ""), "due_at": ("string", ""), "assignee_id": ("integer", "")}, required=["title"])
e("patch", "/tasks/{id}", "Изменить / отметить выполненным", "История, задачи, собеседования", True, body={"title": ("string", ""), "due_at": ("string", ""), "done": ("boolean", ""), "assignee_id": ("integer", "")})
e("delete", "/tasks/{id}", "Удалить напоминание", "История, задачи, собеседования", True)
e("get", "/interviews", "Собеседования (календарь)", "История, задачи, собеседования", query=[("from", "string", "RFC 3339, включительно"), ("to", "string", "RFC 3339, не включая"), ("candidate_id", "integer", ""), ("vacancy_id", "integer", ""), ("interviewer_id", "integer", ""), ("status", "string", "planned|confirmed|done|no_show|rescheduled|cancelled"), ("sort", "string", "date"), *PAG])
e("post", "/interviews", "Назначить собеседование", "История, задачи, собеседования", True, body={
  "candidate_id": ("integer", ""), "scheduled_at": ("string", "RFC 3339"), "vacancy_id": ("integer", ""), "duration_min": ("integer", "5–480"),
  "kind": ("string", "office | phone | video"), "location": ("string", ""), "interviewer_id": ("integer", ""), "comment": ("string", ""),
  "status": ("string", "по умолчанию planned")}, required=["candidate_id", "scheduled_at"],
  desc="Двигает соискателя в статус воронки, соответствующий статусу собеседования.")
e("get", "/interviews/{id}", "Собеседование", "История, задачи, собеседования")
e("patch", "/interviews/{id}", "Изменить / сменить статус собеседования", "История, задачи, собеседования", True, body={"status": ("string", "planned|confirmed|done|no_show|rescheduled|cancelled"), "scheduled_at": ("string", ""), "location": ("string", ""), "comment": ("string", "")})
e("delete", "/interviews/{id}", "Удалить собеседование", "История, задачи, собеседования", True)

e("get", "/candidates/{id}/offers", "Офферы соискателя", "Офферы и файлы")
e("post", "/candidates/{id}/offers", "Создать оффер", "Офферы и файлы", True, body={"position": ("string", ""), "vacancy_id": ("integer", ""), "salary": ("integer", ""), "start_date": ("string", "YYYY-MM-DD"), "status": ("string", "draft|sent|accepted|declined"), "comment": ("string", "")}, required=["position"], desc="Статус accepted переводит соискателя в статус «нанят».")
e("patch", "/offers/{id}", "Изменить оффер / сменить статус", "Офферы и файлы", True, body={"status": ("string", "draft|sent|accepted|declined"), "position": ("string", ""), "salary": ("integer", ""), "start_date": ("string", ""), "comment": ("string", "")})
e("delete", "/offers/{id}", "Удалить оффер", "Офферы и файлы", True)
e("get", "/candidates/{id}/files", "Файлы соискателя", "Офферы и файлы")
e("post", "/candidates/{id}/files", "Загрузить файл (multipart/form-data, поле file, до 30 МБ)", "Офферы и файлы", True)
e("get", "/files/{id}", "Скачать файл", "Офферы и файлы")
e("delete", "/files/{id}", "Удалить файл", "Офферы и файлы", True)

EVENTS = {
 "candidate.created": "Новый соискатель в базе", "candidate.updated": "Изменены данные соискателя", "candidate.status_changed": "Изменён статус",
 "application.created": "Соискатель добавлен в вакансию / новый отклик", "activity.created": "Новая запись истории (звонок, переписка, заметка)",
 "interview.created": "Назначено собеседование", "interview.status_changed": "Изменён статус собеседования",
 "offer.created": "Создан оффер", "offer.status_changed": "Изменён статус оффера"}

paths = {}
for x in E:
    params = []
    if "{id}" in x["path"]:
        params.append({"name": "id", "in": "path", "required": True, "schema": {"type": "integer"}})
    for n, t, d in x["query"]:
        params.append({"name": n, "in": "query", "required": False, "description": d, "schema": {"type": t}})
    op = {"summary": x["summary"], "tags": [x["tag"]], "parameters": params, "x-scope": "write" if x["write"] else "read",
          "responses": {"200": {"description": "OK"}, "400": {"description": "Ошибка в запросе: {\"error\": \"…\"}"}, "401": {"description": "Нет или неверный токен"}, "404": {"description": "Не найдено"}}}
    if x["desc"]: op["description"] = x["desc"]
    if x["write"]: op["responses"]["403"] = {"description": "Токен только для чтения"}
    if x["body"]:
        op["requestBody"] = {"required": True, "content": {"application/json": {"schema": {"type": "object", "required": x["required"],
            "properties": {k: {"type": v[0] or "string", "description": v[1]} for k, v in x["body"].items()}}}}}
    paths.setdefault(x["path"], {})[x["method"]] = op

spec = {
  "openapi": "3.0.3",
  "info": {"title": "HireFlow API", "version": "1.0.0",
    "description": "REST API системы найма HireFlow. Авторизация: `Authorization: Bearer hf_…` (токен создаётся в «Настройки → Интеграции и API», права read/write). "
      "Списки: `limit` (до 200) и `offset`, ответ `{items,total,limit,offset}`. Даты — RFC 3339. Лимит: 600 запросов/мин на токен (429 + Retry-After). "
      "Ошибки: `{\"error\": \"…\"}`. Исходящие вебхуки: " + ", ".join(EVENTS) + "; тело `{event, at, data}`, подпись `X-HireFlow-Signature: sha256=HMAC-SHA256(тело, секрет)`."},
  "servers": [{"url": "/api/v1"}],
  "components": {"securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}}},
  "security": [{"bearer": []}],
  "x-webhook-events": EVENTS,
  "paths": paths,
}
out = pathlib.Path(__file__).resolve().parent.parent / "src" / "openapi.json"
out.write_text(json.dumps(spec, ensure_ascii=False, indent=1))
print(f"{len(E)} операций → {out}")
