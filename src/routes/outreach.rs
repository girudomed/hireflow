//! Статистика обзвона и переписки: охват базы, попытки, ответы, скорость реакции, сотрудники, сценарии, срывы собеседований.
//! Источник — Retynex (rx_*) и собственные данные HireFlow (история, задачи, собеседования).
use axum::extract::{Query, State};
use axum::response::{Html, Redirect};
use axum::Form;
use chrono::{DateTime, Duration, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::render;
use crate::util::*;
use crate::S;

#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
pub struct StatQ {
    #[serde(deserialize_with = "opt_i64")]
    days: Option<i64>,
    /// out | in | last — сортировка таблицы «кому писали»
    sort: String,
    /// noreach — только те, до кого не достучались
    only: String,
}

async fn jq(db: &PgPool, sql: &str, since: DateTime<Utc>) -> anyhow::Result<serde_json::Value> {
    Ok(sqlx::query_scalar(&format!("SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM ({sql}) t")).bind(since).bind(tz().local_minus_utc() as f64).fetch_one(db).await?)
}

fn first(v: serde_json::Value) -> serde_json::Value {
    v.as_array().and_then(|a| a.first().cloned()).unwrap_or_default()
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<StatQ>) -> Res<Html<String>> {
    let db = &s.db;
    let days = q.days.filter(|d| [7, 14, 30, 90, 365].contains(d)).unwrap_or(30);
    let since = Utc::now() - Duration::days(days);
    let unit = if days <= 31 { "day" } else { "week" };

    let base = first(jq(db, "SELECT count(*) FILTER (WHERE NOT archived) AS total, count(*) FILTER (WHERE NOT archived AND phone10 IS NOT NULL) AS with_phone FROM candidates", since).await?);
    let calls = first(
        jq(
            db,
            "SELECT count(*) FILTER (WHERE direction = 'outbound') AS out, count(*) FILTER (WHERE direction = 'inbound') AS inb, \
             count(*) FILTER (WHERE direction = 'outbound' AND outcome = 'talked') AS talked, count(*) FILTER (WHERE direction = 'outbound' AND outcome = 'no_answer') AS no_answer, \
             count(*) FILTER (WHERE direction = 'outbound' AND outcome = 'busy') AS busy, \
             COALESCE(avg(duration_sec) FILTER (WHERE outcome = 'talked'), 0)::float8 AS avg_sec, count(*) FILTER (WHERE booked) AS booked \
             FROM rx_calls WHERE started_at >= $1",
            since,
        )
        .await?,
    );
    let msgs = first(jq(db, "SELECT count(*) FILTER (WHERE direction = 'outbound') AS out, count(*) FILTER (WHERE direction = 'inbound') AS inb FROM rx_messages WHERE sent_at >= $1", since).await?);
    let contact = first(
        jq(
            db,
            "SELECT \
             (SELECT count(DISTINCT candidate_id) FROM (SELECT candidate_id FROM rx_calls WHERE direction = 'outbound' AND started_at >= $1 UNION SELECT candidate_id FROM rx_messages WHERE direction = 'outbound' AND sent_at >= $1) x) AS contacted, \
             (SELECT count(DISTINCT candidate_id) FROM (SELECT candidate_id FROM rx_calls WHERE outcome = 'talked' AND started_at >= $1 UNION SELECT candidate_id FROM rx_messages WHERE direction = 'inbound' AND sent_at >= $1) x) AS reached, \
             (SELECT count(DISTINCT candidate_id) FROM (SELECT candidate_id FROM rx_calls WHERE direction = 'outbound' UNION SELECT candidate_id FROM rx_messages WHERE direction = 'outbound') x) AS ever",
            since,
        )
        .await?,
    );
    let resp = first(
        jq(
            db,
            "SELECT COALESCE((percentile_cont(0.5) WITHIN GROUP (ORDER BY d))::float8, 0) AS median_min, count(*) AS n FROM ( \
               SELECT extract(epoch FROM (o.t - i.sent_at)) / 60 AS d FROM rx_messages i \
               CROSS JOIN LATERAL (SELECT min(m.sent_at) AS t FROM rx_messages m WHERE m.chat_id = i.chat_id AND m.direction = 'outbound' AND m.sent_at > i.sent_at) o \
               WHERE i.direction = 'inbound' AND i.sent_at >= $1 AND o.t IS NOT NULL AND o.t - i.sent_at < interval '3 days') x",
            since,
        )
        .await?,
    );
    let unanswered = first(jq(db, "SELECT count(*) AS chats, COALESCE(sum(unanswered), 0) AS msgs FROM rx_chats WHERE unanswered > 0", since).await?);
    let unanswered_list = jq(
        db,
        "SELECT ch.id AS chat_id, c.id AS candidate_id, c.full_name, ch.channel, ch.unanswered, ch.last_message_at FROM rx_chats ch JOIN candidates c ON c.id = ch.candidate_id \
         WHERE ch.unanswered > 0 AND NOT c.archived ORDER BY ch.last_message_at LIMIT 8",
        since,
    )
    .await?;

    let series = jq(
        db,
        &format!(
            "WITH days AS (SELECT generate_series(date_trunc('{unit}', $1::timestamptz + make_interval(secs => $2))::date, date_trunc('{unit}', now() + make_interval(secs => $2))::date, interval '1 {unit}')::date AS d), \
             c AS (SELECT date_trunc('{unit}', started_at + make_interval(secs => $2))::date AS d, count(*) FILTER (WHERE direction = 'outbound') AS c_out, count(*) FILTER (WHERE direction = 'outbound' AND outcome = 'talked') AS c_talked FROM rx_calls WHERE started_at >= $1 GROUP BY 1), \
             m AS (SELECT date_trunc('{unit}', sent_at + make_interval(secs => $2))::date AS d, count(*) FILTER (WHERE direction = 'outbound') AS m_out, count(*) FILTER (WHERE direction = 'inbound') AS m_in FROM rx_messages WHERE sent_at >= $1 GROUP BY 1) \
             SELECT to_char(days.d, 'DD.MM') AS label, COALESCE(c.c_out, 0) AS calls_out, COALESCE(c.c_talked, 0) AS talked, COALESCE(m.m_out, 0) AS msgs_out, COALESCE(m.m_in, 0) AS msgs_in \
             FROM days LEFT JOIN c USING (d) LEFT JOIN m USING (d) ORDER BY days.d"
        ),
        since,
    )
    .await?;

    let attempts = jq(
        db,
        "WITH a AS (SELECT c.id, \
            (SELECT count(*) FROM rx_calls r WHERE r.candidate_id = c.id AND r.direction = 'outbound' AND r.started_at >= $1) + (SELECT count(*) FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'outbound' AND m.sent_at >= $1) AS att, \
            (EXISTS (SELECT 1 FROM rx_calls r WHERE r.candidate_id = c.id AND r.outcome = 'talked' AND r.started_at >= $1) OR EXISTS (SELECT 1 FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'inbound' AND m.sent_at >= $1)) AS reached \
          FROM candidates c WHERE NOT c.archived AND c.phone10 IS NOT NULL) \
         SELECT CASE WHEN att >= 4 THEN 4 ELSE att END AS bucket, count(*) AS n, count(*) FILTER (WHERE reached) AS reached FROM a GROUP BY 1 ORDER BY 1",
        since,
    )
    .await?;

    let having = match q.only.as_str() {
        "noreach" => "WHERE x.calls_out + x.msgs_out >= 3 AND x.talked = 0 AND x.msgs_in = 0",
        _ => "WHERE x.calls_out + x.msgs_out + x.msgs_in + x.talked > 0",
    };
    let order = match q.sort.as_str() {
        "in" => "x.msgs_in DESC, x.calls_out + x.msgs_out DESC",
        "last" => "x.last_contact DESC NULLS LAST",
        _ => "x.calls_out + x.msgs_out DESC, x.last_contact DESC NULLS LAST",
    };
    let per_candidate = jq(
        db,
        &format!(
            "SELECT * FROM (SELECT c.id, c.full_name, c.phone, st.name AS status_name, st.color AS status_color, \
              (SELECT count(*) FROM rx_calls r WHERE r.candidate_id = c.id AND r.direction = 'outbound' AND r.started_at >= $1) AS calls_out, \
              (SELECT count(*) FROM rx_calls r WHERE r.candidate_id = c.id AND r.outcome = 'talked' AND r.started_at >= $1) AS talked, \
              (SELECT count(*) FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'outbound' AND m.sent_at >= $1) AS msgs_out, \
              (SELECT count(*) FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'inbound' AND m.sent_at >= $1) AS msgs_in, \
              GREATEST((SELECT max(r.started_at) FROM rx_calls r WHERE r.candidate_id = c.id), (SELECT max(m.sent_at) FROM rx_messages m WHERE m.candidate_id = c.id)) AS last_contact \
              FROM candidates c LEFT JOIN statuses st ON st.id = c.status_id WHERE NOT c.archived AND c.phone10 IS NOT NULL) x {having} ORDER BY {order} LIMIT 40"
        ),
        since,
    )
    .await?;

    let operators = jq(
        db,
        "SELECT o.id, COALESCE(u.name, o.name) AS name, o.user_id, \
           (SELECT count(*) FROM rx_calls r WHERE r.operator_id = o.id AND r.direction = 'outbound' AND r.started_at >= $1) AS calls_out, \
           (SELECT count(*) FROM rx_calls r WHERE r.operator_id = o.id AND r.outcome = 'talked' AND r.started_at >= $1) AS talked, \
           COALESCE((SELECT avg(r.duration_sec) FROM rx_calls r WHERE r.operator_id = o.id AND r.outcome = 'talked' AND r.started_at >= $1), 0)::float8 AS avg_sec, \
           (SELECT count(*) FROM rx_dialogs d WHERE d.operator_id = o.id AND d.started_at >= $1) AS dialogs, \
           (SELECT avg(d.operator_score) FROM rx_dialogs d WHERE d.operator_id = o.id AND d.started_at >= $1)::float8 AS dialog_score, \
           (SELECT avg(r.score) FROM rx_calls r WHERE r.operator_id = o.id AND r.started_at >= $1)::float8 AS call_score \
         FROM rx_operators o LEFT JOIN users u ON u.id = o.user_id ORDER BY 4 DESC",
        since,
    )
    .await?;

    let recruiters = jq(
        db,
        "SELECT u.id, u.name, \
           (SELECT count(*) FROM activities a WHERE a.user_id = u.id AND a.kind = 'call' AND a.occurred_at >= $1) AS calls_logged, \
           (SELECT count(*) FROM activities a WHERE a.user_id = u.id AND a.kind = 'chat' AND a.occurred_at >= $1) AS chats_logged, \
           (SELECT count(*) FROM tasks t WHERE t.assignee_id = u.id AND t.done AND t.done_at >= $1) AS tasks_done, \
           (SELECT count(*) FROM tasks t WHERE t.assignee_id = u.id AND NOT t.done AND t.due_at < now()) AS tasks_overdue, \
           (SELECT count(*) FROM interviews i WHERE i.created_by = u.id AND i.created_at >= $1) AS iv_created, \
           (SELECT count(*) FROM scenario_runs r WHERE r.started_by = u.id AND r.started_at >= $1) AS runs_started \
         FROM users u WHERE u.active ORDER BY 3 DESC, 5 DESC, u.name",
        since,
    )
    .await?;

    let scenarios = jq(
        db,
        "SELECT s.id, s.name, count(r.id) FILTER (WHERE r.started_at >= $1) AS started, count(r.id) FILTER (WHERE r.status = 'active') AS active, \
           count(r.id) FILTER (WHERE r.status = 'done' AND r.started_at >= $1) AS done, \
           count(r.id) FILTER (WHERE r.status = 'stopped' AND r.started_at >= $1 AND (r.stop_reason ILIKE '%дозвонил%' OR r.stop_reason ILIKE '%ответил%')) AS reached, \
           count(r.id) FILTER (WHERE r.status = 'stopped' AND r.started_at >= $1 AND r.stop_reason ILIKE '%отказ%') AS declined \
         FROM scenarios s LEFT JOIN scenario_runs r ON r.scenario_id = s.id GROUP BY s.id ORDER BY s.id",
        since,
    )
    .await?;
    let step_outcomes = jq(db, "SELECT kind, outcome, count(*) AS n FROM tasks WHERE done AND outcome IS NOT NULL AND kind IN ('call','message') AND done_at >= $1 GROUP BY 1, 2 ORDER BY 1, 3 DESC", since).await?;

    let sources = jq(
        db,
        "SELECT COALESCE(NULLIF(c.source, ''), '—') AS source, count(*) AS total, \
           count(*) FILTER (WHERE EXISTS (SELECT 1 FROM rx_calls r WHERE r.candidate_id = c.id AND r.direction = 'outbound') OR EXISTS (SELECT 1 FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'outbound')) AS contacted, \
           count(*) FILTER (WHERE EXISTS (SELECT 1 FROM rx_calls r WHERE r.candidate_id = c.id AND r.outcome = 'talked') OR EXISTS (SELECT 1 FROM rx_messages m WHERE m.candidate_id = c.id AND m.direction = 'inbound')) AS reached, \
           count(*) FILTER (WHERE EXISTS (SELECT 1 FROM interviews i WHERE i.candidate_id = c.id)) AS interviewed \
         FROM candidates c WHERE NOT c.archived AND c.phone10 IS NOT NULL GROUP BY 1 ORDER BY 2 DESC LIMIT 10",
        since,
    )
    .await?;

    let iv_status = jq(db, "SELECT status, count(*) AS n FROM interviews WHERE scheduled_at >= $1 GROUP BY 1 ORDER BY 2 DESC", since).await?;
    let iv_reasons = jq(
        db,
        "SELECT rr.kind, rr.name, count(*) AS n FROM interview_log l JOIN reject_reasons rr ON rr.id = l.reason_id WHERE l.at >= $1 GROUP BY 1, 2 ORDER BY 1, 3 DESC",
        since,
    )
    .await?;
    let iv_initiators = jq(db, "SELECT initiator, count(*) AS n FROM interview_log WHERE at >= $1 AND event = 'rescheduled' AND initiator IS NOT NULL GROUP BY 1", since).await?;
    let users = crate::routes::load_users(db).await?;
    let status = crate::routes::inbox::sync_status(&s).await;

    render(
        &s,
        "outreach.html",
        context! {
            user, nav => "outreach", days, unit, q, base, calls, msgs, contact, resp, unanswered, unanswered_list, series, attempts, per_candidate, operators, recruiters, scenarios,
            step_outcomes, sources, iv_status, iv_reasons, iv_initiators, users, status,
        },
    )
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OpForm {
    id: String,
    #[serde(deserialize_with = "opt_i64")]
    user_id: Option<i64>,
}

/// Сопоставление сотрудника Retynex и пользователя HireFlow (для статистики по людям).
pub async fn map_operator(State(s): State<S>, user: User, Form(f): Form<OpForm>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("UPDATE rx_operators SET user_id = $2 WHERE id = $1").bind(&f.id).bind(f.user_id).execute(&s.db).await?;
    Ok(Redirect::to("/outreach"))
}
