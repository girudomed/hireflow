use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use chrono::{DateTime, NaiveDate, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::{back, load_funnels, load_reasons, load_users, render, Status};
use crate::util::*;
use crate::S;

// ───────────────────────── список ─────────────────────────

#[derive(Serialize, FromRow)]
struct VacancyRow {
    id: i64,
    title: String,
    company: Option<String>,
    city: Option<String>,
    address: Option<String>,
    status: String,
    salary_from: Option<i32>,
    salary_to: Option<i32>,
    currency: String,
    plan_hires: i32,
    deadline: Option<NaiveDate>,
    created_at: DateTime<Utc>,
    owner_name: Option<String>,
    funnel_name: String,
    total: i64,
    in_work: i64,
    hired: i64,
    days: i32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct VacQuery {
    st: String,
    sort: String,
    dir: String,
}

pub async fn list(State(s): State<S>, user: User, Query(q): Query<VacQuery>) -> Res<Html<String>> {
    let st = match q.st.as_str() {
        "active" | "paused" | "archived" => q.st.as_str(),
        _ => "",
    };
    let col = match q.sort.as_str() {
        "title" => "v.title",
        "status" => "v.status",
        "owner" => "u.name",
        "salary" => "v.salary_from",
        "city" => "v.city",
        "total" => "total",
        "hired" => "hired",
        "deadline" => "v.deadline",
        "days" => "days",
        _ => "v.created_at",
    };
    let dir = if q.dir == "asc" { "ASC" } else { "DESC" };
    let sql = format!(
        "SELECT v.id, v.title, v.company, v.city, v.address, v.status, v.salary_from, v.salary_to, v.currency, v.plan_hires, \
         v.deadline, v.created_at, u.name AS owner_name, f.name AS funnel_name, \
         (SELECT count(*) FROM applications ap WHERE ap.vacancy_id = v.id) AS total, \
         (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.grp = 'work') AS in_work, \
         (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.is_hired) AS hired, \
         (COALESCE(v.archived_at, now())::date - v.created_at::date) AS days \
         FROM vacancies v LEFT JOIN users u ON u.id = v.owner_id JOIN funnels f ON f.id = v.funnel_id \
         WHERE ($1 = '' OR v.status = $1) ORDER BY {col} {dir} NULLS LAST, v.id DESC"
    );
    let rows: Vec<VacancyRow> = sqlx::query_as(&sql).bind(st).fetch_all(&s.db).await?;
    let counts: Vec<(String, i64)> = sqlx::query_as("SELECT status, count(*) FROM vacancies GROUP BY status").fetch_all(&s.db).await?;
    let cnt: HashMap<String, i64> = counts.into_iter().collect();
    let n = |k: &str| cnt.get(k).copied().unwrap_or(0);
    let (n_active, n_paused, n_archived) = (n("active"), n("paused"), n("archived"));
    let n_all = n_active + n_paused + n_archived;

    let mut sorts = std::collections::BTreeMap::new();
    for key in ["title", "status", "owner", "salary", "city", "created", "total", "hired", "deadline", "days"] {
        let next = if q.sort == key && q.dir == "asc" { "desc" } else { "asc" };
        sorts.insert(key, format!("/vacancies?st={st}&sort={key}&dir={next}"));
    }
    render(
        &s,
        "vacancies/list.html",
        context! { user, nav => "vacancies", rows, st, sort => q.sort, dir => q.dir, sorts, n_all, n_active, n_paused, n_archived },
    )
}

// ───────────────────────── создание / правка ─────────────────────────

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VacForm {
    title: String,
    company: String,
    department: String,
    city: String,
    address: String,
    employment: String,
    #[serde(deserialize_with = "opt_i32")]
    salary_from: Option<i32>,
    #[serde(deserialize_with = "opt_i32")]
    salary_to: Option<i32>,
    description: String,
    status: String,
    #[serde(deserialize_with = "opt_i64")]
    owner_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    funnel_id: Option<i64>,
    #[serde(deserialize_with = "opt_i32")]
    plan_hires: Option<i32>,
    deadline: String,
}

fn status_ok(s: &str) -> &str {
    match s {
        "active" | "paused" | "archived" => s,
        _ => "active",
    }
}

async fn render_form(s: &S, user: User, title: &str, action: String, v: VacForm, error: Option<String>) -> Res<Html<String>> {
    let users = load_users(&s.db).await?;
    let funnels = load_funnels(&s.db).await?;
    render(s, "vacancies/form.html", context! { user, nav => "vacancies", title, action, v, error, users, funnels })
}

pub async fn new_form(State(s): State<S>, user: User) -> Res<Html<String>> {
    let dfunnel = funnel::default_funnel(&s.db).await?;
    let v = VacForm { status: "active".into(), owner_id: Some(user.id), funnel_id: Some(dfunnel), plan_hires: Some(1), ..Default::default() };
    render_form(&s, user, "Новая вакансия", "/vacancies".into(), v, None).await
}

pub async fn create(State(s): State<S>, user: User, Form(f): Form<VacForm>) -> Res<Response> {
    if f.title.trim().is_empty() {
        return Ok(render_form(&s, user, "Новая вакансия", "/vacancies".into(), f, Some("Укажите название".into())).await?.into_response());
    }
    let funnel_id = match f.funnel_id {
        Some(x) => x,
        None => funnel::default_funnel(&s.db).await?,
    };
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO vacancies (title, company, department, city, address, employment, salary_from, salary_to, description, \
         status, owner_id, funnel_id, plan_hires, deadline, archived_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14, CASE WHEN $10 = 'archived' THEN now() END) RETURNING id",
    )
    .bind(f.title.trim())
    .bind(nonempty(&f.company))
    .bind(nonempty(&f.department))
    .bind(nonempty(&f.city))
    .bind(nonempty(&f.address))
    .bind(nonempty(&f.employment))
    .bind(f.salary_from)
    .bind(f.salary_to)
    .bind(nonempty(&f.description))
    .bind(status_ok(&f.status))
    .bind(f.owner_id.or(Some(user.id)))
    .bind(funnel_id)
    .bind(f.plan_hires.unwrap_or(1).max(1))
    .bind(NaiveDate::parse_from_str(f.deadline.trim(), "%Y-%m-%d").ok())
    .fetch_one(&s.db)
    .await?;
    Ok(Redirect::to(&format!("/vacancies/{id}")).into_response())
}

#[derive(FromRow)]
struct VacRaw {
    title: String,
    company: Option<String>,
    department: Option<String>,
    city: Option<String>,
    address: Option<String>,
    employment: Option<String>,
    salary_from: Option<i32>,
    salary_to: Option<i32>,
    description: Option<String>,
    status: String,
    owner_id: Option<i64>,
    funnel_id: i64,
    plan_hires: i32,
    deadline: Option<NaiveDate>,
}

pub async fn edit_form(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    let r: VacRaw = sqlx::query_as(
        "SELECT title, company, department, city, address, employment, salary_from, salary_to, description, status, owner_id, \
         funnel_id, plan_hires, deadline FROM vacancies WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(AppError::not_found)?;
    let v = VacForm {
        title: r.title,
        company: r.company.unwrap_or_default(),
        department: r.department.unwrap_or_default(),
        city: r.city.unwrap_or_default(),
        address: r.address.unwrap_or_default(),
        employment: r.employment.unwrap_or_default(),
        salary_from: r.salary_from,
        salary_to: r.salary_to,
        description: r.description.unwrap_or_default(),
        status: r.status,
        owner_id: r.owner_id,
        funnel_id: Some(r.funnel_id),
        plan_hires: Some(r.plan_hires),
        deadline: r.deadline.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
    };
    render_form(&s, user, "Редактирование вакансии", format!("/vacancies/{id}"), v, None).await
}

pub async fn update(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<VacForm>) -> Res<Response> {
    if f.title.trim().is_empty() {
        return Ok(render_form(&s, user, "Редактирование вакансии", format!("/vacancies/{id}"), f, Some("Укажите название".into())).await?.into_response());
    }
    sqlx::query(
        "UPDATE vacancies SET title=$2, company=$3, department=$4, city=$5, address=$6, employment=$7, salary_from=$8, salary_to=$9, \
         description=$10, owner_id=$11, funnel_id=COALESCE($12, funnel_id), plan_hires=$13, deadline=$14 WHERE id=$1",
    )
    .bind(id)
    .bind(f.title.trim())
    .bind(nonempty(&f.company))
    .bind(nonempty(&f.department))
    .bind(nonempty(&f.city))
    .bind(nonempty(&f.address))
    .bind(nonempty(&f.employment))
    .bind(f.salary_from)
    .bind(f.salary_to)
    .bind(nonempty(&f.description))
    .bind(f.owner_id)
    .bind(f.funnel_id)
    .bind(f.plan_hires.unwrap_or(1).max(1))
    .bind(NaiveDate::parse_from_str(f.deadline.trim(), "%Y-%m-%d").ok())
    .execute(&s.db)
    .await?;
    set_vacancy_status(&s, id, status_ok(&f.status)).await?;
    Ok(Redirect::to(&format!("/vacancies/{id}")).into_response())
}

async fn set_vacancy_status(s: &S, id: i64, status: &str) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE vacancies SET status = $2, archived_at = CASE WHEN $2 = 'archived' THEN COALESCE(archived_at, now()) ELSE NULL END WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .execute(&s.db)
    .await?;
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct VacStatus {
    status: String,
}

pub async fn change_status(State(s): State<S>, _user: User, headers: HeaderMap, Path(id): Path<i64>, Form(f): Form<VacStatus>) -> Res<Redirect> {
    set_vacancy_status(&s, id, status_ok(&f.status)).await?;
    Ok(back(&headers, &format!("/vacancies/{id}")))
}

// ───────────────────────── канбан ─────────────────────────

#[derive(Serialize, FromRow, Clone)]
struct Card {
    id: i64,
    status_id: Option<i64>,
    candidate_id: i64,
    full_name: String,
    job_title: Option<String>,
    city: Option<String>,
    rating: i32,
    tags: Vec<String>,
    moved_at: DateTime<Utc>,
    last_contact: Option<DateTime<Utc>>,
    next_task: Option<DateTime<Utc>>,
    next_interview: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct Column {
    id: i64,
    name: String,
    color: String,
    grp: String,
    cards: Vec<Card>,
}

pub async fn board(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    #[derive(FromRow, Serialize)]
    struct Vac {
        id: i64,
        title: String,
        company: Option<String>,
        city: Option<String>,
        address: Option<String>,
        status: String,
        salary_from: Option<i32>,
        salary_to: Option<i32>,
        currency: String,
        plan_hires: i32,
        deadline: Option<NaiveDate>,
        funnel_id: i64,
        funnel_name: String,
        owner_name: Option<String>,
        description: Option<String>,
        apply_token: Option<String>,
    }
    let vacancy: Vac = sqlx::query_as(
        "SELECT v.id, v.title, v.company, v.city, v.address, v.status, v.salary_from, v.salary_to, v.currency, v.plan_hires, \
         v.deadline, v.funnel_id, f.name AS funnel_name, u.name AS owner_name, v.description, v.apply_token \
         FROM vacancies v JOIN funnels f ON f.id = v.funnel_id LEFT JOIN users u ON u.id = v.owner_id WHERE v.id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(AppError::not_found)?;

    let stages: Vec<Status> = sqlx::query_as(
        "SELECT id, funnel_id, name, grp, sort, color, is_hired, interview_state FROM statuses WHERE funnel_id = $1 ORDER BY sort, id",
    )
    .bind(vacancy.funnel_id)
    .fetch_all(&s.db)
    .await?;
    let cards: Vec<Card> = sqlx::query_as(
        "SELECT ap.id, ap.status_id, c.id AS candidate_id, c.full_name, c.job_title, c.city, c.rating, c.tags, ap.moved_at, \
         (SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting')) AS last_contact, \
         (SELECT min(t.due_at) FROM tasks t WHERE t.candidate_id = c.id AND NOT t.done) AS next_task, \
         (SELECT min(i.scheduled_at) FROM interviews i WHERE i.candidate_id = c.id AND i.scheduled_at > now() AND i.status IN ('planned','confirmed')) AS next_interview \
         FROM applications ap JOIN candidates c ON c.id = ap.candidate_id \
         WHERE ap.vacancy_id = $1 AND NOT c.archived ORDER BY ap.sort, ap.id",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?;
    let total = cards.len();
    let mut by_status: HashMap<Option<i64>, Vec<Card>> = HashMap::new();
    for c in cards {
        by_status.entry(c.status_id).or_default().push(c);
    }
    let mut columns: Vec<Column> = Vec::new();
    if let Some(new_cards) = by_status.remove(&None) {
        columns.push(Column { id: 0, name: "Новые отклики".into(), color: "sky".into(), grp: "new".into(), cards: new_cards });
    }
    for st in stages {
        columns.push(Column { cards: by_status.remove(&Some(st.id)).unwrap_or_default(), id: st.id, name: st.name, color: st.color, grp: st.grp });
    }
    let hired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = $1 AND s.is_hired",
    )
    .bind(id)
    .fetch_one(&s.db)
    .await?;
    let reasons = load_reasons(&s.db).await?;
    render(&s, "vacancies/board.html", context! { user, nav => "vacancies", vacancy, columns, total, hired, reasons })
}

#[derive(Serialize, FromRow)]
struct Found {
    id: i64,
    full_name: String,
    job_title: Option<String>,
    city: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SearchQ {
    q: String,
}

pub async fn search(State(s): State<S>, _user: User, Path(id): Path<i64>, Query(q): Query<SearchQ>) -> Res<Html<String>> {
    let mut sql = String::from(
        "SELECT c.id, c.full_name, c.job_title, c.city FROM candidates c WHERE NOT c.archived \
         AND NOT EXISTS (SELECT 1 FROM applications ap WHERE ap.candidate_id = c.id AND ap.vacancy_id = $1)",
    );
    let words: Vec<String> = q.q.split_whitespace().take(5).map(|w| format!("%{}%", like_escape(&w.to_lowercase()))).collect();
    for i in 0..words.len() {
        sql.push_str(&format!(" AND c.search LIKE ${}", i + 2));
    }
    sql.push_str(" ORDER BY c.updated_at DESC LIMIT 12");
    let mut query = sqlx::query_as::<_, Found>(&sql).bind(id);
    for w in &words {
        query = query.bind(w);
    }
    let found = query.fetch_all(&s.db).await?;
    render(&s, "vacancies/_search.html", context! { found, vid => id })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AddForm {
    #[serde(deserialize_with = "opt_i64")]
    candidate_id: Option<i64>,
}

pub async fn add(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<AddForm>) -> Res<Response> {
    if let Some(cid) = f.candidate_id {
        funnel::add_to_vacancy(&s.db, user.id, cid, id, None).await?;
    }
    Ok(([("HX-Refresh", "true")], "").into_response())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MoveForm {
    /// 0 — колонка «Новые отклики»
    #[serde(deserialize_with = "opt_i64")]
    stage_id: Option<i64>,
    ids: String,
    #[serde(deserialize_with = "opt_i64")]
    moved: Option<i64>,
}

/// Drag&drop: колонка, порядок id в ней и перенесённая карточка.
pub async fn move_cards(State(s): State<S>, user: User, Form(f): Form<MoveForm>) -> Res<StatusCode> {
    let Some(stage) = f.stage_id else { return Ok(StatusCode::BAD_REQUEST) };
    let status_id = if stage == 0 { None } else { Some(stage) };
    if let Some(m) = f.moved {
        let cid: Option<i64> = sqlx::query_scalar("SELECT candidate_id FROM applications WHERE id = $1").bind(m).fetch_optional(&s.db).await?;
        if let Some(cid) = cid {
            funnel::apply_status(&s.db, user.id, cid, Some(m), status_id, None, None).await?;
        }
    }
    let ids: Vec<i64> = f.ids.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    for (i, id) in ids.iter().enumerate() {
        sqlx::query("UPDATE applications SET sort = $2 WHERE id = $1 AND status_id IS NOT DISTINCT FROM $3")
            .bind(id)
            .bind(i as i32)
            .bind(status_id)
            .execute(&s.db)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(State(s): State<S>, user: User, headers: HeaderMap, Path(id): Path<i64>) -> Res<Redirect> {
    let row: Option<(i64, String)> = sqlx::query_as(
        "SELECT ap.candidate_id, v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?;
    let (cid, title) = row.ok_or_else(AppError::not_found)?;
    sqlx::query("DELETE FROM applications WHERE id = $1").bind(id).execute(&s.db).await?;
    funnel::log_activity(&s.db, cid, None, user.id, "system", &format!("Убран из вакансии «{title}»")).await?;
    Ok(back(&headers, &format!("/candidates/{cid}")))
}
