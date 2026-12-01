#!/usr/bin/env python3
"""Смок-тест всего API на работающем сервисе (нужен вход админа из .env).  python3 ops/api_smoke.py [http://127.0.0.1:8090]
Только стандартная библиотека. Создаёт тестовые данные (метка smoke) — запускайте на пустой/тестовой базе."""
import hashlib, hmac, http.cookiejar, http.server, json, os, re, sys, threading, time, urllib.parse, urllib.request, urllib.error, uuid

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8090").rstrip("/")
ENV = dict(l.strip().split("=", 1) for l in open(os.path.join(os.path.dirname(__file__), "..", ".env")) if "=" in l and not l.startswith("#"))
HOOK_HOST = os.environ.get("HOOK_HOST", "host.docker.internal")
ok = fail = 0

def check(name, cond, extra=""):
    global ok, fail
    if cond: ok += 1
    else:
        fail += 1; print(f"  ✗ {name} {extra}")

# ── админская сессия (для создания токенов и вебхука)
cj = http.cookiejar.CookieJar()
op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj))
class NoRedir(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k): return None
op_nr = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj), NoRedir)
def admin(path, data=None):
    body = urllib.parse.urlencode(data, doseq=True).encode() if data is not None else None
    try:
        with op_nr.open(urllib.request.Request(BASE + path, data=body)) as r: return r.status, r.read().decode()
    except urllib.error.HTTPError as e: return e.code, e.read().decode()
