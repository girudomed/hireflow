//! «Картина дня»: что происходит сегодня.
use axum::extract::State;
use axum::response::Html;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use minijinja::context;
use serde::Serialize;

use crate::auth::User;
use crate::error::Res;
use crate::routes::{render, TaskRow, TASK_SELECT};
use crate::util::tz;
use crate::S;

#[derive(Serialize, sqlx::FromRow)]
struct IvToday {
    id: i64,
    candidate_id: i64,
    full_name: String,
    scheduled_at: DateTime<Utc>,
    kind: String,
    status: String,
    vacancy_title: Option<String>,
    location: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct VacProgress {
    id: i64,
    title: String,
    city: Option<String>,
    plan_hires: i32,
    deadline: Option<NaiveDate>,
    total: i64,
    in_work: i64,
    hired: i64,
    days: i32,
}

#[derive(Serialize, sqlx::FromRow)]
struct RecentRow {
    candidate_id: i64,
    candidate_name: String,
    kind: String,
    body: String,
    occurred_at: DateTime<Utc>,
    user_name: Option<String>,
}

pub async fn index(State(s): State<S>, user: User) -> Res<Html<String>> {
    let db = &s.db;
    let today = Utc::now().with_timezone(&tz()).date_naive();
    let start = tz().from_local_datetime(&today.and_hms_opt(0, 0, 0).unwrap()).single().map(|d| d.with_timezone(&Utc)).unwrap_or_else(Utc::now);
    let end = start + Duration::days(1);

    let n_new: i64 = sqlx::query_scalar("SELECT count(*) FROM candidates WHERE NOT archived AND status_id IS NULL AND NOT viewed").fetch_one(db).await?;
    let n_all: i64 = sqlx::query_scalar("SELECT count(*) FROM candidates WHERE NOT archived").fetch_one(db).await?;
    let n_work: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM candidates c JOIN statuses s ON s.id = c.status_id WHERE NOT c.archived AND s.grp = 'work'",
    )
    .fetch_one(db)
    .await?;
    let n_active_vac: i64 = sqlx::query_scalar("SELECT count(*) FROM vacancies WHERE status = 'active'").fetch_one(db).await?;
    let hired_30: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT l.candidate_id) FROM status_log l JOIN statuses s ON s.id = l.to_status_id \
         WHERE s.is_hired AND l.at > now() - interval '30 days'",
    )
    .fetch_one(db)
    .await?;

    let interviews: Vec<IvToday> = sqlx::query_as(
        "SELECT i.id, i.candidate_id, c.full_name, i.scheduled_at, i.kind, i.status, v.title AS vacancy_title, i.location \
         FROM interviews i JOIN candidates c ON c.id = i.candidate_id LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         WHERE i.scheduled_at >= $1 AND i.scheduled_at < $2 AND i.status NOT IN ('cancelled') ORDER BY i.scheduled_at",
    )
    .bind(start)
    .bind(end)
    .fetch_all(db)
    .await?;

    let sql = format!("{TASK_SELECT} WHERE NOT t.done AND t.assignee_id = $1 AND (t.due_at IS NULL OR t.due_at < $2) ORDER BY t.due_at NULLS LAST, t.id LIMIT 8");
    let tasks: Vec<TaskRow> = sqlx::query_as(&sql).bind(user.id).bind(end).fetch_all(db).await?;
    let overdue: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE NOT done AND assignee_id = $1 AND due_at < now()").bind(user.id).fetch_one(db).await?;

    let vacancies: Vec<VacProgress> = sqlx::query_as(
        "SELECT v.id, v.title, v.city, v.plan_hires, v.deadline, \
         (SELECT count(*) FROM applications ap WHERE ap.vacancy_id = v.id) AS total, \
         (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.grp = 'work') AS in_work, \
         (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.is_hired) AS hired, \
         (now()::date - v.created_at::date) AS days \
         FROM vacancies v WHERE v.status = 'active' ORDER BY v.created_at DESC LIMIT 12",
    )
    .fetch_all(db)
    .await?;

    let recent: Vec<RecentRow> = sqlx::query_as(
        "SELECT a.candidate_id, c.full_name AS candidate_name, a.kind, a.body, a.occurred_at, u.name AS user_name \
         FROM activities a JOIN candidates c ON c.id = a.candidate_id LEFT JOIN users u ON u.id = a.user_id \
         WHERE a.kind <> 'system' ORDER BY a.occurred_at DESC, a.id DESC LIMIT 8",
    )
    .fetch_all(db)
    .await?;

    let stale = crate::routes::ui::stale_candidates(db, crate::routes::ui::stale_days(), 6).await?;
    let stale_total = crate::routes::ui::stale_count(db, crate::routes::ui::stale_days()).await?;
    let unconfirmed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM interviews WHERE status = 'planned' AND scheduled_at BETWEEN now() AND now() + interval '48 hours'",
    )
    .fetch_one(db)
    .await?;
    let hired_prev: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT l.candidate_id) FROM status_log l JOIN statuses s ON s.id = l.to_status_id \
         WHERE s.is_hired AND l.at BETWEEN now() - interval '60 days' AND now() - interval '30 days'",
    )
    .fetch_one(db)
    .await?;
    let h = chrono::Timelike::hour(&Utc::now().with_timezone(&tz()));
    let greeting = if h < 5 { "Доброй ночи" } else if h < 12 { "Доброе утро" } else if h < 18 { "Добрый день" } else { "Добрый вечер" };
    let today_str = Utc::now().with_timezone(&tz()).format("%d.%m.%Y").to_string();

    render(
        &s,
        "dashboard.html",
        context! { user, nav => "dashboard", n_new, n_all, n_work, n_active_vac, hired_30, hired_prev, interviews, tasks, overdue, vacancies, recent, stale, stale_total, unconfirmed, greeting, today_str, stale_days => crate::routes::ui::stale_days() },
    )
}
