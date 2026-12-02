#!/usr/bin/env python3
"""Нормализует выгрузку врачей (xlsx с prodoctorov.ru + пометки обзвона) в doctors.json для ops/import/load_doctors.sql.
Один врач = одна запись: листы склеиваются по ссылке на профиль (иначе по ФИО), флаги объединяются, комментарии собираются.
Использование: normalize_doctors.py файл.xlsx выход.json    (выход с персональными данными — НЕ коммитить)"""
import collections, datetime, json, re, sys
import openpyxl

SRC, OUT = sys.argv[1], sys.argv[2]
wb = openpyxl.load_workbook(SRC, data_only=True)
FILE_DATE = (wb.properties.modified or datetime.datetime.now()).date().isoformat()
PRIORITY = ["Стоматологи ", "Стоматологи Гульчачак", "Переделать под ортопедов", "Имплантологи", "Новая выгрузка"]

HEAD = {  # заголовок (нижний регистр, без пробелов по краям) -> поле
    "фио врача": "name", "фио": "name", "комментарий": "comment", "специальность": "spec", "специализация": "spec", "стаж": "exp",
    "категория": "cat", "кол-во отзывов": "reviews", "ссылка": "link", "подходит?": "suit", "номер телефона": "phone",
    "позвонили": "called", "дозвонились": "reached", "отправили сообщение": "msg", "причина недозвона": "fail_reason",
    "интересна работа у нас": "interested", "неинтересна работа у нас": "not_interested", "причина почему не интересна": "not_int_reason",
    "подходит нам": "fits", "не подходит нам": "not_fits", "почему не подходит нам": "not_fit_reason",
    "готов подойти на собеседование": "ready", "пришел на собеседование": "came", "принят на работу": "hired",
    "почему не принят на работу?": "not_hired_reason", "сколько контактов нужно": "need_contacts",
}
DATE_AFTER = {"called": "call_date", "msg": "msg_date", "ready": "ready_date", "came": "came_date", "hired": "hired_date"}


def truthy(v):
    return v is True or str(v).strip().lower() == "true"


def norm_name(s):
    return re.sub(r"\s+", " ", str(s).strip().lower().replace("ё", "е"))


def read_sheet(ws):
    rows = list(ws.iter_rows(values_only=True))
    if not rows or len(rows[0]) < 5:
        return []
    hdr = [(str(h).strip().lower() if h else "") for h in rows[0]]
    cmap, prev_field = {}, None
    for i, h in enumerate(hdr):
        if h in HEAD:
            cmap[i] = HEAD[h]
            prev_field = HEAD[h]
        elif h == "дата" and prev_field in DATE_AFTER:
            cmap[i] = DATE_AFTER[prev_field]
        elif h == "" and i == 1 and "комментарий" not in hdr and "name" in cmap.values():
            cmap[i] = "comment"  # лист «Стоматологи »: безымянная колонка с комментариями
        elif h == "" and i >= 10 and ws.title == "Имплантологи":
            cmap[i] = "impl_note" if i == 11 else "impl_cnt"
    out = []
    for r in rows[1:]:
        if not r or not r[0] or not str(r[0]).strip():
            continue
        rec = {"sheet": ws.title}
        for i, f in cmap.items():
            if i < len(r) and r[i] not in (None, ""):
                rec[f] = r[i]
        nm = str(rec.get("name", ""))
        if re.search(r"\d{6}", nm):
            rec["name_phones"] = " / ".join(re.findall(r"\+?\d[\d\s\-\(\)]{9,}\d", nm))
            rec["name"] = re.split(r"\s+-\s+|\s*📱|\s*Телефон", nm)[0].strip(" -,")
        out.append(rec)
    return out


def profile_id(link):
    m = re.search(r"/vrach/(\d+)-", str(link or ""))
    return m.group(1) if m else None


recs = []
for name in PRIORITY:
    if name in wb.sheetnames:
        recs += read_sheet(wb[name])

