use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::Form as MultiForm;
use chrono::{DateTime, NaiveDate, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder};
use std::collections::HashMap;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::{back, load_reasons, load_statuses, load_users, render, TaskRow, TASK_SELECT};
use crate::util::*;
use crate::view::EXPERIENCES;
use crate::S;

const PER_PAGE: i64 = 50;

// ───────────────────────── фильтры списка ─────────────────────────

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CandFilter {
    pub q: String,
    /// "" — все, "_new" — новые (без статуса, не просмотрены), "_none" — без статуса, иначе — название статуса
    pub st: String,
    pub source: String,
    pub city: String,
    pub tag: String,
    pub exp: String,
    #[serde(deserialize_with = "opt_i64")]
    pub vacancy: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub owner: Option<i64>,
    pub archived: String,
    /// быстрые представления: mine | stale | overdue | nocontact
    pub view: String,
    /// текущий пользователь (для «Мои»), не из запроса
    #[serde(skip)]
    pub me: i64,
    pub sort: String,
    pub dir: String,
    #[serde(deserialize_with = "opt_i64")]
    pub page: Option<i64>,
    // ── расширенные фильтры ──
    /// группа статуса: work | final | reserve | reject
    pub grp: String,
    #[serde(deserialize_with = "opt_i64")]
    pub rating: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub sal_from: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub sal_to: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub age_from: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub age_to: Option<i64>,
    /// создан с / по (YYYY-MM-DD)
    pub from: String,
    pub to: String,
    /// «молчит»: без контактов N дней (0 — вообще не было)
    #[serde(deserialize_with = "opt_i64")]
    pub silent: Option<i64>,
    /// собеседование: upcoming | today | unconfirmed | no_show | done | none
    pub iv: String,
    /// напоминания: overdue | today | none
    pub task: String,
    pub consent: String,
    /// есть контакт: phone | email | telegram | nophone
    pub has: String,
    /// отображение: list (по умолчанию) | board
    pub mode: String,
    /// воронка для канбана
    #[serde(deserialize_with = "opt_i64")]
    pub funnel: Option<i64>,
    // ── медицинский профиль ──
    pub spec: String,
    #[serde(deserialize_with = "opt_i64")]
    pub exp_min: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    pub exp_max: Option<i64>,
    pub mcat: String,
    /// график: any | offered | agreed
    pub sched: String,
}

impl CandFilter {
    fn pairs(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = Vec::new();
        for (k, val) in [
            ("q", self.q.trim().to_string()),
            ("st", self.st.clone()),
            ("source", self.source.clone()),
            ("city", self.city.clone()),
            ("tag", self.tag.clone()),
            ("exp", self.exp.clone()),
            ("vacancy", self.vacancy.map(|x| x.to_string()).unwrap_or_default()),
            ("owner", self.owner.map(|x| x.to_string()).unwrap_or_default()),
            ("archived", self.archived.clone()),
            ("view", self.view.clone()),
            ("sort", self.sort.clone()),
            ("dir", self.dir.clone()),
            ("page", self.page.map(|x| x.to_string()).unwrap_or_default()),
            ("grp", self.grp.clone()),
            ("rating", self.rating.map(|x| x.to_string()).unwrap_or_default()),
            ("sal_from", self.sal_from.map(|x| x.to_string()).unwrap_or_default()),
            ("sal_to", self.sal_to.map(|x| x.to_string()).unwrap_or_default()),
            ("age_from", self.age_from.map(|x| x.to_string()).unwrap_or_default()),
            ("age_to", self.age_to.map(|x| x.to_string()).unwrap_or_default()),
            ("from", self.from.clone()),
            ("to", self.to.clone()),
            ("silent", self.silent.map(|x| x.to_string()).unwrap_or_default()),
            ("iv", self.iv.clone()),
            ("task", self.task.clone()),
            ("consent", self.consent.clone()),
            ("has", self.has.clone()),
            ("mode", self.mode.clone()),
            ("funnel", self.funnel.map(|x| x.to_string()).unwrap_or_default()),
            ("spec", self.spec.clone()),
            ("exp_min", self.exp_min.map(|x| x.to_string()).unwrap_or_default()),
            ("exp_max", self.exp_max.map(|x| x.to_string()).unwrap_or_default()),
            ("mcat", self.mcat.clone()),
            ("sched", self.sched.clone()),
        ] {
            if !val.is_empty() {
                v.push((k.to_string(), val));
            }
        }
        v
    }

    pub fn qs_with(&self, over: &[(&str, &str)]) -> String {
        let mut pairs = self.pairs();
        for (k, val) in over {
            pairs.retain(|(pk, _)| pk.as_str() != *k);
            if !val.is_empty() {
                pairs.push((k.to_string(), val.to_string()));
            }
        }
        serde_urlencoded::to_string(&pairs).unwrap_or_default()
    }
}

pub const FROM_CANDS: &str = " FROM candidates c LEFT JOIN statuses s ON s.id = c.status_id LEFT JOIN users u ON u.id = c.owner_id";

