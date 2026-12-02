//! Сценарии обработки: настройка (админ), запуск на кандидатах / по фильтру, очередь звонков и результат шага.
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::Form as MultiForm;
use chrono::{DateTime, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Postgres, QueryBuilder};

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::{back, render};
use crate::scenarios::{self, Step};
use crate::util::*;
use crate::S;

// ───────────────────────── настройка ─────────────────────────

#[derive(Serialize, FromRow)]
struct ScnRow {
    id: i64,
    name: String,
    description: Option<String>,
    steps: serde_json::Value,
    skip_weekends: bool,
    stop_on_reply: bool,
    active: bool,
    running: i64,
    done: i64,
    stopped: i64,
}

pub async fn settings_page(State(s): State<S>, user: User, Query(q): Query<EditQ>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let rows: Vec<ScnRow> = sqlx::query_as(
        "SELECT s.id, s.name, s.description, s.steps, s.skip_weekends, s.stop_on_reply, s.active, \
         count(r.id) FILTER (WHERE r.status = 'active') AS running, count(r.id) FILTER (WHERE r.status = 'done') AS done, count(r.id) FILTER (WHERE r.status = 'stopped') AS stopped \
         FROM scenarios s LEFT JOIN scenario_runs r ON r.scenario_id = s.id GROUP BY s.id ORDER BY s.id",
    )
    .fetch_all(&s.db)
    .await?;
    let edit = rows.iter().find(|r| Some(r.id) == q.edit).map(|r| {
        let steps: Vec<Step> = serde_json::from_value(r.steps.clone()).unwrap_or_default();
        context! { id => r.id, name => r.name.clone(), description => r.description.clone(), skip_weekends => r.skip_weekends, stop_on_reply => r.stop_on_reply, text => scenarios::steps_to_text(&steps) }
    });
    render(&s, "settings_scenarios.html", context! { user, nav => "settings", tab => "scenarios", rows, edit, err => q.err })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EditQ {
    #[serde(deserialize_with = "opt_i64")]
    edit: Option<i64>,
    err: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ScnForm {
    name: String,
    description: String,
    steps: String,
    skip_weekends: String,
    stop_on_reply: String,
}

pub async fn save(State(s): State<S>, user: User, id: Option<Path<i64>>, Form(f): Form<ScnForm>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let id = id.map(|p| p.0);
    let back_to = |err: &str| match id {
        Some(i) => format!("/settings/scenarios?edit={i}&err={}", urlenc(err)),
        None => format!("/settings/scenarios?err={}", urlenc(err)),
    };
    let Some(name) = nonempty(&f.name) else { return Ok(Redirect::to(&back_to("Укажите название"))) };
    let steps = match scenarios::parse_steps(&f.steps) {
        Ok(v) => v,
        Err(e) => return Ok(Redirect::to(&back_to(&e))),
    };
    let steps_json = serde_json::to_value(&steps).unwrap_or_default();
    match id {
        Some(i) => {
            sqlx::query("UPDATE scenarios SET name=$2, description=$3, steps=$4, skip_weekends=$5, stop_on_reply=$6 WHERE id=$1")
                .bind(i)
                .bind(name)
                .bind(nonempty(&f.description))
                .bind(steps_json)
                .bind(f.skip_weekends == "1")
                .bind(f.stop_on_reply == "1")
                .execute(&s.db)
                .await?;
        }
        None => {
            sqlx::query("INSERT INTO scenarios (name, description, steps, skip_weekends, stop_on_reply) VALUES ($1,$2,$3,$4,$5)")
                .bind(name)
                .bind(nonempty(&f.description))
                .bind(steps_json)
                .bind(f.skip_weekends == "1")
                .bind(f.stop_on_reply == "1")
                .execute(&s.db)
                .await?;
        }
    }
    Ok(Redirect::to("/settings/scenarios"))
}

fn urlenc(s: &str) -> String {
    serde_urlencoded::to_string([("x", s)]).unwrap_or_default().trim_start_matches("x=").to_string()
}

pub async fn toggle(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("UPDATE scenarios SET active = NOT active WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/scenarios"))
}

pub async fn delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("DELETE FROM scenarios WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/scenarios"))
}

// ───────────────────────── запуск ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EnrollForm {
    #[serde(deserialize_with = "opt_i64")]
    scenario_id: Option<i64>,
    ids: Vec<i64>,
    /// "filter" — все соискатели по текущим фильтрам списка
    mode: String,
    qs: String,
}

const ENROLL_CAP: i64 = 1000;