# ── склейка ──
by_key, by_name = {}, collections.defaultdict(list)
recs = [r for r in recs if profile_id(r.get("link") or r.get("rel"))] + [r for r in recs if not profile_id(r.get("link") or r.get("rel"))]
for r in recs:
    rel = r.get("link") or r.get("rel")
    pid = profile_id(rel)
    key = ("p" + pid) if pid else None
    nn = norm_name(r["name"])
    if key is None:
        cands = [k for k in by_name.get(nn, []) if k.startswith("p")]
        key = cands[0] if len(set(cands)) == 1 else "n:" + nn
    by_key.setdefault(key, []).append(r)
    if key not in by_name[nn]:
        by_name[nn].append(key)


def first(rs, f):
    for r in rs:
        v = r.get(f)
        if v not in (None, "", "-", "--"):
            return v
    return None


def parse_exp(v):
    if v is None:
        return None
    s = str(v).strip().lower()
    if "меньше года" in s:
        return 0
    m = re.search(r"(\d+)(?:[.,]\d+)?", s)
    return int(m.group(1)) if m else None


def exp_bucket(y):
    if y is None:
        return None
    return "none" if y == 0 else "lt1" if y < 1 else "1-3" if y <= 3 else "3-5" if y <= 5 else "5-10" if y <= 10 else "10plus"


def parse_phone(v):
    if v is None:
        return None, []
    parts = re.split(r"[/\n;,]| тел", str(v))
    nums = []
    for p in parts:
        d = re.sub(r"\D", "", p.split(".")[0] if re.fullmatch(r"\s*\d+\.0\s*", p) else p)
        if len(d) == 11 and d[0] in "78":
            d = "7" + d[1:]
        elif len(d) == 10:
            d = "7" + d
        if len(d) == 11 and d[0] == "7" and d not in nums:
            nums.append(d)
    fmt = lambda d: f"+7 {d[1:4]} {d[4:7]}-{d[7:9]}-{d[9:11]}"
    return (fmt(nums[0]) if nums else None), [fmt(x) for x in nums[1:]]


def d_of(v):
    if isinstance(v, (datetime.datetime, datetime.date)):
        return v.date().isoformat() if isinstance(v, datetime.datetime) else v.isoformat()
    return None


SPEC_TAG = [("имплантолог", "имплантолог"), ("ортопед", "ортопед"), ("хирург", "хирург"), ("детск", "детский"), ("ортодонт", "ортодонт"),
            ("артодонт", "ортодонт"), ("гигиенист", "гигиенист"), ("пародонтолог", "пародонтолог"), ("гнатолог", "гнатолог"),
            ("челюстно", "чло"), ("терапевт", "терапевт")]