pub fn push_filters(qb: &mut QueryBuilder<'_, Postgres>, f: &CandFilter) {
    qb.push(" WHERE c.archived = ").push_bind(f.archived == "1");
    for w in search_words(&f.q) {
        qb.push(" AND c.search LIKE ").push_bind(format!("%{}%", like_escape(&w)));
    }
    match f.st.as_str() {
        "" => {}
        "_new" => {
            qb.push(" AND c.status_id IS NULL AND NOT c.viewed");
        }
        "_none" | "_nostage" => {
            qb.push(" AND c.status_id IS NULL");
        }
        name => {
            qb.push(" AND s.name = ").push_bind(name.to_string());
        }
    }
    if !f.source.is_empty() {
        qb.push(" AND c.source = ").push_bind(f.source.clone());
    }
    if !f.city.is_empty() {
        qb.push(" AND c.city = ").push_bind(f.city.clone());
    }
    if !f.exp.is_empty() {
        qb.push(" AND c.experience = ").push_bind(f.exp.clone());
    }
    if !f.tag.is_empty() {
        qb.push(" AND ").push_bind(f.tag.to_lowercase()).push(" = ANY(c.tags)");
    }
    if let Some(v) = f.vacancy {
        qb.push(" AND EXISTS (SELECT 1 FROM applications ap WHERE ap.candidate_id = c.id AND ap.vacancy_id = ")
            .push_bind(v)
            .push(")");
    }
    if let Some(o) = f.owner {
        qb.push(" AND c.owner_id = ").push_bind(o);
    }
    match f.view.as_str() {
        "mine" => {
            qb.push(" AND c.owner_id = ").push_bind(f.me);
        }
        "stale" => {
            qb.push(" AND s.grp = 'work' AND GREATEST(c.updated_at, COALESCE((SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id), c.updated_at)) < now() - make_interval(days => ")
                .push_bind(crate::routes::ui::stale_days())
                .push(")");
        }
        "overdue" => {
            qb.push(" AND EXISTS (SELECT 1 FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done AND t.due_at < now())");
        }
        "nocontact" => {
            qb.push(" AND (s.grp = 'work' OR c.status_id IS NULL) AND NOT EXISTS (SELECT 1 FROM activities a WHERE a.candidate_id = c.id AND (a.kind IN ('call','chat','email','meeting') OR (a.source = 'import' AND a.body LIKE 'Из выгрузки: звонили%'))) AND COALESCE(s.name, '') <> 'Не дозвонились'");
        }
        _ => {}
    }
    if ["work", "final", "reserve", "reject"].contains(&f.grp.as_str()) {
        qb.push(" AND s.grp = ").push_bind(f.grp.clone());
    }
    if let Some(r) = f.rating.filter(|r| *r > 0) {
        qb.push(" AND c.rating >= ").push_bind(r as i32);
    }
    if let Some(v) = f.sal_from {
        qb.push(" AND c.salary_expectation >= ").push_bind(v as i32);
    }
    if let Some(v) = f.sal_to {
        qb.push(" AND c.salary_expectation <= ").push_bind(v as i32);
    }
    if let Some(v) = f.age_from {
        qb.push(" AND c.birth_date <= (now()::date - make_interval(years => ").push_bind(v as i32).push("))");
    }
    if let Some(v) = f.age_to {
        qb.push(" AND c.birth_date > (now()::date - make_interval(years => ").push_bind(v as i32 + 1).push("))");
    }
    if let Some(d) = parse_local(&format!("{}T00:00", f.from.trim())) {
        qb.push(" AND c.created_at >= ").push_bind(d);
    }
    if let Some(d) = parse_local(&format!("{}T00:00", f.to.trim())) {
        qb.push(" AND c.created_at < ").push_bind(d + chrono::Duration::days(1));
    }
    if let Some(n) = f.silent {
        if n <= 0 {
            qb.push(" AND NOT EXISTS (SELECT 1 FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting'))");
        } else {
            qb.push(" AND NOT EXISTS (SELECT 1 FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting') AND a.occurred_at > now() - make_interval(days => ")
                .push_bind(n as i32)
                .push("))");
        }
    }
    if !f.spec.is_empty() {
        qb.push(" AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(c.med->'specialties') sp WHERE sp = ").push_bind(f.spec.clone()).push(")");
    }
    if let Some(v) = f.exp_min {
        qb.push(" AND NULLIF(c.med->>'exp_years', '')::int >= ").push_bind(v as i32);
    }
    if let Some(v) = f.exp_max {
        qb.push(" AND NULLIF(c.med->>'exp_years', '')::int <= ").push_bind(v as i32);
    }
    if !f.mcat.is_empty() {
        qb.push(" AND c.med->>'category' ILIKE ").push_bind(format!("%{}%", like_escape(&f.mcat)));
    }
    match f.sched.as_str() {
        "any" => {
            qb.push(" AND c.med ? 'schedule'");
        }
        "offered" | "agreed" => {
            qb.push(" AND c.med->>'schedule_status' = ").push_bind(f.sched.clone());
        }
        _ => {}
    }
    let (day_start, day_end) = today_range();
    match f.iv.as_str() {
        "upcoming" => {
            qb.push(" AND EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id AND i.scheduled_at >= now() AND i.status IN ('planned','confirmed','rescheduled'))");
        }
        "today" => {
            qb.push(" AND EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id AND i.status IN ('planned','confirmed','rescheduled') AND i.scheduled_at >= ")
                .push_bind(day_start)
                .push(" AND i.scheduled_at < ")
                .push_bind(day_end)
                .push(")");
        }
        "unconfirmed" => {
            qb.push(" AND EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id AND i.status IN ('planned','rescheduled') AND i.scheduled_at >= now() AND i.scheduled_at < now() + interval '3 days')");
        }
        "no_show" | "done" => {
            qb.push(" AND EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id AND i.status = ").push_bind(f.iv.clone()).push(")");
        }
        "none" => {
            qb.push(" AND NOT EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id)");
        }
        _ => {}
    }
    match f.task.as_str() {
        "overdue" => {
            qb.push(" AND EXISTS (SELECT 1 FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done AND t.due_at < now())");
        }
        "today" => {
            qb.push(" AND EXISTS (SELECT 1 FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done AND t.due_at >= ")
                .push_bind(day_start)
                .push(" AND t.due_at < ")
                .push_bind(day_end)
                .push(")");
        }
        "none" => {
            qb.push(" AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done)");
        }
        _ => {}
    }
    if ["none", "requested", "given"].contains(&f.consent.as_str()) {
        qb.push(" AND c.consent = ").push_bind(f.consent.clone());
    }
    match f.has.as_str() {
        "phone" => {
            qb.push(" AND COALESCE(c.phone, '') <> ''");
        }
        "email" => {
            qb.push(" AND COALESCE(c.email, '') <> ''");
        }
        "telegram" => {
            qb.push(" AND COALESCE(c.telegram, '') <> ''");
        }
        "nophone" => {
            qb.push(" AND COALESCE(c.phone, '') = ''");
        }
        _ => {}
    }
}

/// Слова поиска; номер телефона в любом виде (8 987…, +7 (987) 187-09-92, 987-187) сводится к цифрам, 8 в начале → 7.
pub fn search_words(q: &str) -> Vec<String> {
    let t = q.trim();
    let only_phone = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || " +-()".contains(c)) && t.chars().filter(|c| c.is_ascii_digit()).count() >= 3;
    if only_phone {
        let mut d: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
        if d.len() == 11 && d.starts_with('8') {
            d.replace_range(0..1, "7");
        }
        return vec![d];
    }
    t.split_whitespace().map(|w| w.to_lowercase()).collect()
}

/// Границы «сегодня» по часовому поясу отображения, в UTC.
fn today_range() -> (DateTime<Utc>, DateTime<Utc>) {
    use chrono::TimeZone;
    let d = Utc::now().with_timezone(&tz()).date_naive().and_hms_opt(0, 0, 0).unwrap();
    let start = tz().from_local_datetime(&d).single().map(|x| x.with_timezone(&Utc)).unwrap_or_else(Utc::now);
    (start, start + chrono::Duration::days(1))
}

fn push_order(qb: &mut QueryBuilder<'_, Postgres>, f: &CandFilter) {
    let (col, flip) = match f.sort.as_str() {
        "name" => ("c.full_name", false),
        "age" => ("c.birth_date", true),
        "title" => ("c.job_title", false),
        "city" => ("c.city", false),
        "salary" => ("c.salary_expectation", false),
        "source" => ("c.source", false),
        "status" => ("s.sort", false),
        "created" => ("c.created_at", false),
        "contact" => ("last_contact", false),
        "task" => ("next_task", false),
        _ => ("c.updated_at", false),
    };
    let asc = (f.dir == "asc") ^ flip;
    qb.push(format!(" ORDER BY {col} {} NULLS LAST, c.id DESC", if asc { "ASC" } else { "DESC" }));
}

const LIST_SELECT: &str = "SELECT c.id, c.full_name, c.birth_date, c.email, c.phone, c.telegram, c.city, c.job_title, c.company, \
    c.experience, c.salary_expectation, c.currency, c.source, c.rating, c.tags, c.viewed, c.created_at, c.updated_at, \
    c.status_id, s.name AS status_name, s.color AS status_color, s.grp AS status_grp, u.name AS owner_name, \
    (SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting')) AS last_contact, \
    (SELECT min(t.due_at) FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done) AS next_task, \
    EXISTS (SELECT 1 FROM activities a WHERE a.candidate_id = c.id AND a.source = 'import' AND a.body LIKE 'Из выгрузки: звонили%') AS called_before, \
    (SELECT v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1) AS vacancy_title, \
    (SELECT ap.id FROM applications ap WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1) AS app_id, c.med, \
    (SELECT min(i.scheduled_at) FROM interviews i WHERE i.candidate_id = c.id AND i.status IN ('planned','confirmed','rescheduled') AND i.scheduled_at >= now()) AS next_interview";

