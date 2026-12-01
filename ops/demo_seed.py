#!/usr/bin/env python3
"""Наполняет ТЕСТОВЫЙ стенд реалистичными данными через API (для проверки интерфейса и демонстрации).
НЕ запускайте на боевой базе.   python3 ops/demo_seed.py http://127.0.0.1:8091 [путь/к/.env]"""
import http.cookiejar, json, os, random, re, sys, urllib.error, urllib.parse, urllib.request
from datetime import datetime, timedelta

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8091").rstrip("/")
ENVF = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "demo.env")
ENV = dict(l.strip().split("=", 1) for l in open(ENVF) if "=" in l and not l.startswith("#"))
random.seed(7)

cj = http.cookiejar.CookieJar()
op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj))
def form(path, data):
    req = urllib.request.Request(BASE + path, data=urllib.parse.urlencode(data, doseq=True).encode(), headers={"Origin": BASE})
    with op.open(req) as r: return r.read().decode()
form("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]})
TOK = re.search(r"hf_[0-9a-f]{40}", form("/settings/tokens", {"name": "demo-seed", "scope": "write"})).group(0)

def api(method, path, body=None):
    h = {"Authorization": "Bearer " + TOK, "Content-Type": "application/json"}
    req = urllib.request.Request(BASE + "/api/v1" + urllib.parse.quote(path, safe="/?&=%:+-_.,"), data=json.dumps(body).encode() if body is not None else None, method=method, headers=h)
    try:
        with urllib.request.urlopen(req) as r: return json.loads(r.read())
    except urllib.error.HTTPError as e:
        print("ERR", method, path, e.read()[:200]); return {}

for nm, em in [("Алия Рекрутёр", "aliya@demo.local"), ("Марат Рекрутёр", "marat@demo.local")]:
    try: form("/team", {"name": nm, "email": em, "password": "Demo-Recruiter-2026", "role": "recruiter"})
    except Exception as e: print("user", e)
statuses = {s["name"]: s for s in api("GET", "/statuses")}
reasons = [r["name"] for r in api("GET", "/reject-reasons")]
now = datetime.now()

vac_spec = [
    ("Медицинская сестра процедурного кабинета", "Казань", 3, 42000, 55000, 40),
    ("Врач-гирудотерапевт", "Казань", 1, 90000, 140000, 60),
    ("Администратор ресепшн", "Казань", 2, 38000, 48000, 25),
    ("Массажист", "Казань", 2, 45000, 70000, 35),
    ("Менеджер по продажам услуг", "Набережные Челны", 1, 50000, 90000, 50),
    ("Колл-центр: оператор", "Казань", 4, 35000, 45000, 20),
]
vacs = []
for title, city, plan, a, b, days in vac_spec:
    v = api("POST", "/vacancies", {"title": title, "city": city, "plan_hires": plan, "salary_from": a, "salary_to": b,
            "address": "ул. Баумана, 51", "deadline": (now + timedelta(days=days)).strftime("%Y-%m-%d")})
    vacs.append(v)

first_f = ["Анна","Мария","Елена","Ольга","Наталья","Ирина","Светлана","Татьяна","Екатерина","Юлия","Алсу","Гульнара","Лейсан","Эльвира","Динара","Айгуль","Марат","Ильдар","Рустам","Артём","Дмитрий","Алексей","Сергей","Андрей","Тимур","Айрат"]
last = ["Иванова","Петрова","Сидорова","Смирнова","Кузнецова","Попова","Васильева","Соколова","Михайлова","Новикова","Фёдорова","Морозова","Волкова","Алексеева","Лебедева","Семёнова","Егорова","Павлова","Козлова","Степанова","Хасанова","Гарипова","Габдрахманова","Шарипова","Нуриева","Закирова"]
sources = ["hh.ru", "hh.ru", "hh.ru", "Авито", "Сайт", "Рекомендация", "Telegram", "Retynex"]
tags_pool = ["срочно", "опыт 5+", "мед. книжка", "студент", "перезвонить", "сильный", "рекомендован"]
funnel_path = ["Взят в работу","Телефонное интервью","Приглашён на собеседование","Подтвердил собеседование","Проведено собеседование","Приглашён / оффер","Приглашение на работу принял"]
rejects = ["Не подошёл","Отказ после собеседования","Соискатель отказался от собеседования","Не подтвердил выход на работу"]

created = []
for i in range(140):
    sex_f = random.random() < .75
    fn = random.choice(first_f[:16] if sex_f else first_f[16:])
    ln = random.choice(last); ln = ln if sex_f else (ln[:-1] if ln.endswith("а") else ln)
    name = f"{ln} {fn}"
    phone = f"+7 9{random.randint(10,99)} {random.randint(100,999)}-{random.randint(10,99)}-{random.randint(10,99)}"
    v = random.choice(vacs)
    j = api("POST", "/candidates", {"full_name": name, "phone": phone, "email": f"user{i}@example.com", "city": v.get("city") or "Казань",
            "job_title": v["title"], "source": random.choice(sources), "tags": random.sample(tags_pool, k=random.choice([0,0,1,2])),
            "experience": random.choice(["none","lt1","1-3","1-3","3-5","5-10","10plus"]), "salary_expectation": random.choice([40000, 50000, 60000, 80000, 100000]),
            "rating": random.choice([0,0,0,3,4,5]), "company": random.choice(["", "Поликлиника №7", "Медси", "Клиника Эксперт", "Аптека Ригла", ""]),
            "birth_date": f"{random.randint(1970,2003)}-{random.randint(1,12):02d}-{random.randint(1,28):02d}"})
    if not j.get("id"): continue
    cid = j["id"]
    r = random.random()
    if r < .12: created.append(cid); continue       # новые (без отклика)
    app = api("POST", f"/candidates/{cid}/applications", {"vacancy_id": v["id"]})
    if r < .25: created.append(cid); continue
    if r < .62:
        depth = random.randint(1, 5)
        api("POST", f"/candidates/{cid}/status", {"vacancy_id": v["id"], "status_name": funnel_path[depth]})
        if depth in (2, 3, 4) or random.random() < .3:
            t = now + timedelta(days=random.randint(-6, 8), hours=random.randint(0, 6))
            api("POST", "/interviews", {"candidate_id": cid, "vacancy_id": v["id"], "scheduled_at": t.strftime("%Y-%m-%dT%H:00:00+03:00"), "kind": random.choice(["office", "phone", "video"]), "location": "Баумана 51", "duration_min": 45})
    elif r < .72:
        api("POST", f"/candidates/{cid}/status", {"vacancy_id": v["id"], "status_name": "Резерв"})
    elif r < .92:
        api("POST", f"/candidates/{cid}/status", {"vacancy_id": v["id"], "status_name": random.choice(rejects), "reason": random.choice(reasons), "comment": ""})
    else:
        api("POST", f"/candidates/{cid}/status", {"vacancy_id": v["id"], "status_name": "Приглашён / оффер"})
        o = api("POST", f"/candidates/{cid}/offers", {"position": v["title"], "vacancy_id": v["id"], "salary": random.choice([45000, 55000, 70000]), "start_date": (now + timedelta(days=10)).strftime("%Y-%m-%d"), "status": random.choice(["sent", "accepted"])})
    api("POST", f"/candidates/{cid}/activities", {"kind": random.choice(["call", "chat", "note"]), "body": random.choice(["Созвонились, интересна вакансия", "Отправил приглашение в WhatsApp", "Просила перезвонить после 18:00", "Резюме изучено, подходит по опыту"])})
    if random.random() < .35:
        api("POST", f"/candidates/{cid}/tasks", {"title": random.choice(["Перезвонить", "Уточнить график", "Отправить оффер"]), "due_at": (now + timedelta(days=random.randint(-2, 4))).strftime("%Y-%m-%dT12:00:00+03:00")})
    created.append(cid)

api("POST", "/tasks", {"title": "Согласовать план найма на январь"})
print("готово: вакансий", len(vacs), "кандидатов", len(created))

print("дальше: docker compose -p hfdemo --env-file ops/demo.env exec -T db psql -U hireflow < ops/demo_backdate.sql")
