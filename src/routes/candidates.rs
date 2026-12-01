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

const FROM_CANDS: &str = " FROM candidates c LEFT JOIN statuses s ON s.id = c.status_id LEFT JOIN users u ON u.id = c.owner_id";

fn push_filters(qb: &mut QueryBuilder<'_, Postgres>, f: &CandFilter) {
    qb.push(" WHERE c.archived = ").push_bind(f.archived == "1");
    for w in f.q.split_whitespace() {
        qb.push(" AND c.search LIKE ").push_bind(format!("%{}%", like_escape(&w.to_lowercase())));
    }
    match f.st.as_str() {
        "" => {}
        "_new" => {
            qb.push(" AND c.status_id IS NULL AND NOT c.viewed");
        }
        "_none" => {
            qb.push(" AND c.status_id IS NULL AND c.viewed");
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
            qb.push(" AND s.grp = 'work' AND NOT EXISTS (SELECT 1 FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting'))");
        }
        _ => {}
    }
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
    (SELECT v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1) AS vacancy_title";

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
    vacancy_title: Option<String>,
}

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

    // вкладки-статусы со счётчиками (глобальные, не зависят от других фильтров)
    let (n_all, n_new, n_none): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE status_id IS NULL AND NOT viewed), \
         count(*) FILTER (WHERE status_id IS NULL AND viewed) FROM candidates WHERE NOT archived",
    )
    .fetch_one(&s.db)
    .await?;
    let tabs: Vec<Tab> = sqlx::query_as(
        "SELECT s.name, min(s.color) AS color, min(s.grp) AS grp, count(c.id) AS n FROM candidates c \
         JOIN statuses s ON s.id = c.status_id WHERE NOT c.archived GROUP BY s.name ORDER BY min(s.sort), s.name",
    )
    .fetch_all(&s.db)
    .await?;
    let tab_href = |st: &str| format!("/candidates?{}", f.qs_with(&[("st", st), ("page", "")]));
    let tab_links: HashMap<String, String> =
        tabs.iter().map(|t| (t.name.clone(), tab_href(&t.name))).collect();
    let (href_all, href_new, href_none) = (tab_href(""), tab_href("_new"), tab_href("_none"));

    let ctx = context! {
        user, nav => "candidates", rows, total, page, pages, f, sorts, qs_base, export_url, htmx,
        statuses, dfunnel, vacancies, reasons, tabs, tab_links, n_all, n_new, n_none,
        href_all, href_new, href_none,
    };
    if htmx {
        return render(&s, "candidates/_table.html", ctx);
    }
    let sources = distinct(&s.db, "SELECT DISTINCT source FROM candidates WHERE source IS NOT NULL AND source <> '' ORDER BY 1").await?;
    let cities = distinct(&s.db, "SELECT DISTINCT city FROM candidates WHERE city IS NOT NULL AND city <> '' ORDER BY 1").await?;
    let tags = distinct(&s.db, "SELECT t FROM (SELECT DISTINCT unnest(tags) AS t FROM candidates) x ORDER BY t").await?;
    let owners = load_users(&s.db).await?;
    render(
        &s,
        "candidates/list.html",
        context! {
            user, nav => "candidates", rows, total, page, pages, f, sorts, qs_base, export_url, htmx,
            statuses, dfunnel, vacancies, reasons, tabs, tab_links, n_all, n_new, n_none,
            href_all, href_new, href_none, sources, cities, tags, owners,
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
         owner_id=$17, search=$18, email_norm=$19, phone_norm=$20, updated_at=now() WHERE id=$1",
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
}

async fn load_candidate(db: &PgPool, id: i64) -> Res<CandidateFull> {
    sqlx::query_as(
        "SELECT c.id, c.full_name, c.birth_date, c.email, c.phone, c.telegram, c.city, c.job_title, c.company, c.experience, \
         c.salary_expectation, c.currency, c.source, c.link, c.summary, c.tags, c.rating, c.owner_id, u.name AS owner_name, \
         c.status_id, s.name AS status_name, s.color AS status_color, s.grp AS status_grp, c.consent, c.consent_at, c.custom, \
         c.archived, c.created_at, c.updated_at \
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
struct ActivityRow {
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
    vacancy_title: Option<String>,
    interviewer_name: Option<String>,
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

async fn load_timeline(db: &PgPool, id: i64) -> anyhow::Result<Vec<ActivityRow>> {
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
        "SELECT i.id, i.scheduled_at, i.duration_min, i.kind, i.location, i.status, i.comment, v.title AS vacancy_title, \
         u.name AS interviewer_name FROM interviews i LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         LEFT JOIN users u ON u.id = i.interviewer_id WHERE i.candidate_id = $1 ORDER BY i.scheduled_at DESC",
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
    let tab = if ["interviews", "notes", "history", "fields", "files", "offers", "scores"].contains(&q.tab.as_str()) {
        q.tab
    } else {
        "interviews".to_string()
    };
    render(
        &s,
        "candidates/show.html",
        context! {
            user, nav => "candidates", c, timeline, notes, tasks, apps, interviews, offers, files, fields, statuses,
            cand_funnel, free, reasons, users, vacancies, tab, templates, scorecards,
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
}

pub async fn add_task(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<TaskForm>) -> Res<Html<String>> {
    if let Some(title) = nonempty(&f.title) {
        sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by) VALUES ($1,$2,$3,$4,$3)")
            .bind(title)
            .bind(parse_local(&f.due))
            .bind(user.id)
            .bind(id)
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