#[derive(Serialize, FromRow)]
pub struct CandidateRow {
    id: i64,
    full_name: String,
    birth_date: Option<NaiveDate>,
    email: Option<String>,
    phone: Option<String>,
    telegram: Option<String>,
    city: Option<String>,
    job_title: Option<String>,
    company: Option<String>,
    experience: Option<String>,
    salary_expectation: Option<i32>,
    currency: String,
    source: Option<String>,
    rating: i32,
    tags: Vec<String>,
    viewed: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    status_id: Option<i64>,
    status_name: Option<String>,
    status_color: Option<String>,
    status_grp: Option<String>,
    owner_name: Option<String>,
    last_contact: Option<DateTime<Utc>>,
    next_task: Option<DateTime<Utc>>,
    called_before: bool,
    vacancy_title: Option<String>,
    app_id: Option<i64>,
    med: serde_json::Value,
    next_interview: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct BoardCol {
    id: Option<i64>,
    name: String,
    color: String,
    grp: String,
    total: i64,
    cards: Vec<CandidateRow>,
}

#[derive(Serialize, FromRow)]
struct SavedView {
    id: i64,
    name: String,
    qs: String,
    shared: bool,
    user_id: i64,
}

const BOARD_PER_COL: i64 = 40;

fn ru_label(pairs: &[(&str, &str)], key: &str) -> String {
    pairs.iter().find(|(k, _)| *k == key).map(|(_, l)| l.to_string()).unwrap_or_else(|| key.to_string())
}

const IV_FILTERS: &[(&str, &str)] = &[
    ("upcoming", "Есть будущее собеседование"),
    ("today", "Собеседование сегодня"),
    ("unconfirmed", "Не подтвердили (ближайшие 3 дня)"),
    ("no_show", "Не приходили"),
    ("done", "Собеседование проведено"),
    ("none", "Собеседований не было"),
];
const TASK_FILTERS: &[(&str, &str)] = &[("overdue", "Просрочены напоминания"), ("today", "Напоминания на сегодня"), ("none", "Нет следующего шага")];
const HAS_FILTERS: &[(&str, &str)] = &[("phone", "С телефоном"), ("email", "С email"), ("telegram", "С Telegram"), ("nophone", "Без телефона")];
const CONSENT_FILTERS: &[(&str, &str)] = &[("none", "Согласия нет"), ("requested", "Согласие запрошено"), ("given", "Согласие получено")];
const GRP_FILTERS: &[(&str, &str)] = &[("work", "В работе"), ("final", "Финальные"), ("reserve", "Резерв"), ("reject", "Отказ")];

#[derive(Serialize, sqlx::FromRow)]
pub struct VacLite {
    pub id: i64,
    pub title: String,
    pub city: Option<String>,
}

pub async fn open_vacancies(db: &PgPool) -> anyhow::Result<Vec<VacLite>> {
    Ok(sqlx::query_as("SELECT id, title, city FROM vacancies WHERE status <> 'archived' ORDER BY created_at DESC")
        .fetch_all(db)
        .await?)
}

async fn distinct(db: &PgPool, sql: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(db).await?)
}

#[derive(Serialize, FromRow)]
struct Tab {
    name: String,
    color: String,
    grp: String,
    n: i64,
}

