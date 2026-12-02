#!/usr/bin/env python3
"""Проверка безопасности и аудита на ТЕСТОВОМ стенде:  python3 ops/security_smoke.py http://127.0.0.1:8091 ops/demo.env
2FA (TOTP), резервные коды, роль «только просмотр», журнал действий, политика паролей, CSV-инъекции, автоматизации, оценки."""
import base64, hashlib, hmac, http.cookiejar, os, re, struct, sys, time, urllib.error, urllib.parse, urllib.request

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8091").rstrip("/")
ENV = dict(l.strip().split("=", 1) for l in open(sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "demo.env")) if "=" in l and not l.startswith("#"))
ok = fail = 0
def check(name, cond, extra=""):
    global ok, fail
    if cond: ok += 1
    else: fail += 1; print("  ✗", name, extra)

class NoRedir(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k): return None
class Sess:
    def __init__(self):
        self.cj = http.cookiejar.CookieJar()
        self.op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.cj), NoRedir)
    def req(self, path, data=None, method=None):
        body = urllib.parse.urlencode(data, doseq=True).encode() if data is not None else None
        r = urllib.request.Request(BASE + path, data=body, method=method, headers={"Origin": BASE})
        try:
            with self.op.open(r) as x: return x.status, x.read().decode(), dict(x.headers)
        except urllib.error.HTTPError as e: return e.code, e.read().decode(errors="replace"), dict(e.headers)