admin("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]})
def make_token(name, scope):
    _, html = admin("/settings/tokens", {"name": name, "scope": scope})
    m = re.search(r"hf_[0-9a-f]{40}", html); assert m, "токен не создан (вход не удался?)"
    return m.group(0)
TOK, RO = make_token("smoke-write", "write"), make_token("smoke-read", "read")

def api(method, path, body=None, token=None, raw=None, headers=None):
    h = {"Authorization": "Bearer " + (token or TOK)}
    data = raw
    if body is not None:
        data = json.dumps(body).encode(); h["Content-Type"] = "application/json"
    h.update(headers or {})
    req = urllib.request.Request(BASE + "/api/v1" + urllib.parse.quote(path, safe="/?&=%:+-_.,"), data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req) as r: code, buf = r.status, r.read()
    except urllib.error.HTTPError as e: code, buf = e.code, e.read()
    try: return code, json.loads(buf)
    except Exception: return code, buf

# ── приёмник вебхуков
got = []
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        b = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        got.append((self.headers.get("X-HireFlow-Event"), self.headers.get("X-HireFlow-Signature"), json.loads(b), b))
        self.send_response(200); self.end_headers()
    def log_message(self, *a): pass
srv = http.server.HTTPServer(("0.0.0.0", 9099), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
_, html = admin("/settings/webhooks", {"name": "smoke", "url": f"http://{HOOK_HOST}:9099/h"})
SECRET = re.search(r'id="sec"[^>]*value="([^"]+)"', html) or re.search(r'value="([0-9a-f]{32})"', html)
SECRET = SECRET.group(1) if SECRET else None

print("• служебное и права")
c, _ = api("GET", "/ping", token="bad"); check("неверный токен → 401", c == 401)
c, j = api("GET", "/ping"); check("ping", c == 200 and j["ok"])
c, j = api("GET", "/me"); check("me", j["scope"] == "write")
c, _ = api("POST", "/candidates", {"full_name": "X", "phone": "+79990000000"}, token=RO); check("read-токен: запись → 403", c == 403)
c, j = api("GET", "/candidates", token=RO); check("read-токен: чтение", c == 200 and "items" in j)
c, j = api("GET", "/openapi.json"); check("openapi.json", c == 200 and sum(len(v) for v in j["paths"].values()) >= 49, f"{c}")

print("• справочники")
for p in ["/funnels", "/statuses", "/reject-reasons", "/users", "/custom-fields", "/message-templates", "/vacancies"]:
    c, j = api("GET", p); check(p, c == 200 and isinstance(j, list) if p != "/vacancies" else c == 200)
_, sts = api("GET", "/statuses")
by_name = {s["name"]: s for s in sts}
check("есть статус «Телефонное интервью»", "Телефонное интервью" in by_name)
_, rs = api("GET", "/reject-reasons")

print("• вакансии")
c, v = api("POST", "/vacancies", {"title": "Smoke: медсестра", "city": "Казань", "plan_hires": 2, "salary_from": 40000, "deadline": "2027-01-31"})
check("создать вакансию", c == 200 and v["title"] == "Smoke: медсестра" and v["plan_hires"] == 2, str(v)); V = v["id"]
c, v2 = api("POST", "/vacancies", {"title": "Smoke: врач"}); V2 = v2["id"]
c, v = api("PATCH", f"/vacancies/{V}", {"status": "paused", "address": "ул. Баумана, 1"}); check("PATCH вакансии", v["status"] == "paused" and v["address"] == "ул. Баумана, 1")
api("PATCH", f"/vacancies/{V}", {"status": "active"})
c, _ = api("POST", "/vacancies", {"title": "x", "status": "bad"}); check("валидация статуса вакансии", c == 400)
c, j = api("GET", "/vacancies?status=active"); check("фильтр вакансий", j["total"] >= 2)

print("• соискатели")
c, j = api("POST", "/candidates", {"full_name": "Орлова Мария Ивановна", "phone": "8 (900) 111-22-33", "email": "Orlova@Example.com", "city": "Казань",
    "tags": ["smoke", "Врач"], "vacancy_id": V, "external": {"system": "retynex", "id": "c-1"}, "birth_date": "1990-05-17", "experience": "5-10", "salary_expectation": 55000})
check("upsert создаёт", c == 200 and j["created"] and j["application_created"], str(j)); C = j["id"]
c, j = api("POST", "/candidates", {"full_name": "Орлова М.", "external": {"system": "retynex", "id": "c-1"}}); check("по external — тот же", j["id"] == C and not j["created"])
c, j = api("POST", "/candidates", {"full_name": "Орлова М.", "phone": "+7 900 111-22-33"}); check("по телефону 8…/+7… — тот же", j["id"] == C and not j["created"])
c, j = api("POST", "/candidates", {"full_name": "Орлова М.", "email": "orlova@example.com", "city": "Москва", "update_existing": True}); check("update_existing", j["id"] == C)
c, j = api("GET", f"/candidates/{C}"); check("карточка: город обновлён, отклик, external", j["city"] == "Москва" and len(j["applications"]) == 1 and j["external"][0]["system"] == "retynex" and j["tags"] == ["smoke", "врач"], str(j)[:300])
check("карточка: поля", j["experience"] == "5-10" and j["salary_expectation"] == 55000 and j["birth_date"] == "1990-05-17")
c, j = api("POST", "/candidates", {"full_name": "Сидоров Олег", "phone": "+7 900 222-33-44", "tags": ["smoke"]}); C2 = j["id"]
c, _ = api("POST", "/candidates", {"full_name": ""}); check("full_name обязателен", c == 400)
c, _ = api("POST", "/candidates", {"full_name": "Без контактов"}); check("нужен контакт", c == 400)
c, _ = api("POST", "/candidates", {"full_name": "Тест", "phone": "+79991112233", "birth_date": "17.05.1990"}); check("плохая дата → 400", c == 400)
c, _ = api("PATCH", f"/candidates/{C2}", {"phone": "89001112233"}); check("PATCH: чужой телефон → 409", c == 409)
c, j = api("PATCH", f"/candidates/{C2}", {"job_title": "Врач-терапевт", "rating": 4, "summary": None}); check("PATCH", c == 200 and j["job_title"] == "Врач-терапевт" and j["rating"] == 4)
for q, n in [("q=орлов", 1), ("phone=%2B79001112233", 1), ("phone=89001112233", 1), ("email=ORLOVA@example.com", 1), ("external_system=retynex&external_id=c-1", 1),
             (f"vacancy_id={V}", 1), ("tag=врач", 1), ("tag=smoke", 2), ("source=smoke-write", 2), ("q=нетакого", 0)]:
    c, j = api("GET", "/candidates?" + q); check(f"фильтр {q}", c == 200 and j["total"] == n, f"{j.get('total') if isinstance(j, dict) else j}")
c, j = api("GET", "/candidates?limit=1&offset=1&sort=id"); check("пагинация", len(j["items"]) == 1 and j["limit"] == 1 and j["offset"] == 1)
c, j = api("GET", "/candidates?updated_since=2999-01-01T00:00:00Z"); check("updated_since", j["total"] == 0)
c, j = api("POST", f"/candidates/{C2}/consent", {"state": "given"}); check("согласие", c == 200)
c, j = api("POST", f"/candidates/{C2}/archive"); c, j = api("GET", "/candidates?tag=smoke"); check("архив скрыт из списка", j["total"] == 1)
c, j = api("GET", "/candidates?tag=smoke&archived=all"); check("archived=all", j["total"] == 2)
api("POST", f"/candidates/{C2}/unarchive")
c, _ = api("POST", f"/candidates/{C2}/external", {"system": "retynex", "id": "c-1"}); check("external занят → 409", c == 409)
c, _ = api("POST", f"/candidates/{C2}/external", {"system": "retynex", "id": "c-2"}); check("привязка external", c == 200)

print("• отклики и статусы")
c, j = api("POST", f"/candidates/{C}/applications", {"vacancy_id": V2}); check("взять на вторую вакансию", c == 200 and j["created"]); A2 = j["application_id"]
c, j = api("POST", f"/candidates/{C}/status", {"vacancy_id": V, "status_name": "Телефонное интервью"}); check("статус по имени", c == 200, str(j))
c, j = api("GET", f"/applications?vacancy_id={V}"); check("applications list", j["total"] == 1 and j["items"][0]["status"] == "Телефонное интервью", str(j)[:200])
c, j = api("POST", f"/applications/{A2}/status", {"status_id": by_name["Взят в работу"]["id"]}); check("статус отклика по id", c == 200)
c, j = api("POST", f"/applications/{A2}/status", {"status_name": "Не подошёл", "reason": rs[0]["name"], "comment": "smoke-отказ"}); check("отказ с причиной", c == 200)
c, j = api("GET", f"/candidates/{C}"); a = {x["id"]: x for x in j["applications"]}
check("отказ записан", a[A2]["status"] == "Не подошёл" and a[A2]["reject_reason"] == rs[0]["name"] and a[A2]["reject_comment"] == "smoke-отказ", str(a[A2]))
c, _ = api("POST", f"/candidates/{C}/status", {"status_name": "нет такого"}); check("неизвестный статус → 400", c == 400)
c, _ = api("POST", f"/candidates/{C}/status", {"application_id": 999999, "status_id": 1}); check("чужой/несуществующий отклик → 400", c == 400)
c, j = api("POST", f"/candidates/{C}/status", {"application_id": A2, "status_id": None}); check("null → «Новый»", c == 200)
c, _ = api("DELETE", f"/applications/{A2}"); check("убрать из вакансии", c == 200)

print("• история")
body = {"kind": "call", "body": "Звонок 4:12. Договорились о собеседовании.", "occurred_at": "2026-11-24T10:00:00+03:00", "external_id": "call-1", "source": "retynex"}
c, j = api("POST", f"/candidates/{C}/activities", body); check("запись звонка", c == 200 and j["duplicate"] is False); AID = j.get("id")
c, j = api("POST", f"/candidates/{C}/activities", body); check("повтор → duplicate", c == 200 and j["duplicate"] is True)
c, _ = api("POST", f"/candidates/{C}/activities", {"kind": "xxx", "body": "t"}); check("kind валидируется", c == 400)
c, j = api("GET", f"/candidates/{C}/activities?kind=call"); check("список по kind", j["total"] == 1 and j["items"][0]["source"] == "retynex")
c, j = api("GET", f"/candidates/{C}/activities"); check("в истории есть этапы/системные", j["total"] >= 3)
c, _ = api("DELETE", f"/activities/{AID}"); check("удалить запись", c == 200)

print("• задачи")
c, j = api("POST", f"/candidates/{C}/tasks", {"title": "Перезвонить", "due_at": "2026-11-25T12:00:00+03:00"}); T = j["id"]; check("задача по кандидату", c == 200)
c, j = api("POST", "/tasks", {"title": "Общая задача"}); T2 = j["id"]
c, j = api("GET", f"/tasks?candidate_id={C}&done=false"); check("список задач", j["total"] == 1)
c, _ = api("PATCH", f"/tasks/{T}", {"done": True}); c, j = api("GET", f"/tasks?candidate_id={C}&done=true"); check("отметить выполненной", j["total"] == 1 and j["items"][0]["done_at"])
api("DELETE", f"/tasks/{T}"); c, _ = api("DELETE", f"/tasks/{T2}"); check("удалить задачу", c == 200)

print("• собеседования")
c, j = api("POST", f"/candidates/{C}/applications", {"vacancy_id": V2}); A3 = j["application_id"]
c, j = api("POST", "/interviews", {"candidate_id": C, "vacancy_id": V, "scheduled_at": "2026-12-01T11:00:00+03:00", "kind": "office", "location": "Баумана 1", "duration_min": 45}); check("создать собеседование", c == 200, str(j)); I = j["id"]
c, j = api("GET", f"/interviews/{I}"); check("get", j["duration_min"] == 45 and j["status"] == "planned" and j["candidate"].startswith("Орлова"))
c, j = api("GET", "/interviews?from=2026-12-01T00:00:00Z&to=2026-12-02T00:00:00Z"); check("диапазон дат", j["total"] == 1)
c, j = api("GET", f"/candidates/{C}"); check("соискатель двинут по воронке (Приглашён)", any(x["status"] and x["status"].startswith("Приглашён") for x in j["applications"]), str([x["status"] for x in j["applications"]]))
c, j = api("PATCH", f"/interviews/{I}", {"status": "done"}); check("статус «проведено»", c == 200 and j["status"] == "done")
c, j = api("GET", f"/candidates/{C}"); check("статус воронки «Проведено собеседование»", any(x["status"] == "Проведено собеседование" for x in j["applications"]), str([x["status"] for x in j["applications"]]))
c, _ = api("POST", "/interviews", {"candidate_id": C, "scheduled_at": "вчера"}); check("плохая дата → 400", c == 400)

print("• офферы")
c, j = api("POST", f"/candidates/{C}/offers", {"position": "Медсестра", "vacancy_id": V, "salary": 50000, "start_date": "2027-01-10", "status": "sent"}); O = j["id"]; check("оффер", c == 200)
c, j = api("PATCH", f"/offers/{O}", {"status": "accepted"}); check("принят", c == 200 and j["status"] == "accepted")
c, j = api("GET", f"/candidates/{C}"); check("нанят: статус «принял»", any(x["status"] and "принял" in x["status"] for x in j["applications"]), str([x["status"] for x in j["applications"]]))
c, j = api("GET", f"/vacancies/{V}"); check("в вакансии hired=1", j["hired"] == 1, str(j.get("hired")))
c, j = api("GET", f"/candidates/{C}/offers"); check("список офферов", len(j) == 1)

print("• оценки")
c, j = api("POST", f"/candidates/{C}/scorecards", {"recommendation": "yes", "criteria": {"skills": 4, "fit": 5}, "comment": "api"}); check("оценка через API", c == 200 and j.get("id"), str(j))
c, _ = api("POST", f"/candidates/{C}/scorecards", {"recommendation": "maybe"}); check("recommendation валидируется", c == 400)
c, _ = api("POST", f"/candidates/{C}/scorecards", {"recommendation": "yes", "criteria": {"skills": 9}}); check("критерий 1..5", c == 400)
c, j = api("GET", f"/candidates/{C}/scorecards"); check("список оценок", c == 200 and len(j) == 1 and j[0]["avg"] == 4.5, str(j))
c, _ = api("POST", f"/candidates/{C}/scorecards", {"recommendation": "yes"}, token=RO); check("read-токен не пишет оценки", c == 403)

print("• файлы")
payload = ("резюме smoke\n" * 50).encode()
bnd = uuid.uuid4().hex
raw = (f'--{bnd}\r\nContent-Disposition: form-data; name="file"; filename="resume.txt"\r\nContent-Type: text/plain\r\n\r\n').encode() + payload + f"\r\n--{bnd}--\r\n".encode()
c, j = api("POST", f"/candidates/{C}/files", raw=raw, headers={"Content-Type": f"multipart/form-data; boundary={bnd}"}); check("загрузка", c == 200 and j["size"] == len(payload), str(j)); F = j.get("id")
c, j = api("GET", f"/candidates/{C}/files"); check("список файлов", len(j) == 1 and j[0]["name"] == "resume.txt")
c, b = api("GET", f"/files/{F}"); check("скачивание совпадает", b == payload)
c, _ = api("DELETE", f"/files/{F}"); check("удалить файл", c == 200)

print("• вебхуки")
time.sleep(2.5)
events = {e[0] for e in got}
for need in ["candidate.created", "candidate.updated", "candidate.status_changed", "application.created", "activity.created", "interview.created", "interview.status_changed", "offer.created", "offer.status_changed"]:
    check(f"событие {need}", need in events, f"получены: {sorted(events)}")
if SECRET:
    check("HMAC-подпись верна", all(e[1] == "sha256=" + hmac.new(SECRET.encode(), e[3], hashlib.sha256).hexdigest() for e in got))
else: print("  (секрет вебхука не найден — подпись не проверена)")

print("• удаление и лимит")
c, _ = api("DELETE", f"/candidates/{C}"); check("удалить соискателя", c == 200)
c, _ = api("GET", f"/candidates/{C}"); check("после удаления 404", c == 404)
api("DELETE", f"/candidates/{C2}")
rate_tok = make_token("smoke-rate", "read"); hit429 = False
for _ in range(620):
    c, _ = api("GET", "/ping", token=rate_tok)
    if c == 429: hit429 = True; break
check("rate limit → 429", hit429)

# уборка: вебхук и токены
_, html = admin("/settings/integrations")
for hid in re.findall(r'/settings/webhooks/(\d+)/delete', html): admin(f"/settings/webhooks/{hid}/delete", {})
for tid in re.findall(r'/settings/tokens/(\d+)/revoke', html): admin(f"/settings/tokens/{tid}/revoke", {})
for vid in (V, V2): api("PATCH", f"/vacancies/{vid}", {"status": "archived"}, token=TOK) if False else None
print(f"\nИтого: {ok} ок, {fail} ошибок"); sys.exit(1 if fail else 0)