pub async fn list(State(s): State<S>, user: User, headers: HeaderMap, Query(mut f): Query<CandFilter>) -> Res<Html<String>> {
    f.me = user.id;
    let htmx = is_htmx(&headers);
    let page = f.page.unwrap_or(1).max(1);

    let mut cq = QueryBuilder::<Postgres>::new("SELECT count(*)");
    cq.push(FROM_CANDS);
    push_filters(&mut cq, &f);
    let total: i64 = cq.build_query_scalar().fetch_one(&s.db).await?;

    let mut qb = QueryBuilder::<Postgres>::new(LIST_SELECT);
    qb.push(FROM_CANDS);
    push_filters(&mut qb, &f);
    push_order(&mut qb, &f);
    qb.push(" LIMIT ").push_bind(PER_PAGE).push(" OFFSET ").push_bind((page - 1) * PER_PAGE);
    let rows: Vec<CandidateRow> = qb.build_query_as().fetch_all(&s.db).await?;
    let pages = ((total + PER_PAGE - 1) / PER_PAGE).max(1);

    let mut sorts = std::collections::BTreeMap::new();
    for key in ["name", "age", "title", "city", "salary", "source", "status", "contact", "task", "created"] {
        let next = if f.sort == key && f.dir == "asc" { "desc" } else { "asc" };
        sorts.insert(key, format!("/candidates?{}", f.qs_with(&[("sort", key), ("dir", next), ("page", "")])));
    }
    let qs_base = f.qs_with(&[("page", "")]);
    let export_url = format!("/candidates/export.csv?{}", f.qs_with(&[("page", "")]));
    let statuses = load_statuses(&s.db).await?;
    let dfunnel = funnel::default_funnel(&s.db).await?;
    let vacancies = open_vacancies(&s.db).await?;
    let reasons = load_reasons(&s.db).await?;
    let owners = load_users(&s.db).await?;
    let board = f.mode == "board";

    // чипы активных фильтров: клик убирает фильтр
    let mut chips: Vec<serde_json::Value> = Vec::new();
    {
        const TOOLBAR: &[&str] = &["q", "vacancy", "spec", "has", "view"];
        let mut add = |label: String, keys: &[&str]| {
            let over: Vec<(&str, &str)> = keys.iter().map(|k| (*k, "")).chain([("page", "")]).collect();
            let panel = !keys.iter().any(|k| TOOLBAR.contains(k));
            chips.push(serde_json::json!({ "label": label, "href": format!("/candidates?{}", f.qs_with(&over)), "keys": keys.join(","), "panel": panel }));
        };
        if !f.q.trim().is_empty() { add(format!("Поиск: {}", f.q.trim()), &["q"]); }
        if let Some(v) = f.vacancy { add(format!("Вакансия: {}", vacancies.iter().find(|x| x.id == v).map(|x| x.title.clone()).unwrap_or_default()), &["vacancy"]); }
        if !f.source.is_empty() { add(format!("Источник: {}", f.source), &["source"]); }
        if !f.city.is_empty() { add(format!("Город: {}", f.city), &["city"]); }
        if !f.exp.is_empty() { add(format!("Стаж: {}", ru_label(EXPERIENCES, &f.exp)), &["exp"]); }
        if !f.tag.is_empty() { add(format!("#{}", f.tag), &["tag"]); }
        if let Some(o) = f.owner { add(format!("Ведёт: {}", owners.iter().find(|u| u.id == o).map(|u| u.name.clone()).unwrap_or_default()), &["owner"]); }
        if !f.grp.is_empty() { add(format!("Группа: {}", ru_label(GRP_FILTERS, &f.grp)), &["grp"]); }
        if let Some(r) = f.rating.filter(|r| *r > 0) { add(format!("Оценка ≥ {r}★"), &["rating"]); }
        if f.sal_from.is_some() || f.sal_to.is_some() {
            add(format!("Ожидания: {}–{} ₽", f.sal_from.map(|x| x.to_string()).unwrap_or_default(), f.sal_to.map(|x| x.to_string()).unwrap_or_default()), &["sal_from", "sal_to"]);
        }
        if f.age_from.is_some() || f.age_to.is_some() {
            add(format!("Возраст: {}–{}", f.age_from.map(|x| x.to_string()).unwrap_or_default(), f.age_to.map(|x| x.to_string()).unwrap_or_default()), &["age_from", "age_to"]);
        }
        if !f.from.is_empty() || !f.to.is_empty() { add(format!("Добавлены: {} — {}", f.from, f.to), &["from", "to"]); }
        if let Some(n) = f.silent { add(if n <= 0 { "Контактов не было".to_string() } else { format!("Молчит {n}+ дн.") }, &["silent"]); }
        if !f.iv.is_empty() { add(ru_label(IV_FILTERS, &f.iv), &["iv"]); }
        if !f.task.is_empty() { add(ru_label(TASK_FILTERS, &f.task), &["task"]); }
        if !f.consent.is_empty() { add(ru_label(CONSENT_FILTERS, &f.consent), &["consent"]); }
        if !f.spec.is_empty() { add(format!("Специальность: {}", f.spec), &["spec"]); }
        if f.exp_min.is_some() || f.exp_max.is_some() {
            add(format!("Стаж врача: {}–{} лет", f.exp_min.map(|x| x.to_string()).unwrap_or_default(), f.exp_max.map(|x| x.to_string()).unwrap_or_default()), &["exp_min", "exp_max"]);
        }
        if !f.mcat.is_empty() { add(format!("Категория: {}", if f.mcat == "Высш" { "Высшая категория" } else { f.mcat.as_str() }), &["mcat"]); }
        if !f.sched.is_empty() { add(ru_label(&[("any", "График указан"), ("offered", "Предложил график"), ("agreed", "Согласен на график")], &f.sched), &["sched"]); }
        if !f.has.is_empty() { add(ru_label(HAS_FILTERS, &f.has), &["has"]); }
        if f.archived == "1" { add("Архив".to_string(), &["archived"]); }
        if !f.view.is_empty() { add(ru_label(&[("mine", "Мои"), ("stale", "Без движения"), ("overdue", "Просрочены напоминания"), ("nocontact", "Ещё не связывались")], &f.view), &["view"]); }
    }
    let list_href = format!("/candidates?{}", f.qs_with(&[("mode", ""), ("page", "")]));
    let board_href = format!("/candidates?{}", f.qs_with(&[("mode", "board"), ("page", ""), ("st", "")]));
    let current_qs = f.qs_with(&[("page", "")]);
    let views: Vec<SavedView> = sqlx::query_as("SELECT id, name, qs, shared, user_id FROM saved_views WHERE user_id = $1 OR shared ORDER BY name")
        .bind(user.id)
        .fetch_all(&s.db)
        .await?;
    let funnels = crate::routes::load_funnels(&s.db).await?;
    let scenarios_active: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM scenarios WHERE active ORDER BY id").fetch_all(&s.db).await?;
    let board_funnel = f.funnel.unwrap_or(dfunnel);
    let funnel_links: Vec<serde_json::Value> = funnels
        .iter()
        .map(|fu| serde_json::json!({ "id": fu.id, "name": fu.name, "href": format!("/candidates?{}", f.qs_with(&[("mode", "board"), ("funnel", &fu.id.to_string()), ("st", ""), ("page", "")])) }))
        .collect();

    // канбан: колонки = статусы воронки, карточки = соискатели (по последнему отклику), до 40 в колонке
    let columns: Vec<BoardCol> = if board {
        let mut bf = f.clone();
        bf.st = String::new();
        let mut qb = QueryBuilder::<Postgres>::new(format!("SELECT * FROM ({LIST_SELECT}, row_number() OVER (PARTITION BY c.status_id ORDER BY c.updated_at DESC, c.id DESC) AS rn"));
        qb.push(FROM_CANDS);
        push_filters(&mut qb, &bf);
        qb.push(" AND (c.status_id IS NULL OR s.funnel_id = ").push_bind(board_funnel).push(")) t WHERE rn <= ").push_bind(BOARD_PER_COL);
        qb.push(" ORDER BY updated_at DESC");
        let cards: Vec<CandidateRow> = qb.build_query_as().fetch_all(&s.db).await?;
        let mut cq = QueryBuilder::<Postgres>::new("SELECT c.status_id, count(*)");
        cq.push(FROM_CANDS);
        push_filters(&mut cq, &bf);
        cq.push(" AND (c.status_id IS NULL OR s.funnel_id = ").push_bind(board_funnel).push(") GROUP BY c.status_id");
        let counts: Vec<(Option<i64>, i64)> = cq.build_query_as().fetch_all(&s.db).await?;
        let total_of = |id: Option<i64>| counts.iter().find(|(k, _)| *k == id).map(|(_, n)| *n).unwrap_or(0);
        let mut cols = vec![BoardCol { id: None, name: "Без этапа".into(), color: "slate".into(), grp: "work".into(), total: total_of(None), cards: Vec::new() }];
        for st in statuses.iter().filter(|x| x.funnel_id == board_funnel) {
            cols.push(BoardCol { id: Some(st.id), name: st.name.clone(), color: st.color.clone(), grp: st.grp.clone(), total: total_of(Some(st.id)), cards: Vec::new() });
        }
        for c in cards {
            if let Some(col) = cols.iter_mut().find(|x| x.id == c.status_id) {
                col.cards.push(c);
            }
        }
        cols
    } else {
        Vec::new()
    };

    // вкладки-этапы со счётчиками — с учётом остальных фильтров (кроме самого этапа)
    let mut tf = f.clone();
    tf.st = String::new();
    let mut nq = QueryBuilder::<Postgres>::new("SELECT count(*), count(*) FILTER (WHERE c.status_id IS NULL AND NOT c.viewed), count(*) FILTER (WHERE c.status_id IS NULL)");
    nq.push(FROM_CANDS);
    push_filters(&mut nq, &tf);
    let (n_all, n_new, n_none): (i64, i64, i64) = nq.build_query_as().fetch_one(&s.db).await?;
    let mut tq = QueryBuilder::<Postgres>::new("SELECT s.name, min(s.color) AS color, min(s.grp) AS grp, count(c.id) AS n");
    tq.push(FROM_CANDS);
    push_filters(&mut tq, &tf);
    tq.push(" AND c.status_id IS NOT NULL GROUP BY s.name ORDER BY min(s.sort), s.name");
    let tabs: Vec<Tab> = tq.build_query_as().fetch_all(&s.db).await?;
    let tab_href = |st: &str| format!("/candidates?{}", f.qs_with(&[("st", st), ("page", "")]));
    let tab_links: HashMap<String, String> =
        tabs.iter().map(|t| (t.name.clone(), tab_href(&t.name))).collect();
    let (href_all, href_new, href_none) = (tab_href(""), tab_href("_new"), tab_href("_none"));

    let board_total: i64 = columns.iter().map(|c| c.total).sum();
    let ctx = context! {
        user, nav => "candidates", rows, total, page, pages, f, sorts, qs_base, export_url, htmx,
        statuses, dfunnel, vacancies, reasons, tabs, tab_links, n_all, n_new, n_none,
        href_all, href_new, href_none, board, columns, board_total, board_funnel, per_col => BOARD_PER_COL, chips, funnel_links, scenarios_active,
        current_qs => f.qs_with(&[("page", "")]), list_base => f.qs_with(&[("mode", ""), ("st", ""), ("page", "")]),
    };
    if htmx {
        return render(&s, if board { "candidates/_board.html" } else { "candidates/_table.html" }, ctx);
    }
    let sources = distinct(&s.db, "SELECT DISTINCT source FROM candidates WHERE source IS NOT NULL AND source <> '' ORDER BY 1").await?;
    let cities = distinct(&s.db, "SELECT DISTINCT city FROM candidates WHERE city IS NOT NULL AND city <> '' ORDER BY 1").await?;
    let tags = distinct(&s.db, "SELECT t FROM (SELECT DISTINCT unnest(tags) AS t FROM candidates) x ORDER BY t").await?;
    let specs = distinct(&s.db, "SELECT sp FROM (SELECT DISTINCT jsonb_array_elements_text(med->'specialties') AS sp FROM candidates WHERE med ? 'specialties') x ORDER BY sp").await?;
    render(
        &s,
        "candidates/list.html",
        context! {
            user, nav => "candidates", rows, total, page, pages, f, sorts, qs_base, export_url, htmx,
            statuses, dfunnel, vacancies, reasons, tabs, tab_links, n_all, n_new, n_none,
            href_all, href_new, href_none, sources, cities, tags, specs, owners, board, columns, board_total, board_funnel,
            per_col => BOARD_PER_COL, chips, funnel_links, scenarios_active, list_base => f.qs_with(&[("mode", ""), ("st", ""), ("page", "")]), list_href, board_href, current_qs, views, funnels,
            iv_filters => IV_FILTERS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect::<Vec<_>>(),
            task_filters => TASK_FILTERS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect::<Vec<_>>(),
            has_filters => HAS_FILTERS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect::<Vec<_>>(),
            consent_filters => CONSENT_FILTERS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect::<Vec<_>>(),
            grp_filters => GRP_FILTERS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect::<Vec<_>>(),
        },
    )
}

// ───────────────────────── экспорт ─────────────────────────

