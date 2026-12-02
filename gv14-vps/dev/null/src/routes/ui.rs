//! Служебные эндпоинты оболочки: счётчики, колокольчик, глобальный поиск, PWA.
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::User;
use crate::error::Res;
use crate::routes::render;
use crate::util::{digits, like_escape};
use crate::S;

/// Сколько дней без движения считаем «застрявшим» кандидатом (настраивается STALE_DAYS).
pub fn stale_days() -> i32 {
    std::env::var("STALE_DAYS").ok().and_then(|v| v.parse().ok()).filter(|d| *d > 0).unwrap_or(5)
}

use crate::util::tz;

/// Конец сегодняшнего дня по часовому поясу отображения, в UTC.
pub fn end_of_today() -> DateTime<Utc> {
    use chrono::TimeZone;
    let d = (Utc::now().with_timezone(&tz()).date_naive() + chrono::Duration::days(1)).and_hms_opt(0, 0, 0).unwrap();
    tz().from_local_datetime(&d).single().map(|x| x.with_timezone(&Utc)).unwrap_or_else(Utc::now)
}

pub async fn counters(State(s): State<S>, user: User) -> Res<Json<serde_json::Value>> {
    let new: i64 = sqlx::query_scalar("SELECT count(*) FROM candidates WHERE NOT archived AND status_id IS NULL AND NOT viewed")
        .fetch_one(&s.db)
        .await?;
    let tasks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tasks WHERE NOT done AND assignee_id = $1 AND due_at IS NOT NULL AND due_at < now() + interval '1 day'",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    let ivs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM interviews WHERE scheduled_at BETWEEN now() AND now() + interval '24 hours' AND status IN ('planned','confirmed')",
    )
    .fetch_one(&s.db)
    .await?;
    let queue: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE NOT done AND kind IN ('call','message') AND assignee_id = $1 AND due_at < $2")
        .bind(user.id)
        .bind(end_of_today())
        .fetch_one(&s.db)
        .await?;
    let unanswered: i64 = sqlx::query_scalar("SELECT count(*) FROM rx_chats WHERE unanswered > 0").fetch_one(&s.db).await?;
    Ok(Json(json!({ "new": new, "tasks": tasks, "queue": queue, "unanswered": unanswered, "bell": tasks + ivs + new.min(1) })))
}