RX = {
    "no_answer": r"ндз|недозвон|автоответчик|не берет|не берёт|не взял|сброс|сбрасыв|недоступ|не доступ|аб недоступ|занят[^а-я]|не ответ",
    "bad_number": r"не сущ|не обслуж|не её|не ее|не его|не она|технический номер|не доступен данный вид|номер не",
    "no_messenger": r"в сети не зарег|не зарегест|не зарегист",
    "declined": r"не рассматр|не рассмат|неактуальн|не актуальн|не акт\b|не актульн|неинтересн|не интересн|не подошл|условия не|отказ|нет времени|нет свободного|не работает|не в поиске|не ищет|не планирует|работа у дома|не может совмещать|загруженн|не нуждаюсь|своя клиника|свою клинику|в москве|переехал|другую сферу|совмещение не|нет времени для",
    "maternity": r"декрет",
    "callback": r"подумает|перезвонит|позвонить|созвон|связаться|жду дат|жду ",
    "interview": r"назначаем встреч|встреча в|собеседован|интересно, общаемся|рассматривает адот",
    "dnc": r"не звонить",
    "whatsapp": r"вотсап|ватсап|восап|whatsapp|\bwa\b|мессенджер|смс|сбщ",
    "own_clinic": r"своя клиника|свою клинику|собственник",
    "schedule": r"\d+\s*(дн|раз|час|процент|%)|сокращенн|график|\bсмен|суббот|вечер|неполн|дня в нед|в неделю|в месяц",
}
REASONS = [  # (regex, причина отказа)
    (r"нет времени|нет свободного|загруженн|занятост|совмещ", "Нет времени / полная занятость"),
    (r"своя клиника|свою клинику|собственник", "Своя клиника / собственник"),
    (r"декрет", "В декрете"),
    (r"москв|переехал|другую сферу|не работает", "Уехал(а) / сменил(а) сферу"),
    (r"только ортопед|только по ортопед|детский врач|ортодонт|артодонт|не занимается детс", "Не наша специализация"),
    (r"не сущ|не обслуж|не её|не ее|не его|не она|технический номер", "Неверный номер"),
    (r"не рассматр|не рассмат|неактуальн|не актуальн|не акт\b|неинтересн|не интересн|не в поиске|не ищет|не планирует|не нуждаюсь|работа у дома|отказ", "Не ищет работу / не интересно"),
]


def has(k, t):
    return re.search(RX[k], t, re.I) is not None