pub async fn export_data(s: &S, f: &CandFilter) -> anyhow::Result<(Vec<&'static str>, Vec<Vec<String>>)> {
    let mut qb = QueryBuilder::<Postgres>::new(LIST_SELECT);
    qb.push(FROM_CANDS);
    push_filters(&mut qb, f);
    push_order(&mut qb, f);
    qb.push(" LIMIT 100000");
    let rows: Vec<CandidateRow> = qb.build_query_as().fetch_all(&s.db).await?;

    let tzo = tz();
    let fmt = |d: Option<DateTime<Utc>>| d.map(|d| d.with_timezone(&tzo).format("%d.%m.%Y %H:%M").to_string()).unwrap_or_default();
    let head = vec![
        "ФИО", "Дата рождения", "Email", "Телефон", "Telegram", "Город", "Должность", "Прошлое место", "Стаж",
        "Зарплата", "Источник", "Статус", "Вакансия", "Теги", "Ответственный", "Последний контакт", "Создан",
        "Специальности", "Стаж (лет)", "Категория", "График", "Занятость",
    ];
    let mut data = Vec::with_capacity(rows.len());
    for r in &rows {
        let exp = crate::view::EXPERIENCES
            .iter()
            .find(|(k, _)| Some(*k) == r.experience.as_deref())
            .map(|(_, l)| l.to_string())
            .unwrap_or_default();
        data.push(vec![
            r.full_name.clone(),
            r.birth_date.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
            r.email.clone().unwrap_or_default(),
            r.phone.clone().unwrap_or_default(),
            r.telegram.clone().unwrap_or_default(),
            r.city.clone().unwrap_or_default(),
            r.job_title.clone().unwrap_or_default(),
            r.company.clone().unwrap_or_default(),
            exp,
            r.salary_expectation.map(|x| x.to_string()).unwrap_or_default(),
            r.source.clone().unwrap_or_default(),
            r.status_name.clone().unwrap_or_else(|| "Новый".into()),
            r.vacancy_title.clone().unwrap_or_default(),
            r.tags.join(", "),
            r.owner_name.clone().unwrap_or_default(),
            fmt(r.last_contact),
            fmt(Some(r.created_at)),
            r.med.get("specialties").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
            r.med.get("exp_years").and_then(|v| v.as_i64()).map(|x| x.to_string()).unwrap_or_default(),
            r.med.get("category").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            r.med.get("schedule").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            r.med.get("employment").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        ]);
    }
    Ok((head, data))
}

pub async fn export(State(s): State<S>, user: User, Query(mut f): Query<CandFilter>) -> Res<Response> {
    f.me = user.id;
    if user.read_only() {
        return Err(crate::error::AppError::forbidden());
    }
    let (head, data) = export_data(&s, &f).await?;
    crate::audit::by(&s.db, &user, "export", "candidates", None, &format!("Экспорт в CSV: {} строк", data.len())).await;
    let mut w = csv::WriterBuilder::new().delimiter(b';').from_writer(Vec::new());
    w.write_record(&head)?;
    for row in &data {
        w.write_record(row.iter().map(|c| crate::util::csv_safe(c)))?;
    }
    let mut body = vec![0xEF, 0xBB, 0xBF];
    body.extend(w.into_inner().map_err(|e| anyhow::anyhow!("csv: {e}"))?);
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"candidates.csv\"")),
        ],
        body,
    )
        .into_response())
}

// ───────────────────────── создание / правка ─────────────────────────

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CandForm {
    pub full_name: String,
    pub birth_date: String,
    pub email: String,
    pub phone: String,
    pub telegram: String,
    pub city: String,
    pub job_title: String,
    pub company: String,
    pub experience: String,
    #[serde(deserialize_with = "opt_i32")]
    pub salary_expectation: Option<i32>,
    pub source: String,
    pub link: String,
    pub summary: String,
    pub tags: String,
    #[serde(deserialize_with = "opt_i32")]
    pub rating: Option<i32>,
    #[serde(deserialize_with = "opt_i64")]
    pub owner_id: Option<i64>,
}

#[derive(Debug, Default, Clone)]
pub struct NewCand {
    pub full_name: String,
    pub birth_date: Option<NaiveDate>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub telegram: Option<String>,
    pub city: Option<String>,
    pub job_title: Option<String>,
    pub company: Option<String>,
    pub experience: Option<String>,
    pub salary: Option<i32>,
    pub source: Option<String>,
    pub link: Option<String>,
    pub summary: Option<String>,
    pub tags: Vec<String>,
    pub rating: i32,
    pub owner_id: Option<i64>,
}

impl From<&CandForm> for NewCand {
    fn from(f: &CandForm) -> Self {
        NewCand {
            full_name: f.full_name.trim().to_string(),
            birth_date: NaiveDate::parse_from_str(f.birth_date.trim(), "%Y-%m-%d").ok(),
            email: nonempty(&f.email),
            phone: nonempty(&f.phone),
            telegram: nonempty(&f.telegram),
            city: nonempty(&f.city),
            job_title: nonempty(&f.job_title),
            company: nonempty(&f.company),
            experience: nonempty(&f.experience).filter(|e| EXPERIENCES.iter().any(|(k, _)| k == e)),
            salary: f.salary_expectation,
            source: nonempty(&f.source),
            link: nonempty(&f.link),
            summary: nonempty(&f.summary),
            tags: normalize_tags(&f.tags),
            rating: f.rating.unwrap_or(0).clamp(0, 5),
            owner_id: f.owner_id,
        }
    }
}

impl NewCand {
    pub fn search_text(&self) -> String {
        let phone_key = self.phone.as_deref().and_then(phone_key).unwrap_or_default();
        [
            Some(self.full_name.as_str()),
            self.email.as_deref(),
            self.phone.as_deref(),
            Some(phone_key.as_str()),
            self.telegram.as_deref(),
            self.city.as_deref(),
            self.job_title.as_deref(),
            self.company.as_deref(),
            self.summary.as_deref(),
        ]
        .into_iter()
        .flatten()
        .chain(self.tags.iter().map(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
    }
    pub fn email_norm(&self) -> Option<String> {
        self.email.as_ref().map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty())
    }
    pub fn phone_norm(&self) -> Option<String> {
        self.phone.as_deref().and_then(phone_key)
    }
}

pub async fn insert(db: &PgPool, c: &NewCand) -> anyhow::Result<i64> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO candidates (full_name, birth_date, email, phone, telegram, city, job_title, company, experience, \
         salary_expectation, source, link, summary, tags, rating, owner_id, search, email_norm, phone_norm) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19) RETURNING id",
    )
    .bind(&c.full_name)
    .bind(c.birth_date)
    .bind(&c.email)
    .bind(&c.phone)
    .bind(&c.telegram)
    .bind(&c.city)
    .bind(&c.job_title)
    .bind(&c.company)
    .bind(&c.experience)
    .bind(c.salary)
    .bind(&c.source)
    .bind(&c.link)
    .bind(&c.summary)
    .bind(&c.tags)
    .bind(c.rating)
    .bind(c.owner_id)
    .bind(c.search_text())
    .bind(c.email_norm())
    .bind(c.phone_norm())
    .fetch_one(db)
    .await?;
    Ok(id)
}

pub async fn update_row(db: &PgPool, id: i64, c: &NewCand) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE candidates SET full_name=$2, birth_date=$3, email=$4, phone=$5, telegram=$6, city=$7, job_title=$8, \
         company=$9, experience=$10, salary_expectation=$11, source=$12, link=$13, summary=$14, tags=$15, rating=$16, \
         owner_id=$17, search=$18 || ' ' || lower(COALESCE((SELECT string_agg(x, ' ') FROM jsonb_array_elements_text(med->'specialties') x), '')), email_norm=$19, phone_norm=$20, updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(&c.full_name)
    .bind(c.birth_date)
    .bind(&c.email)
    .bind(&c.phone)
    .bind(&c.telegram)
    .bind(&c.city)
    .bind(&c.job_title)
    .bind(&c.company)
    .bind(&c.experience)
    .bind(c.salary)
    .bind(&c.source)
    .bind(&c.link)
    .bind(&c.summary)
    .bind(&c.tags)
    .bind(c.rating)
    .bind(c.owner_id)
    .bind(c.search_text())
    .bind(c.email_norm())
    .bind(c.phone_norm())
    .execute(db)
    .await?;
    Ok(())
}

pub async fn find_duplicate(db: &PgPool, c: &NewCand, exclude: Option<i64>) -> anyhow::Result<Option<(i64, String)>> {
    let (e, p) = (c.email_norm(), c.phone_norm());
    if e.is_none() && p.is_none() {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT id, full_name FROM candidates WHERE ($3::bigint IS NULL OR id <> $3) \
         AND (($1::text IS NOT NULL AND email_norm = $1) OR ($2::text IS NOT NULL AND phone_norm = $2)) LIMIT 1",
    )
    .bind(e)
    .bind(p)
    .bind(exclude)
    .fetch_optional(db)
    .await?)
}