def totp(secret, t=None):
    key = base64.b32decode(secret.upper() + "=" * (-len(secret) % 8))
    c = struct.pack(">Q", int((t or time.time()) // 30))
    h = hmac.new(key, c, hashlib.sha1).digest(); o = h[19] & 15
    return "%06d" % ((struct.unpack(">I", h[o:o+4])[0] & 0x7fffffff) % 1000000)

adm = Sess()
c, _, h = adm.req("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]}); check("вход админа", c == 303, c)

print("• политика паролей и роли")
uniq = str(int(time.time()))
c, html, _ = adm.req("/team", {"name": "Слабый", "email": f"weak{uniq}@t.local", "password": "12345678", "role": "recruiter"}); check("слабый пароль отклонён", "минимум 10" in html or "простой" in html)
VPW = "Strong-Viewer-Pass-77"
c, html, _ = adm.req("/team", {"name": "Наблюдатель", "email": f"viewer{uniq}@t.local", "password": VPW, "role": "viewer"}); check("создан viewer", "создан" in html)
v = Sess(); c, *_ = v.req("/login", {"email": f"viewer{uniq}@t.local", "password": VPW}); check("viewer вошёл", c == 303)
c, *_ = v.req("/candidates"); check("viewer читает список", c == 200)
c, *_ = v.req("/candidates", {"full_name": "Не должен создаться", "phone": "+79990001122"}); check("viewer: запись запрещена (403)", c == 403, c)
c, *_ = v.req("/candidates/export.csv"); check("viewer: экспорт запрещён", c == 403, c)
c, *_ = v.req("/audit"); check("viewer: журнал недоступен", c in (403,), c)
c, *_ = v.req("/settings"); check("viewer: настройки недоступны", c == 403, c)

print("• 2FA")
c, html, _ = adm.req("/profile/2fa/start", {}); m = re.search(r"([A-Z2-7]{32})", html); check("старт 2FA: секрет", bool(m)); secret = m.group(1) if m else "A" * 32
check("QR выдан", "<svg" in html)
c, html, _ = adm.req("/profile/2fa/enable", {"code": "000000"}); check("неверный код не включает", "не подошёл" in html)
c, html, _ = adm.req("/profile/2fa/enable", {"code": totp(secret)}); check("верный код включает", "включена" in html.lower())
codes = re.findall(r"\b[0-9a-f]{4}-[0-9a-f]{4}\b", html); check("8 резервных кодов", len(codes) == 8, len(codes))
s2 = Sess(); c, html, hd = s2.req("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]}); check("после пароля — запрос кода", c == 200 and "Код подтверждения" in html, c)
c, *_ = s2.req("/"); check("без кода в систему не попасть", c == 303)
c, html, _ = s2.req("/login/2fa", {"code": "123456"}); check("неверный код 2FA", "Неверный код" in html)
c, *_ = s2.req("/login/2fa", {"code": totp(secret)}); check("верный код 2FA → вход", c == 303)
c, *_ = s2.req("/"); check("сессия действует", c == 200)
s3 = Sess(); s3.req("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]})
c, *_ = s3.req("/login/2fa", {"code": codes[0]}); check("вход по резервному коду", c == 303)
s4 = Sess(); s4.req("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]})
c, html, _ = s4.req("/login/2fa", {"code": codes[0]}); check("резервный код одноразовый", "Неверный код" in html)
s5 = Sess(); s5.req("/login", {"email": ENV["ADMIN_EMAIL"], "password": ENV["ADMIN_PASSWORD"]})
for _ in range(5): s5.req("/login/2fa", {"code": "111111"})
c, html, hd5 = s5.req("/login/2fa", {"code": totp(secret)}); c2, *_ = s5.req("/")
check("после 5 ошибок вход по коду блокируется", c == 303 and c2 == 303, f"{c} {c2}")

print("• профиль и сессии")
c, html, _ = s2.req("/profile"); check("профиль: список входов", "Активные входы" in html)
c, html, _ = s2.req("/profile/password", {"current": "wrong", "new": "Aaaaaaaa11-xyz", "confirm": "Aaaaaaaa11-xyz"}); check("смена пароля требует текущий", "неверно" in html)

print("• журнал действий")
c, html, _ = s2.req("/audit"); check("журнал открывается", c == 200 and "Журнал действий" in html)
for needle in ["Неудачный вход", "Вход", "2FA включена"]:
    check(f"в журнале: {needle}", needle in html)
c, csvb, hd = s2.req("/audit.csv"); check("журнал → CSV", c == 200 and "Время" in csvb)

print("• CSV-инъекция")
c, html, _ = s2.req("/candidates", {"full_name": "=HYPERLINK(\"http://evil\",\"x\")", "phone": "+79991230001"})
c, csvb, _ = s2.req("/candidates/export.csv"); check("формулы в CSV экранированы", "'=HYPERLINK" in csvb and ";=HYPERLINK" not in csvb and not re.search(r"(^|\n)=HYPERLINK", csvb))

print("• автоматизации и оценки")
c, html, _ = s2.req("/settings/automations"); check("страница автоматизаций", c == 200)
sid = re.search(r'<option value="(\d+)">Приглашён на собеседование', html)
if sid:
    s2.req("/settings/automations", {"name": "t-auto", "status_id": sid.group(1), "action": "task", "title": "Подтвердить {имя}", "due_hours": "2"})
    c, html, _ = s2.req("/settings/automations"); check("автоматизация создана", "t-auto" in html)
    c, html, _ = s2.req("/candidates?q=79991230001")
    cid = re.search(r'/candidates/(\d+)"', html)
    if cid:
        c, *_ = s2.req(f"/candidates/{cid.group(1)}/status", {"status_id": sid.group(1)})
        c, html, _ = s2.req(f"/candidates/{cid.group(1)}?tab=notes"); check("автоматизация создала задачу", "Подтвердить" in html, c)
        c, *_ = s2.req(f"/candidates/{cid.group(1)}/scorecards", {"recommendation": "yes", "c_skills": "4", "c_fit": "5", "comment": "хорош"}); check("оценка сохранена", c == 303)
        c, html, _ = s2.req(f"/candidates/{cid.group(1)}?tab=scores"); check("оценка видна", "Скорее да" in html and "4.5" in html)
        c, *_ = s2.req(f"/candidates/{cid.group(1)}/rating", {"rating": "4"}); check("рейтинг звёздами", c in (303, 204))
        c, *_ = s2.req(f"/candidates/{cid.group(1)}/delete", {}); 
else:
    check("есть статус для автоматизации", False)

print("• персональные данные и публичные страницы")
c, *_ = s2.req("/candidates", {"full_name": "Подлежит Забвению", "phone": "+79995550101", "email": "forget@example.com", "summary": "секретное резюме"})
c, html, _ = s2.req("/candidates?q=79995550101"); m = re.search(r'/candidates/(\d+)"', html); check("кандидат для обезличивания создан", bool(m))
if m:
    fid = m.group(1)
    s2.req(f"/candidates/{fid}/activities", {"kind": "note", "body": "личная заметка"})
    c, *_ = v.req(f"/candidates/{fid}/anonymize", {}); check("viewer не может обезличить", c == 403, c)
    c, *_ = s2.req(f"/candidates/{fid}/anonymize", {}); check("обезличивание", c == 303)
    c, html, _ = s2.req(f"/candidates/{fid}?tab=history")
    check("имя и контакты стёрты", "Обезличен #" in html and "forget@example.com" not in html and "79995550101" not in html and "секретное" not in html and "личная заметка" not in html)
    c, html, _ = s2.req("/candidates?q=forget"); check("не находится поиском", "forget@example.com" not in html)
    s2.req(f"/candidates/{fid}/delete", {})
c, html, _ = s2.req("/settings/privacy"); check("страница срока хранения", c == 200 and "Срок хранения" in html)
c, html, _ = s2.req("/settings/privacy/run", {"months": "36"}); check("очистка без подтверждения ничего не делает", "Готово: обезличено" not in html)
pub = Sess(); c, html, _ = pub.req("/careers"); check("публичная страница вакансий без входа", c == 200 and "Открытые вакансии" in html)
c, *_ = pub.req("/ui/counters"); check("служебное API закрыто без входа", c == 303)
c, html, _ = s2.req("/candidates?view=mine"); check("быстрый фильтр «Мои»", c == 200)
for vw in ["stale", "overdue", "nocontact"]:
    c, *_ = s2.req(f"/candidates?view={vw}"); check(f"быстрый фильтр {vw}", c == 200)

print("• служебное")
c, js, _ = s2.req("/ui/counters"); check("счётчики", c == 200 and '"new"' in js)
c, js, _ = s2.req("/ui/search?q=" + urllib.parse.quote("Иван")); check("глобальный поиск", c == 200 and "candidates" in js)
c, html, _ = s2.req("/ui/bell"); check("колокольчик", c == 200)
c, js, hd = s2.req("/sw.js"); check("service worker", c == 200 and "fetch" in js)
c, html, _ = s2.req("/analytics?days=90"); check("аналитика", c == 200 and "Воронка найма" in html)

# уборка: выключаем 2FA тестовому админу, чтобы стенд остался удобным
c, *_ = s2.req("/profile/2fa/disable", {"password": ENV["ADMIN_PASSWORD"]})
print(f"\nитог: {ok} ок, {fail} ошибок"); sys.exit(1 if fail else 0)