docs = []
for key, rs in by_key.items():
    rs = sorted(rs, key=lambda r: PRIORITY.index(r["sheet"]) if r["sheet"] in PRIORITY else 99)
    name = re.sub(r"\s+", " ", first(rs, "name").strip())
    link = first(rs, "link")
    rel = None
    if link and not str(link).startswith("http"):
        rel, link = link, "https://prodoctorov.ru" + str(link)
    link = re.sub(r"#.*$", "", str(link)) if link else None
    specs_raw = [first(rs, "spec")] + [r.get("spec") for r in rs]
    specs = []
    for s in specs_raw:
        for t in re.split(r"[,]| и ", str(s or "")):
            t = re.sub(r"\s+", " ", t.strip())
            fix = {"имплантолог": "Стоматолог-имплантолог", "больше ортопед": "Стоматолог-ортопед", "хирург": "Стоматолог-хирург",
                   "стоматолог ортопед": "Стоматолог-ортопед", "ортопед": "Стоматолог-ортопед", "стоматолог ортопед хирург": "Стоматолог-ортопед|Стоматолог-хирург"}
            for t in fix.get(t.lower(), t).split("|") if t else []:
                if t.lower() not in ("специализация", "специальность") and t.lower() not in [x.lower() for x in specs]:
                    specs.append(t[0].upper() + t[1:])
    years = next((parse_exp(r.get("exp")) for r in rs if parse_exp(r.get("exp")) is not None), None)
    cats = set()
    for r in rs:
        for v in (r.get("cat"), r.get("exp")):
            for t in re.split(r",", str(v or "")):
                t = t.strip()
                if re.search(r"категори|к\.м\.н|д\.м\.н|профессор", t, re.I) and t.lower() not in ("категория", "стаж категория"):
                    cats.add(re.sub(r"^\d+\s+(?=\d)", "", re.sub(r"^\d+\s*(лет|года|год)\s*,?\s*", "", t)).strip())
    seen_c, cl = set(), []
    for c in sorted(c for c in cats if c and not re.fullmatch(r"\d+", c)):
        if c.lower() not in seen_c:
            seen_c.add(c.lower())
            cl.append(c[0].upper() + c[1:] if not re.match(r"[кд]\.м\.н", c, re.I) else c.lower())
    category = ", ".join(cl)
    rv = next((parse_exp(r.get("reviews")) for r in rs if parse_exp(r.get("reviews")) is not None), None)
    # все номера врача из всех его строк и листов: первый — основной, остальные — дополнительные
    all_phones = []
    for r in rs:
        pr, ex = parse_phone(" / ".join(str(x) for x in (r.get("phone"), r.get("name_phones")) if x))
        for x in ([pr] if pr else []) + ex:
            if x not in all_phones:
                all_phones.append(x)
    phone, extra_phones = (all_phones[0] if all_phones else None), all_phones[1:]
    comments, seen = [], set()
    for r in rs:
        for f in ("comment", "fail_reason", "not_int_reason", "not_fit_reason", "not_hired_reason", "impl_note", "need_contacts"):
            v = r.get(f)
            if v is None or str(v).strip() in ("", "-", "True", "False"):
                continue
            s = re.sub(r"\s+", " ", str(v)).strip()
            if re.fullmatch(r"\d+(\.0)?", s) and f in ("impl_note", "need_contacts") and False:
                continue
            if s.lower() not in seen:
                seen.add(s.lower())
                label = {"fail_reason": "Причина недозвона", "not_int_reason": "Почему не интересно", "not_fit_reason": "Почему не подходит нам",
                         "not_hired_reason": "Почему не принят", "need_contacts": "Сколько контактов нужно"}.get(f)
                comments.append((label + ": " if label else "") + s)
    text = " | ".join(comments).lower()
    flag = lambda f: any(truthy(r.get(f)) for r in rs)
    dates = lambda f: next((d_of(r.get(f)) for r in rs if d_of(r.get(f))), None)
    called, reached, msg = flag("called"), flag("reached"), flag("msg")
    interested, not_interested, not_fits, ready, came, hired = flag("interested"), flag("not_interested"), flag("not_fits"), flag("ready"), flag("came"), flag("hired")
    suit = flag("suit")
    sig = {k: has(k, text) for k in RX}
    # ── этап воронки: явные флаги важнее текста; конфликты помечаются для проверки человеком ──
    conflict = (sig["declined"] and (sig["callback"] or sig["interview"] or ready)) or (ready and not_fits)
    if hired:
        status, reason = "Приглашение на работу принял", None
    elif came:
        status, reason = "Проведено собеседование", None
    elif not_fits:
        status, reason = "Не подошёл", "Не подходит по требованиям"
    elif ready or (sig["interview"] and not sig["declined"]):
        status, reason = "Приглашён на собеседование", None
    elif sig["dnc"]:
        status, reason = "Чёрный список", None
    elif sig["bad_number"] and not sig["callback"]:
        status, reason = "Неверный номер", "Неверный номер"
    elif not_interested or (sig["declined"] and not sig["callback"] and not sig["interview"]):
        status = "Не заинтересован"
        reason = next((n for rx, n in REASONS if re.search(rx, text, re.I)), "Другое")
    elif sig["maternity"]:
        status, reason = "Резерв", None
    elif reached or interested or sig["callback"] or sig["interview"]:
        status, reason = "Телефонное интервью", None
    elif called or sig["no_answer"]:
        status, reason = "Не дозвонились", None
    elif msg or sig["whatsapp"]:
        status, reason = "Взят в работу", None
    else:
        status, reason = None, None
    # ── вакансия ──
    low = " ".join(specs).lower() + " " + text
    sheets = {r["sheet"] for r in rs}
    if "имплантолог" in low or "хирург" in low or "Имплантологи" in sheets:
        vac = "Врач-стоматолог-хирург / имплантолог"
    elif "ортопед" in low or "Переделать под ортопедов" in sheets and "ортопед" in low:
        vac = "Врач-стоматолог-ортопед"
    else:
        vac = "Врач-стоматолог-терапевт"
    touched = called or reached or msg or interested or not_interested or ready or came or hired or bool(comments) or status is not None
    # ── медицинский профиль ──
    sched = [re.sub(r"^[^:]{3,30}: ", "", c) for c in comments if re.search(RX["schedule"], c, re.I)]
    employment = None
    if re.search(r"полная занятость|полной занятост|полная загруженность", text):
        employment = "Полная занятость"
    elif sig["own_clinic"]:
        employment = "Своя клиника / собственник"
    elif sig["maternity"]:
        employment = "В декрете"
    elif re.search(r"совмещ|в 2х местах|нескольких мест|много где", text):
        employment = "Совмещает / работает в нескольких местах"
    sch_status = None
    if sched:
        sch_status = "agreed" if re.search(r"устраивает|согласн|готов[аы]? работать", " ".join(sched), re.I) and not sig["declined"] else "offered"
    tags = ["проДокторов"]
    for rx, tg in SPEC_TAG:
        if re.search(rx, low) and tg not in tags:
            tags.append(tg)
    if re.search(r"высш", category, re.I):
        tags.append("высшая категория")
    if re.search(r"к\.м\.н|д\.м\.н|профессор", category, re.I):
        tags.append("учёная степень")
    if conflict:
        tags.append("проверить статус")
    if sig["whatsapp"]:
        tags.append("вотсап")
    if sig["dnc"]:
        tags.append("не звонить")
    if sig["maternity"]:
        tags.append("в декрете")
    if sig["own_clinic"]:
        tags.append("своя клиника")
    if sig["no_messenger"]:
        tags.append("нет в мессенджере")
    if sig["bad_number"]:
        tags.append("неверный номер")
    if suit and phone:
        tags.append("телефон найден")
    for sh, tg in (("Имплантологи", "выгрузка: имплантологи"),):
        if sh in sheets:
            tags.append(tg)
    primary = specs[0] if specs else "Стоматолог"
    med = {"specialties": specs, "exp_years": years, "category": category or None, "reviews": rv, "profile_url": link,
           "schedule": " ; ".join(sched) or None, "schedule_status": sch_status, "employment": employment, "extra_phones": extra_phones or None,
           "clinic_note": None}
    med = {k: v for k, v in med.items() if v not in (None, [], "")}
    summary = "; ".join(x for x in [f"Специальности: {', '.join(specs)}" if specs else "", f"Стаж: {years} лет" if years is not None else "", f"Категория: {category}" if category else "",
                                    f"Отзывов на ПроДокторов: {rv}" if rv is not None else "", ("Доп. телефоны: " + ", ".join(extra_phones)) if extra_phones else ""] if x)
    docs.append({
        "key": key, "name": name, "phone": phone, "city": "Казань", "job_title": primary, "experience": exp_bucket(years), "link": link, "source": "ПроДокторов",
        "summary": summary, "tags": tags, "med": med, "status": status, "reason": reason, "vacancy": vac if touched or phone else None,
        "called": called, "reached": reached, "msg": msg, "call_date": dates("call_date"), "msg_date": dates("msg_date"), "ready_date": dates("ready_date"),
        "came_date": dates("came_date"), "hired_date": dates("hired_date"), "comments": comments, "file_date": FILE_DATE,
        "task_callback": bool(sig["callback"] and status not in ("Не заинтересован", "Чёрный список", "Неверный номер")),
        "sheets": sorted(sheets),
    })

json.dump(docs, open(OUT, "w"), ensure_ascii=False)
st = collections.Counter(d["status"] or "— (новые)" for d in docs)
print("врачей:", len(docs), "| с телефоном:", sum(1 for d in docs if d["phone"]), "| с комментариями:", sum(1 for d in docs if d["comments"]), "| дата файла:", FILE_DATE)
print("этапы:", dict(st.most_common()))
print("вакансии:", dict(collections.Counter(d["vacancy"] or "— (без отклика)" for d in docs)))
print("причины отказов:", dict(collections.Counter(d["reason"] for d in docs if d["reason"])))
print("со стажем:", sum(1 for d in docs if "exp_years" in d["med"]), "| с графиком:", sum(1 for d in docs if "schedule" in d["med"]), "| с категорией:", sum(1 for d in docs if "category" in d["med"]))