pub async fn enroll(State(s): State<S>, user: User, headers: HeaderMap, MultiForm(f): MultiForm<EnrollForm>) -> Res<Redirect> {
    let Some(sid) = f.scenario_id else { return Ok(back(&headers, "/candidates")) };
    let ids: Vec<i64> = if f.mode == "filter" {
        let mut flt: crate::routes::candidates::CandFilter = serde_urlencoded::from_str(&f.qs).unwrap_or_default();
        flt.me = user.id;
        flt.st = if flt.mode == "board" { String::new() } else { flt.st };
        let mut qb = QueryBuilder::<Postgres>::new("SELECT c.id");
        qb.push(crate::routes::candidates::FROM_CANDS);
        crate::routes::candidates::push_filters(&mut qb, &flt);
        qb.push(" AND c.archived = FALSE ORDER BY c.id LIMIT ").push_bind(ENROLL_CAP);
        qb.build_query_scalar().fetch_all(&s.db).await?
    } else {
        f.ids
    };
    let mut started = 0;
    for id in ids {
        if scenarios::enroll(&s.db, Some(user.id), sid, id).await?.is_some() {
            started += 1;
        }
    }
    tracing::info!("сценарий {sid}: запущено {started}");
    Ok(Redirect::to(&format!("/calls/queue?started={started}")))
}

pub async fn stop_run(State(s): State<S>, user: User, headers: HeaderMap, Path(run): Path<i64>) -> Res<Redirect> {
    let cid: Option<i64> = sqlx::query_scalar("SELECT candidate_id FROM scenario_runs WHERE id = $1").bind(run).fetch_optional(&s.db).await?;
    if let Some(cid) = cid {
        scenarios::stop_for(&s.db, cid, &format!("остановлено вручную ({})", user.name), true).await;
    }
    Ok(back(&headers, "/calls/queue"))
}

// ───────────────────────── очередь звонков ─────────────────────────