struct FormCtx<'a> {
    title: &'a str,
    action: String,
    cid: Option<i64>,
}

async fn render_form(s: &S, user: User, ctx: FormCtx<'_>, c: CandForm, error: Option<String>, dup: Option<i64>) -> Res<Html<String>> {
    let users = load_users(&s.db).await?;
    let mut sources = vec!["hh.ru".to_string(), "Avito".into(), "Telegram".into(), "Рекомендация".into(), "Сайт".into(), "LinkedIn".into()];
    for x in distinct(&s.db, "SELECT DISTINCT source FROM candidates WHERE source IS NOT NULL AND source <> '' ORDER BY 1").await? {
        if !sources.contains(&x) {
            sources.push(x);
        }
    }
    render(
        s,
        "candidates/form.html",
        context! { user, nav => "candidates", title => ctx.title, action => ctx.action, cid => ctx.cid, c, error, dup, users, sources },
    )
}

pub async fn new_form(State(s): State<S>, user: User) -> Res<Html<String>> {
    let c = CandForm { owner_id: Some(user.id), ..Default::default() };
    render_form(&s, user, FormCtx { title: "Новый соискатель", action: "/candidates".into(), cid: None }, c, None, None).await
}

pub async fn create(State(s): State<S>, user: User, Form(f): Form<CandForm>) -> Res<Response> {
    let mut nc = NewCand::from(&f);
    let ctx = || FormCtx { title: "Новый соискатель", action: "/candidates".into(), cid: None };
    if nc.full_name.is_empty() {
        return Ok(render_form(&s, user, ctx(), f, Some("Укажите ФИО".into()), None).await?.into_response());
    }
    if nc.owner_id.is_none() {
        nc.owner_id = Some(user.id);
    }
    if let Some((id, name)) = find_duplicate(&s.db, &nc, None).await? {
        let msg = format!("Такой соискатель уже есть в базе: {name}");
        return Ok(render_form(&s, user, ctx(), f, Some(msg), Some(id)).await?.into_response());
    }
    let id = insert(&s.db, &nc).await?;
    sqlx::query("UPDATE candidates SET viewed = TRUE WHERE id = $1").bind(id).execute(&s.db).await?;
    funnel::log_activity(&s.db, id, None, user.id, "system", "Соискатель добавлен в базу").await?;
    crate::audit::by(&s.db, &user, "candidate_create", "candidate", Some(id), &format!("Создан соискатель «{}»", nc.full_name)).await;
    crate::events::candidate_created(&s.db, id);
    Ok(Redirect::to(&format!("/candidates/{id}")).into_response())
}

#[derive(FromRow, Serialize)]
struct CandidateFull {
    id: i64,
    full_name: String,
    birth_date: Option<NaiveDate>,
    email: Option<String>,
    phone: Option<String>,
    telegram: Option<String>,
    city: Option<String>,
    job_title: Option<String>,
    company: Option<String>,
    experience: Option<String>,
    salary_expectation: Option<i32>,
    currency: String,
    source: Option<String>,
    link: Option<String>,
    summary: Option<String>,
    tags: Vec<String>,
    rating: i32,
    owner_id: Option<i64>,
    owner_name: Option<String>,
    status_id: Option<i64>,
    status_name: Option<String>,
    status_color: Option<String>,
    status_grp: Option<String>,
    consent: String,
    consent_at: Option<DateTime<Utc>>,
    custom: Json<HashMap<String, String>>,
    archived: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    med: serde_json::Value,
}