#[derive(Serialize, sqlx::FromRow)]
struct BellTask {
    id: i64,
    title: String,
    due_at: Option<DateTime<Utc>>,
    candidate_id: Option<i64>,
    candidate_name: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct BellIv {
    candidate_id: i64,
    full_name: String,
    scheduled_at: DateTime<Utc>,
    vacancy_title: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct BellStale {
    id: i64,
    full_name: String,
    status_name: Option<String>,
    days: i32,
}

pub async fn bell(State(s): State<S>, user: User) -> Res<Html<String>> {
    let tasks: Vec<BellTask> = sqlx::query_as(
        "SELECT t.id, t.title, t.due_at, t.candidate_id, c.full_name AS candidate_name FROM tasks t \
         LEFT JOIN candidates c ON c.id = t.candidate_id \
         WHERE NOT t.done AND t.assignee_id = $1 AND t.due_at IS NOT NULL AND t.due_at < now() + interval '1 day' \
         ORDER BY t.due_at LIMIT 6",
    )
    .bind(user.id)
    .fetch_all(&s.db)
    .await?;
    let ivs: Vec<BellIv> = sqlx::query_as(
        "SELECT i.candidate_id, c.full_name, i.scheduled_at, v.title AS vacancy_title FROM interviews i \
         JOIN candidates c ON c.id = i.candidate_id LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         WHERE i.scheduled_at BETWEEN now() AND now() + interval '24 hours' AND i.status IN ('planned','confirmed') \
         ORDER BY i.scheduled_at LIMIT 5",
    )
    .fetch_all(&s.db)
    .await?;
    let n_new: i64 = sqlx::query_scalar("SELECT count(*) FROM candidates WHERE NOT archived AND status_id IS NULL AND NOT viewed")
        .fetch_one(&s.db)
        .await?;
    let stale: Vec<BellStale> = stale_candidates(&s.db, stale_days(), 5).await?;
    let stale_total = stale_count(&s.db, stale_days()).await?;
    render(
        &s,
        "_bell.html",
        context! { tasks, ivs, n_new, stale, stale_total, stale_days => stale_days(), now => Utc::now().to_rfc3339() },
    )
}

/// Соискатели в рабочих статусах, по которым давно нет движения.
pub async fn stale_candidates(db: &sqlx::PgPool, days: i32, limit: i64) -> anyhow::Result<Vec<BellStale>> {
    Ok(sqlx::query_as(
        "SELECT c.id, c.full_name, s.name AS status_name, (now()::date - GREATEST(c.updated_at, \
           COALESCE((SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id), c.updated_at))::date)::int AS days \
         FROM candidates c JOIN statuses s ON s.id = c.status_id \
         WHERE NOT c.archived AND s.grp = 'work' \
           AND GREATEST(c.updated_at, COALESCE((SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id), c.updated_at)) < now() - make_interval(days => $1) \
         ORDER BY 4 DESC LIMIT $2",
    )
    .bind(days)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

pub async fn stale_count(db: &sqlx::PgPool, days: i32) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM candidates c JOIN statuses s ON s.id = c.status_id WHERE NOT c.archived AND s.grp = 'work' \
         AND GREATEST(c.updated_at, COALESCE((SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id), c.updated_at)) < now() - make_interval(days => $1)",
    )
    .bind(days)
    .fetch_one(db)
    .await?)
}

#[derive(Deserialize)]
pub struct SearchQ {
    #[serde(default)]
    q: String,
}

#[derive(Serialize, sqlx::FromRow)]
struct CandHit {
    id: i64,
    name: String,
    position: Option<String>,
    phone: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct VacHit {
    id: i64,
    title: String,
    city: Option<String>,
}

pub async fn search(State(s): State<S>, _user: User, Query(p): Query<SearchQ>) -> Res<Json<serde_json::Value>> {
    let q = p.q.trim().to_lowercase();
    if q.chars().count() < 2 {
        return Ok(Json(json!({ "candidates": [], "vacancies": [] })));
    }
    let mut sql = String::from("SELECT id, full_name AS name, job_title AS position, phone FROM candidates WHERE NOT archived");
    let words: Vec<String> = q.split_whitespace().take(5).map(|w| format!("%{}%", like_escape(w))).collect();
    for i in 0..words.len() {
        sql.push_str(&format!(" AND search LIKE ${}", i + 1));
    }
    sql.push_str(" ORDER BY updated_at DESC LIMIT 7");
    let mut qb = sqlx::query_as::<_, CandHit>(&sql);
    for w in &words {
        qb = qb.bind(w);
    }
    let mut candidates = qb.fetch_all(&s.db).await?;
    // телефон в любом формате: 8 900…, +7 900…
    let d = digits(&q);
    if d.len() >= 4 && candidates.len() < 7 {
        let more: Vec<CandHit> = sqlx::query_as(
            "SELECT id, full_name AS name, job_title AS position, phone FROM candidates WHERE NOT archived AND phone_norm LIKE $1 ORDER BY updated_at DESC LIMIT 5",
        )
        .bind(format!("%{}%", d.trim_start_matches(['7', '8'])))
        .fetch_all(&s.db)
        .await?;
        for m in more {
            if !candidates.iter().any(|c| c.id == m.id) {
                candidates.push(m);
            }
        }
    }
    // вакансий мало — фильтруем в Rust (lower() в Postgres на кириллице ненадёжен)
    let all: Vec<VacHit> = sqlx::query_as("SELECT id, title, city FROM vacancies WHERE status <> 'archived' ORDER BY created_at DESC LIMIT 300")
        .fetch_all(&s.db)
        .await?;
    let vacancies: Vec<VacHit> = all.into_iter().filter(|v| v.title.to_lowercase().contains(&q)).take(5).collect();
    Ok(Json(json!({ "candidates": candidates, "vacancies": vacancies })))
}

/// Сервис-воркер отдаётся с корня, чтобы управлять всем сайтом.
pub async fn service_worker() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::HeaderName::from_static("service-worker-allowed"), "/"),
        ],
        include_str!("../../static/sw.js"),
    )
        .into_response()
}

#[allow(dead_code)]
pub fn since(d: i64) -> DateTime<Utc> {
    Utc::now() - Duration::days(d)
}
