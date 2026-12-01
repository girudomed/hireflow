//! Аналитика найма: воронка, скорость, источники, вакансии (план/факт), рекрутёры, причины отказов.
use axum::extract::{Query, State};
use axum::response::Html;
use chrono::{Duration, Utc};
use minijinja::context;
use serde::Deserialize;
use serde_json::Value;

use crate::auth::User;
use crate::error::Res;
use crate::routes::render;
use crate::util::opt_i64;
use crate::S;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Q {
    #[serde(deserialize_with = "opt_i64")]
    days: Option<i64>,
}

async fn rows(db: &sqlx::PgPool, sql: &str, binds: &[chrono::DateTime<Utc>]) -> anyhow::Result<Value> {
    let wrapped = format!("SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM ({sql}) t");
    let mut q = sqlx::query_scalar::<_, Value>(&wrapped);
    for b in binds {
        q = q.bind(*b);
    }
    Ok(q.fetch_one(db).await?)
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<Q>) -> Res<Html<String>> {
    let db = &s.db;
    let days = match q.days { Some(7) => 7, Some(90) => 90, Some(365) => 365, _ => 30 };
    let since = Utc::now() - Duration::days(days);
    let prev = since - Duration::days(days);

    // ── ключевые показатели
    let count_new = |from: chrono::DateTime<Utc>, to: chrono::DateTime<Utc>| async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM candidates WHERE created_at >= $1 AND created_at < $2").bind(from).bind(to).fetch_one(db).await
    };
    let count_hired = |from: chrono::DateTime<Utc>, to: chrono::DateTime<Utc>| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(DISTINCT l.candidate_id) FROM status_log l JOIN statuses s ON s.id = l.to_status_id WHERE s.is_hired AND l.at >= $1 AND l.at < $2",
        )
        .bind(from)
        .bind(to)
        .fetch_one(db)
        .await
    };
    let now = Utc::now();
    let new_cur = count_new(since, now).await?;
    let new_prev = count_new(prev, since).await?;
    let hired_cur = count_hired(since, now).await?;
    let hired_prev = count_hired(prev, since).await?;

    let time_to_hire: Option<f64> = sqlx::query_scalar(
        "WITH h AS (SELECT l.candidate_id, min(l.at) AS at FROM status_log l JOIN statuses s ON s.id = l.to_status_id WHERE s.is_hired GROUP BY 1 HAVING min(l.at) >= $1) \
         SELECT avg(extract(epoch FROM (h.at - c.created_at)) / 86400)::float8 FROM h JOIN candidates c ON c.id = h.candidate_id",
    )
    .bind(since)
    .fetch_one(db)
    .await?;
    let first_response: Option<f64> = sqlx::query_scalar(
        "WITH f AS (SELECT l.candidate_id, min(l.at) AS at FROM status_log l WHERE l.user_id IS NOT NULL GROUP BY 1) \
         SELECT avg(extract(epoch FROM (f.at - c.created_at)) / 3600)::float8 FROM f JOIN candidates c ON c.id = f.candidate_id WHERE c.created_at >= $1 AND f.at >= c.created_at",
    )
    .bind(since)
    .fetch_one(db)
    .await?;

    // ── воронка и источники по когорте «созданные за период»: множества считаем один раз
    const COHORT: &str = "WITH coh AS (SELECT id, source FROM candidates WHERE created_at >= $1), \
        worked AS (SELECT DISTINCT l.candidate_id FROM status_log l JOIN statuses s ON s.id = l.to_status_id WHERE s.grp IN ('work','final') AND l.candidate_id IN (SELECT id FROM coh)), \
        hired  AS (SELECT DISTINCT l.candidate_id FROM status_log l JOIN statuses s ON s.id = l.to_status_id WHERE s.is_hired AND l.candidate_id IN (SELECT id FROM coh)), \
        ivs    AS (SELECT DISTINCT i.candidate_id FROM interviews i WHERE i.status <> 'cancelled' AND i.candidate_id IN (SELECT id FROM coh)), \
        offs   AS (SELECT DISTINCT o.candidate_id FROM offers o WHERE o.candidate_id IN (SELECT id FROM coh))";
    let funnel: (i64, i64, i64, i64, i64) = sqlx::query_as(&format!(
        "{COHORT} SELECT (SELECT count(*) FROM coh), (SELECT count(*) FROM worked), (SELECT count(*) FROM ivs), (SELECT count(*) FROM offs), (SELECT count(*) FROM hired)"
    ))
    .bind(since)
    .fetch_one(db)
    .await?;

    // ── источники
    let sources = rows(
        db,
        &format!("{COHORT} SELECT COALESCE(NULLIF(c.source, ''), 'Не указан') AS source, count(*) AS total, \
           count(*) FILTER (WHERE c.id IN (SELECT candidate_id FROM ivs)) AS interviews, \
           count(*) FILTER (WHERE c.id IN (SELECT candidate_id FROM hired)) AS hired \
         FROM coh c GROUP BY 1 ORDER BY 2 DESC LIMIT 10"),
        &[since],
    )
    .await?;

    // ── время в статусах (рабочие статусы основной воронки)
    let stage_time = rows(
        db,
        "WITH ev AS (SELECT l.candidate_id, l.to_status_id AS sid, l.at, lead(l.at) OVER (PARTITION BY l.candidate_id, l.application_id ORDER BY l.at, l.id) AS next_at FROM status_log l) \
         SELECT s.name, s.color, count(*) AS n, round((avg(extract(epoch FROM (COALESCE(ev.next_at, now()) - ev.at)) / 86400))::numeric, 1)::float8 AS days \
         FROM ev JOIN statuses s ON s.id = ev.sid JOIN funnels f ON f.id = s.funnel_id AND f.is_default \
         WHERE s.grp = 'work' AND ev.at >= $1 GROUP BY s.id, s.name, s.color, s.sort ORDER BY s.sort",
        &[since - Duration::days(days)],
    )
    .await?;

    // ── вакансии: план / факт
    let vacancies = rows(
        db,
        "SELECT v.id, v.title, v.city, v.plan_hires, v.deadline, v.status, (now()::date - v.created_at::date) AS days_open, \
           (SELECT count(*) FROM applications ap WHERE ap.vacancy_id = v.id) AS apps, \
           (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.grp = 'work') AS in_work, \
           (SELECT count(*) FROM applications ap JOIN statuses s ON s.id = ap.status_id WHERE ap.vacancy_id = v.id AND s.is_hired) AS hired \
         FROM vacancies v WHERE v.status <> 'archived' ORDER BY (v.status = 'active') DESC, v.created_at DESC LIMIT 15",
        &[],
    )
    .await?;

    // ── рекрутёры
    let recruiters = rows(
        db,
        "SELECT u.id, u.name, \
           (SELECT count(*) FROM status_log l WHERE l.user_id = u.id AND l.at >= $1) AS moves, \
           (SELECT count(*) FROM activities a WHERE a.user_id = u.id AND a.kind NOT IN ('system','stage') AND a.occurred_at >= $1) AS contacts, \
           (SELECT count(DISTINCT l.candidate_id) FROM status_log l JOIN statuses s ON s.id = l.to_status_id JOIN candidates c ON c.id = l.candidate_id WHERE s.is_hired AND l.at >= $1 AND c.owner_id = u.id) AS hires \
         FROM users u WHERE u.active ORDER BY 3 DESC, 2",
        &[since],
    )
    .await?;

    // ── причины отказов
    let rejects = rows(
        db,
        "SELECT COALESCE(r.name, 'Причина не указана') AS reason, count(*) AS n FROM applications ap JOIN statuses s ON s.id = ap.status_id \
         LEFT JOIN reject_reasons r ON r.id = ap.reject_reason_id WHERE s.grp = 'reject' AND ap.moved_at >= $1 GROUP BY 1 ORDER BY 2 DESC LIMIT 8",
        &[since],
    )
    .await?;

    // ── динамика по неделям (12 недель)
    let trend = rows(
        db,
        "SELECT to_char(w, 'DD.MM') AS label, \
           (SELECT count(*) FROM candidates c WHERE c.created_at >= w AND c.created_at < w + interval '1 week') AS new, \
           (SELECT count(DISTINCT l.candidate_id) FROM status_log l JOIN statuses s ON s.id = l.to_status_id WHERE s.is_hired AND l.at >= w AND l.at < w + interval '1 week') AS hired \
         FROM generate_series(date_trunc('week', now()) - interval '11 weeks', date_trunc('week', now()), interval '1 week') w ORDER BY w",
        &[],
    )
    .await?;

    let interviews_done: i64 = sqlx::query_scalar("SELECT count(*) FROM interviews WHERE scheduled_at >= $1 AND scheduled_at < now() AND status = 'done'").bind(since).fetch_one(db).await?;
    let no_show: i64 = sqlx::query_scalar("SELECT count(*) FROM interviews WHERE scheduled_at >= $1 AND scheduled_at < now() AND status = 'no_show'").bind(since).fetch_one(db).await?;
    let stale_n = crate::routes::ui::stale_count(db, crate::routes::ui::stale_days()).await?;

    let maxof = |v: &Value, keys: &[&str]| -> f64 {
        v.as_array().map(|a| a.iter().flat_map(|r| keys.iter().filter_map(|k| r.get(*k).and_then(|x| x.as_f64()))).fold(1.0_f64, f64::max)).unwrap_or(1.0)
    };
    let trend_max = maxof(&trend, &["new", "hired"]);
    let stage_max = maxof(&stage_time, &["days"]).max(0.1);
    let now_date = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    render(
        &s,
        "analytics.html",
        context! {
            user, nav => "analytics", days,
            new_cur, new_prev, hired_cur, hired_prev, time_to_hire, first_response, interviews_done, no_show, stale_n,
            stale_days => crate::routes::ui::stale_days(),
            funnel => vec![funnel.0, funnel.1, funnel.2, funnel.3, funnel.4],
            sources, stage_time, vacancies, recruiters, rejects, trend, trend_max, stage_max, now_date,
        },
    )
}