async fn load_candidate(db: &PgPool, id: i64) -> Res<CandidateFull> {
    sqlx::query_as(
        "SELECT c.id, c.full_name, c.birth_date, c.email, c.phone, c.telegram, c.city, c.job_title, c.company, c.experience, \
         c.salary_expectation, c.currency, c.source, c.link, c.summary, c.tags, c.rating, c.owner_id, u.name AS owner_name, \
         c.status_id, s.name AS status_name, s.color AS status_color, s.grp AS status_grp, c.consent, c.consent_at, c.custom, \
         c.archived, c.created_at, c.updated_at, c.med \
         FROM candidates c LEFT JOIN users u ON u.id = c.owner_id LEFT JOIN statuses s ON s.id = c.status_id WHERE c.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(AppError::not_found)
}

pub async fn edit_form(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    let c = load_candidate(&s.db, id).await?;
    let form = CandForm {
        full_name: c.full_name,
        birth_date: c.birth_date.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
        email: c.email.unwrap_or_default(),
        phone: c.phone.unwrap_or_default(),
        telegram: c.telegram.unwrap_or_default(),
        city: c.city.unwrap_or_default(),
        job_title: c.job_title.unwrap_or_default(),
        company: c.company.unwrap_or_default(),
        experience: c.experience.unwrap_or_default(),
        salary_expectation: c.salary_expectation,
        source: c.source.unwrap_or_default(),
        link: c.link.unwrap_or_default(),
        summary: c.summary.unwrap_or_default(),
        tags: c.tags.join(", "),
        rating: Some(c.rating),
        owner_id: c.owner_id,
    };
    render_form(&s, user, FormCtx { title: "Редактирование", action: format!("/candidates/{id}"), cid: Some(id) }, form, None, None).await
}

pub async fn update(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<CandForm>) -> Res<Response> {
    let nc = NewCand::from(&f);
    let ctx = || FormCtx { title: "Редактирование", action: format!("/candidates/{id}"), cid: Some(id) };
    if nc.full_name.is_empty() {
        return Ok(render_form(&s, user, ctx(), f, Some("Укажите ФИО".into()), None).await?.into_response());
    }
    if let Some((did, name)) = find_duplicate(&s.db, &nc, Some(id)).await? {
        let msg = format!("Контакты совпадают с другим соискателем: {name}");
        return Ok(render_form(&s, user, ctx(), f, Some(msg), Some(did)).await?.into_response());
    }
    update_row(&s.db, id, &nc).await?;
    crate::events::candidate_updated(&s.db, id);
    Ok(Redirect::to(&format!("/candidates/{id}")).into_response())
}

pub async fn toggle_archive(State(s): State<S>, _user: User, Path(id): Path<i64>) -> Res<Response> {
    sqlx::query("UPDATE candidates SET archived = NOT archived, updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(Redirect::to(&format!("/candidates/{id}")).into_response())
}

// ───────────────────────── карточка ─────────────────────────

#[derive(Serialize, FromRow)]
pub struct ActivityRow {
    id: i64,
    kind: String,
    body: String,
    occurred_at: DateTime<Utc>,
    user_name: Option<String>,
}

#[derive(Serialize, FromRow)]
struct AppRow {
    id: i64,
    vacancy_id: i64,
    vacancy_title: String,
    vacancy_city: Option<String>,
    funnel_id: i64,
    status_id: Option<i64>,
    status_name: Option<String>,
    status_color: Option<String>,
    status_grp: Option<String>,
    reason: Option<String>,
    reject_comment: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
struct InterviewRow {
    id: i64,
    scheduled_at: DateTime<Utc>,
    duration_min: i32,
    kind: String,
    location: Option<String>,
    status: String,
    comment: Option<String>,
    vacancy_id: Option<i64>,
    vacancy_title: Option<String>,
    interviewer_name: Option<String>,
    reason: Option<String>,
    initiator: Option<String>,
    outcome: Option<String>,
    result_comment: Option<String>,
    confirmed_at: Option<DateTime<Utc>>,
    confirmed_via: Option<String>,
    reschedule_count: i32,
    log: serde_json::Value,
}

#[derive(Serialize, FromRow)]
struct OfferRow {
    id: i64,
    position: String,
    salary: Option<i32>,
    start_date: Option<NaiveDate>,
    status: String,
    comment: Option<String>,
    vacancy_title: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
struct FileRow {
    id: i64,
    name: String,
    size: i64,
    created_at: DateTime<Utc>,
    uploader: Option<String>,
}

#[derive(Serialize, FromRow)]
pub struct FieldDef {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub options: Vec<String>,
}

pub async fn load_timeline(db: &PgPool, id: i64) -> anyhow::Result<Vec<ActivityRow>> {
    Ok(sqlx::query_as(
        "SELECT a.id, a.kind, a.body, a.occurred_at, u.name AS user_name FROM activities a \
         LEFT JOIN users u ON u.id = a.user_id WHERE a.candidate_id = $1 ORDER BY a.occurred_at DESC, a.id DESC",
    )
    .bind(id)
    .fetch_all(db)
    .await?)
}

pub async fn load_tasks(db: &PgPool, id: i64) -> anyhow::Result<Vec<TaskRow>> {
    let sql = format!("{TASK_SELECT} WHERE t.candidate_id = $1 ORDER BY t.done, t.due_at NULLS LAST, t.id");
    Ok(sqlx::query_as(&sql).bind(id).fetch_all(db).await?)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ShowQ {
    tab: String,
}

pub async fn show(State(s): State<S>, user: User, Path(id): Path<i64>, Query(q): Query<ShowQ>) -> Res<Html<String>> {
    let db = &s.db;
    let c = load_candidate(db, id).await?;
    sqlx::query("UPDATE candidates SET viewed = TRUE WHERE id = $1 AND NOT viewed").bind(id).execute(db).await?;
    let timeline = load_timeline(db, id).await?;
    let notes: Vec<&ActivityRow> = timeline.iter().filter(|a| a.kind != "stage" && a.kind != "system").collect();
    let tasks = load_tasks(db, id).await?;
    let apps: Vec<AppRow> = sqlx::query_as(
        "SELECT ap.id, ap.vacancy_id, v.title AS vacancy_title, v.city AS vacancy_city, v.funnel_id, ap.status_id, \
         s.name AS status_name, s.color AS status_color, s.grp AS status_grp, r.name AS reason, ap.reject_comment, ap.created_at \
         FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id LEFT JOIN statuses s ON s.id = ap.status_id \
         LEFT JOIN reject_reasons r ON r.id = ap.reject_reason_id WHERE ap.candidate_id = $1 ORDER BY ap.moved_at DESC",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let interviews: Vec<InterviewRow> = sqlx::query_as(
        &format!("SELECT i.id, i.scheduled_at, i.duration_min, i.kind, i.location, i.status, i.comment, i.vacancy_id, v.title AS vacancy_title, \
         u.name AS interviewer_name, {}, rr.name AS reason FROM interviews i LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         LEFT JOIN users u ON u.id = i.interviewer_id LEFT JOIN reject_reasons rr ON rr.id = i.reason_id \
         WHERE i.candidate_id = $1 ORDER BY i.scheduled_at DESC", crate::transition::IV_EXTRA),
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let offers: Vec<OfferRow> = sqlx::query_as(
        "SELECT o.id, o.position, o.salary, o.start_date, o.status, o.comment, v.title AS vacancy_title, o.created_at \
         FROM offers o LEFT JOIN vacancies v ON v.id = o.vacancy_id WHERE o.candidate_id = $1 ORDER BY o.created_at DESC",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let files: Vec<FileRow> = sqlx::query_as(
        "SELECT f.id, f.name, f.size, f.created_at, u.name AS uploader FROM files f \
         LEFT JOIN users u ON u.id = f.uploaded_by WHERE f.candidate_id = $1 ORDER BY f.created_at DESC",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let fields: Vec<FieldDef> = sqlx::query_as("SELECT id, name, kind, options FROM custom_fields ORDER BY sort, id")
        .fetch_all(db)
        .await?;
    let statuses = load_statuses(db).await?;
    let dfunnel = funnel::default_funnel(db).await?;
    let cand_funnel = apps.first().map(|a| a.funnel_id).unwrap_or(dfunnel);
    let free: Vec<VacLite> = sqlx::query_as(
        "SELECT v.id, v.title, v.city FROM vacancies v WHERE v.status <> 'archived' AND NOT EXISTS \
         (SELECT 1 FROM applications ap WHERE ap.vacancy_id = v.id AND ap.candidate_id = $1) ORDER BY v.created_at DESC",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let reasons = load_reasons(db).await?;
    let users = load_users(db).await?;
    let vacancies = open_vacancies(db).await?;
    let templates = crate::routes::tools::load_templates(db).await?;
    let scorecards: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t ORDER BY t.created_at DESC), '[]'::jsonb) FROM (\
           SELECT sc.id, sc.recommendation, sc.criteria, sc.comment, sc.created_at, sc.user_id, u.name AS user_name, v.title AS vacancy_title, \
             (SELECT round(avg(value::numeric), 1)::float8 FROM jsonb_each_text(sc.criteria)) AS avg \
           FROM scorecards sc LEFT JOIN users u ON u.id = sc.user_id LEFT JOIN vacancies v ON v.id = sc.vacancy_id WHERE sc.candidate_id = $1) t",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let rx_msgs: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t ORDER BY t.sent_at), '[]'::jsonb) FROM (SELECT m.direction, m.body, m.kind, m.sent_at, m.is_deleted, ch.channel FROM rx_messages m JOIN rx_chats ch ON ch.id = m.chat_id \
         WHERE m.candidate_id = $1 ORDER BY m.sent_at DESC LIMIT 60) t",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let rx_calls: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t ORDER BY t.started_at DESC), '[]'::jsonb) FROM (SELECT rc.id, rc.direction, rc.outcome, rc.started_at, rc.duration_sec, rc.booked, rc.category, rc.score, \
           COALESCE((SELECT u.name FROM rx_operators o JOIN users u ON u.id = o.user_id WHERE o.id = rc.operator_id), (SELECT o.name FROM rx_operators o WHERE o.id = rc.operator_id)) AS operator \
         FROM rx_calls rc WHERE rc.candidate_id = $1 ORDER BY rc.started_at DESC LIMIT 30) t",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let rx_dialog: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE((SELECT to_jsonb(d) FROM (SELECT intent, conclusion, next_action, deal_probability, operator_score, needs_attention, operator_name FROM rx_dialogs WHERE candidate_id = $1 ORDER BY started_at DESC NULLS LAST LIMIT 1) d), 'null'::jsonb)",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let rx_chat: Option<String> = sqlx::query_scalar("SELECT id FROM rx_chats WHERE candidate_id = $1 ORDER BY last_message_at DESC NULLS LAST LIMIT 1").bind(id).fetch_optional(db).await?;
    let runs: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t ORDER BY t.started_at DESC), '[]'::jsonb) FROM (SELECT r.id, s.name, r.status, r.stop_reason, r.started_at, (SELECT count(*) FROM tasks k WHERE k.run_id = r.id AND NOT k.done) AS open_steps \
         FROM scenario_runs r JOIN scenarios s ON s.id = r.scenario_id WHERE r.candidate_id = $1 ORDER BY r.started_at DESC LIMIT 5) t",
    )
    .bind(id)
    .fetch_one(db)
    .await?;
    let scenarios_active: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM scenarios WHERE active ORDER BY id").fetch_all(db).await?;
    let rx_count = rx_msgs.as_array().map(|a| a.len()).unwrap_or(0) + rx_calls.as_array().map(|a| a.len()).unwrap_or(0);
    let tab = if ["interviews", "notes", "history", "fields", "files", "offers", "scores", "comms"].contains(&q.tab.as_str()) {
        q.tab
    } else {
        "interviews".to_string()
    };
    render(
        &s,
        "candidates/show.html",
        context! {
            user, nav => "candidates", c, timeline, notes, tasks, apps, interviews, offers, files, fields, statuses,
            cand_funnel, free, reasons, users, vacancies, tab, templates, scorecards, rx_msgs, rx_calls, rx_dialog, rx_chat, runs, scenarios_active, rx_count,
        },
    )
}

// ───────────────────────── статус ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct StatusForm {
    #[serde(deserialize_with = "opt_i64")]
    status_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    application_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    reason_id: Option<i64>,
    comment: String,
}

pub async fn set_status(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<StatusForm>) -> Res<StatusCode> {
    funnel::apply_status(&s.db, user.id, id, f.application_id, f.status_id, f.reason_id, nonempty(&f.comment)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ───────────────────────── история и напоминания ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ActForm {
    kind: String,
    body: String,
    occurred_at: String,
    next_title: String,
    next_due: String,
}

pub async fn add_activity(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<ActForm>) -> Res<Redirect> {
    let kind = match f.kind.as_str() {
        k @ ("call" | "chat" | "email" | "meeting" | "note") => k,
        _ => "note",
    };
    let body = f.body.trim();
    if !body.is_empty() || kind != "note" {
        let at = parse_local(&f.occurred_at).unwrap_or_else(Utc::now);
        crate::ops::add_activity(&s.db, id, Some(user.id), kind, body, Some(at), None, None).await?;
    }
    if let Some(title) = nonempty(&f.next_title) {
        sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by) VALUES ($1,$2,$3,$4,$3)")
            .bind(title)
            .bind(parse_local(&f.next_due))
            .bind(user.id)
            .bind(id)
            .execute(&s.db)
            .await?;
    }
    Ok(Redirect::to(&format!("/candidates/{id}?tab=notes")))
}

pub async fn delete_activity(State(s): State<S>, _user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    sqlx::query("DELETE FROM activities WHERE id = $1 AND kind NOT IN ('stage','system')")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(Html(String::new()))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TaskForm {
    title: String,
    due: String,
    kind: String,
}

pub async fn add_task(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<TaskForm>) -> Res<Html<String>> {
    if let Some(title) = nonempty(&f.title) {
        sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by, kind) VALUES ($1,$2,$3,$4,$3,$5)")
            .bind(title)
            .bind(parse_local(&f.due))
            .bind(user.id)
            .bind(id)
            .bind(["call", "message", "visit"].into_iter().find(|k| *k == f.kind).unwrap_or("task"))
            .execute(&s.db)
            .await?;
    }
    let tasks = load_tasks(&s.db, id).await?;
    render(&s, "candidates/_tasks.html", context! { c => context! { id }, tasks })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AddAppForm {
    #[serde(deserialize_with = "opt_i64")]
    vacancy_id: Option<i64>,
}

pub async fn add_application(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<AddAppForm>) -> Res<Redirect> {
    if let Some(v) = f.vacancy_id {
        funnel::add_to_vacancy(&s.db, user.id, id, v, None).await?;
    }
    Ok(Redirect::to(&format!("/candidates/{id}")))
}

// ───────────────────────── массовые действия ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct BulkForm {
    ids: Vec<i64>,
    action: String,
    #[serde(deserialize_with = "opt_i64")]
    vacancy_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    status_id: Option<i64>,
    tag: String,
}

pub async fn bulk(State(s): State<S>, user: User, headers: HeaderMap, MultiForm(f): MultiForm<BulkForm>) -> Res<Redirect> {
    if !f.ids.is_empty() {
        crate::audit::by(&s.db, &user, "bulk", "candidates", None, &format!("Массовое действие «{}» над {} соискателями", f.action, f.ids.len())).await;
        match f.action.as_str() {
            "vacancy" => {
                if let Some(v) = f.vacancy_id {
                    for id in &f.ids {
                        funnel::add_to_vacancy(&s.db, user.id, *id, v, None).await?;
                    }
                }
            }
            "status" => {
                if let Some(st) = f.status_id {
                    for id in &f.ids {
                        funnel::apply_status(&s.db, user.id, *id, None, Some(st), None, None).await?;
                    }
                }
            }
            "tag" => {
                for t in normalize_tags(&f.tag) {
                    sqlx::query(
                        "UPDATE candidates SET tags = array_append(tags, $1), search = search || ' ' || $1, \
                         updated_at = now() WHERE id = ANY($2) AND NOT ($1 = ANY(tags))",
                    )
                    .bind(t)
                    .bind(&f.ids)
                    .execute(&s.db)
                    .await?;
                }
            }
            "owner" => {
                sqlx::query("UPDATE candidates SET owner_id = $1, updated_at = now() WHERE id = ANY($2)")
                    .bind(user.id)
                    .bind(&f.ids)
                    .execute(&s.db)
                    .await?;
            }
            "archive" | "unarchive" => {
                sqlx::query("UPDATE candidates SET archived = $1, updated_at = now() WHERE id = ANY($2)")
                    .bind(f.action == "archive")
                    .bind(&f.ids)
                    .execute(&s.db)
                    .await?;
            }
            _ => {}
        }
    }
    Ok(back(&headers, "/candidates"))
}


// ───────────────────────── сохранённые виды ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ViewForm {
    name: String,
    qs: String,
    shared: String,
}

pub async fn create_view(State(s): State<S>, user: User, Form(f): Form<ViewForm>) -> Res<Redirect> {
    let qs = f.qs.trim().trim_start_matches('?').to_string();
    if let Some(name) = nonempty(&f.name) {
        sqlx::query("INSERT INTO saved_views (user_id, name, qs, shared) VALUES ($1,$2,$3,$4)")
            .bind(user.id)
            .bind(name)
            .bind(&qs)
            .bind(f.shared == "1" && user.is_admin())
            .execute(&s.db)
            .await?;
    }
    Ok(Redirect::to(&format!("/candidates?{qs}")))
}

pub async fn delete_view(State(s): State<S>, user: User, headers: HeaderMap, Path(id): Path<i64>) -> Res<Redirect> {
    sqlx::query("DELETE FROM saved_views WHERE id = $1 AND (user_id = $2 OR $3)").bind(id).bind(user.id).bind(user.is_admin()).execute(&s.db).await?;
    Ok(back(&headers, "/candidates"))
}


// ───────────────────────── медицинский профиль ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MedForm {
    specialties: String,
    #[serde(deserialize_with = "opt_i32")]
    exp_years: Option<i32>,
    category: String,
    #[serde(deserialize_with = "opt_i32")]
    reviews: Option<i32>,
    profile_url: String,
    schedule: String,
    schedule_status: String,
    employment: String,
}

pub async fn save_med(State(s): State<S>, user: User, headers: HeaderMap, Path(id): Path<i64>, Form(f): Form<MedForm>) -> Res<Redirect> {
    let specs: Vec<String> = f.specialties.split([',', ';', '\n']).map(|x| x.trim()).filter(|x| !x.is_empty()).fold(Vec::new(), |mut acc, x| {
        let x = x[..x.chars().next().map(|c| c.len_utf8()).unwrap_or(0)].to_uppercase() + &x[x.chars().next().map(|c| c.len_utf8()).unwrap_or(0)..];
        if !acc.iter().any(|a: &String| a.to_lowercase() == x.to_lowercase()) {
            acc.push(x);
        }
        acc
    });
    let mut med = serde_json::Map::new();
    if !specs.is_empty() {
        med.insert("specialties".into(), serde_json::json!(specs));
    }
    if let Some(y) = f.exp_years.filter(|y| (0..=70).contains(y)) {
        med.insert("exp_years".into(), serde_json::json!(y));
    }
    for (k, v) in [("category", &f.category), ("profile_url", &f.profile_url), ("schedule", &f.schedule), ("employment", &f.employment)] {
        if let Some(t) = nonempty(v) {
            med.insert(k.into(), serde_json::json!(t));
        }
    }
    if let Some(r) = f.reviews.filter(|r| *r >= 0) {
        med.insert("reviews".into(), serde_json::json!(r));
    }
    if ["offered", "agreed"].contains(&f.schedule_status.as_str()) && med.contains_key("schedule") {
        med.insert("schedule_status".into(), serde_json::json!(f.schedule_status));
    }
    // дополнительные телефоны не редактируются в форме — сохраняем прежние
    sqlx::query("UPDATE candidates SET med = $2 || COALESCE(jsonb_build_object('extra_phones', med->'extra_phones') - CASE WHEN med ? 'extra_phones' THEN '' ELSE 'extra_phones' END, '{}'::jsonb), \
                 search = (SELECT regexp_replace(search, '\\s*\\|med:.*$', '') FROM candidates WHERE id = $1) || ' |med: ' || lower($3), updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(serde_json::Value::Object(med))
        .bind(specs.join(" "))
        .execute(&s.db)
        .await?;
    funnel::log_activity(&s.db, id, None, user.id, "system", "Обновлён медицинский профиль").await?;
    Ok(back(&headers, &format!("/candidates/{id}")))
}