#[derive(Serialize, FromRow)]
struct QueueRow {
    id: i64,
    title: String,
    due_at: Option<DateTime<Utc>>,
    kind: String,
    body: Option<String>,
    candidate_id: i64,
    full_name: String,
    phone: Option<String>,
    vacancy_title: Option<String>,
    scenario_name: Option<String>,
    run_id: Option<i64>,
    attempt: i64,
    attempts_total: i64,
    calls_out: i64,
    msgs_out: i64,
    last_contact: Option<DateTime<Utc>>,
    assignee_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct QueueQ {
    scope: String,
    kind: String,
    started: String,
}

pub async fn queue(State(s): State<S>, user: User, Query(q): Query<QueueQ>) -> Res<Html<String>> {
    let scope = if q.scope == "all" { "all" } else { "mine" };
    let kind = if q.kind == "message" || q.kind == "call" { q.kind.as_str() } else { "" };
    let end = crate::routes::ui::end_of_today();
    let rows: Vec<QueueRow> = sqlx::query_as(
        "SELECT t.id, t.title, t.due_at, t.kind, t.body, t.candidate_id, c.full_name, c.phone, \
           (SELECT v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1) AS vacancy_title, \
           s.name AS scenario_name, t.run_id, \
           (SELECT count(*) FROM tasks x WHERE x.run_id = t.run_id AND x.kind = t.kind AND x.done) + 1 AS attempt, \
           (SELECT count(*) FROM tasks x WHERE x.run_id = t.run_id AND x.kind = t.kind) AS attempts_total, \
           (SELECT count(*) FROM rx_calls rc WHERE rc.candidate_id = c.id AND rc.direction = 'outbound') AS calls_out, \
           (SELECT count(*) FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'outbound') AS msgs_out, \
           (SELECT max(a.occurred_at) FROM activities a WHERE a.candidate_id = c.id AND a.kind IN ('call','chat','email','meeting')) AS last_contact, \
           u.name AS assignee_name \
         FROM tasks t JOIN candidates c ON c.id = t.candidate_id LEFT JOIN scenario_runs r ON r.id = t.run_id LEFT JOIN scenarios s ON s.id = r.scenario_id \
         LEFT JOIN users u ON u.id = t.assignee_id \
         WHERE NOT t.done AND t.kind IN ('call','message') AND t.due_at < $1 AND ($2 OR t.assignee_id = $3) AND ($4 = '' OR t.kind = $4) \
         ORDER BY t.due_at LIMIT 300",
    )
    .bind(end)
    .bind(scope == "all")
    .bind(user.id)
    .bind(kind)
    .fetch_all(&s.db)
    .await?;
    let upcoming: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks t WHERE NOT t.done AND t.kind IN ('call','message') AND t.due_at >= $1 AND ($2 OR t.assignee_id = $3)")
        .bind(end)
        .bind(scope == "all")
        .bind(user.id)
        .fetch_one(&s.db)
        .await?;
    let scenarios_list: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM scenarios WHERE active ORDER BY id").fetch_all(&s.db).await?;
    let reject_status: Option<i64> = sqlx::query_scalar(
        "SELECT s.id FROM statuses s JOIN funnels f ON f.id = s.funnel_id WHERE f.is_default AND s.grp = 'reject' ORDER BY (s.name ILIKE '%отказался%') DESC, s.sort LIMIT 1",
    )
    .fetch_optional(&s.db)
    .await?;
    let now = Utc::now();
    render(&s, "calls_queue.html", context! { user, nav => "queue", rows, scope, kind, upcoming, started => q.started, scenarios_list, reject_status, now => now.to_rfc3339() })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OutcomeForm {
    outcome: String,
    when: String,
    comment: String,
}

fn outcome_label(kind: &str, o: &str) -> Option<&'static str> {
    Some(match (kind, o) {
        ("call", "reached") => "дозвонились",
        ("call", "no_answer") => "не взял трубку",
        ("call", "busy") => "занято",
        ("call", "callback") => "просил перезвонить",
        ("call", "wrong_number") => "неверный номер",
        ("call", "declined") => "отказался от вакансии",
        ("message", "sent") => "отправлено",
        ("message", "replied") => "кандидат ответил",
        ("message", "declined") => "отказался от вакансии",
        ("task", "done") => "выполнено",
        _ => return None,
    })
}

/// Результат шага: закрывает задачу, пишет в историю, ведёт сценарий дальше или останавливает его.
pub async fn outcome(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<OutcomeForm>) -> Res<Response> {
    let db = &s.db;
    let Some((cid, kind, title, run, body)): Option<(Option<i64>, String, String, Option<i64>, Option<String>)> =
        sqlx::query_as("SELECT candidate_id, kind, title, run_id, body FROM tasks WHERE id = $1 AND NOT done").bind(id).fetch_optional(db).await?
    else {
        return Err(AppError::not_found());
    };
    let Some(label) = outcome_label(&kind, &f.outcome) else { return Ok((StatusCode::UNPROCESSABLE_ENTITY, "Неизвестный результат").into_response()) };
    let callback_at = parse_local(&f.when);
    if f.outcome == "callback" && callback_at.is_none() {
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, "Укажите, когда перезвонить").into_response());
    }
    sqlx::query("UPDATE tasks SET done = TRUE, done_at = now(), outcome = $2 WHERE id = $1").bind(id).bind(&f.outcome).execute(db).await?;
    let Some(cid) = cid else { return Ok(StatusCode::NO_CONTENT.into_response()) };
    let attempt: i64 = match run {
        Some(r) => sqlx::query_scalar("SELECT count(*) FROM tasks WHERE run_id = $1 AND kind = $2 AND done").bind(r).bind(&kind).fetch_one(db).await?,
        None => 0,
    };
    let mut text = format!("{}: {label}", if kind == "call" { "Звонок" } else if kind == "message" { "Сообщение" } else { "Шаг" });
    if attempt > 0 {
        text.push_str(&format!(" (попытка {attempt})"));
    }
    if let Some(c) = nonempty(&f.comment) {
        text.push_str(&format!(". {c}"));
    }
    funnel::log_activity(db, cid, None, user.id, if kind == "call" { "call" } else if kind == "message" { "chat" } else { "note" }, &text).await?;
    sqlx::query("UPDATE candidates SET updated_at = now() WHERE id = $1").bind(cid).execute(db).await?;

    match f.outcome.as_str() {
        "callback" => {
            sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by, kind, run_id, body, duration_min) VALUES ($1,$2,$3,$4,$3,$5,$6,$7,10)")
                .bind(format!("Перезвонить: {title}"))
                .bind(callback_at)
                .bind(user.id)
                .bind(cid)
                .bind(&kind)
                .bind(run)
                .bind(body)
                .execute(db)
                .await?;
        }
        "reached" | "replied" => scenarios::stop_for(db, cid, &format!("{label} ({})", user.name), false).await,
        "wrong_number" => {
            scenarios::stop_for(db, cid, "неверный номер", true).await;
            sqlx::query("UPDATE candidates SET tags = array_append(tags, 'неверный номер') WHERE id = $1 AND NOT ('неверный номер' = ANY(tags))").bind(cid).execute(db).await?;
        }
        "declined" => scenarios::stop_for(db, cid, "кандидат отказался", true).await,
        _ => {}
    }
    if let Some(r) = run {
        scenarios::maybe_finish(db, r).await;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
