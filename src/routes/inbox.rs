//! Мессенджер и звонки внутри HireFlow: данные приходят из Retynex (src/retynex.rs) только по контактам соискателей.
//! Публичный API Retynex — только чтение, поэтому ответ кандидату уходит через мессенджер/телефон сотрудника, а в историю пишется отметка.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{Html, Redirect};
use chrono::{DateTime, Duration, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::{back, load_statuses, render};
use crate::util::*;
use crate::S;

pub const CHANNELS: &[(&str, &str)] = &[
    ("whatsapp", "WhatsApp"),
    ("telegram", "Telegram"),
    ("max", "MAX"),
    ("vk", "VK"),
    ("avito", "Авито"),
    ("email", "Почта"),
    ("amocrm", "amoCRM"),
    ("bitrix", "Битрикс"),
    ("wahelp", "Wahelp"),
    ("umnico", "Umnico"),
    ("wazzup", "Wazzup"),
    ("wappi", "Wappi"),
    ("unknown", "Чат"),
];

pub async fn sync_status(s: &S) -> serde_json::Value {
    let st = |k: &'static str| async move { crate::retynex::get_state(&s.db, k).await };
    let last = st("last_sync_at").await;
    let err = st("last_error").await.filter(|e| !e.is_empty());
    let busy = st("busy").await.as_deref() == Some("1");
    let demo = std::env::var("DEMO_MODE").ok().as_deref() == Some("1");
    serde_json::json!({ "configured": crate::retynex::api_key().is_some(), "demo": demo, "last": last, "error": err, "busy": busy })
}

// ───────────────────────── мессенджер ─────────────────────────

#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
pub struct InboxQ {
    q: String,
    /// all | unanswered | mine | attention
    f: String,
    channel: String,
    #[serde(deserialize_with = "opt_str")]
    chat: Option<String>,
}

fn opt_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|s| !s.trim().is_empty()))
}

#[derive(Serialize, FromRow)]
struct ChatRow {
    id: String,
    channel: String,
    last_message_at: Option<DateTime<Utc>>,
    unanswered: i32,
    candidate_id: i64,
    full_name: String,
    phone: Option<String>,
    status_name: Option<String>,
    status_color: Option<String>,
    owner_name: Option<String>,
    last_text: Option<String>,
    last_dir: Option<String>,
    attention: Option<bool>,
}

async fn load_chats(s: &S, user: &User, q: &InboxQ) -> anyhow::Result<Vec<ChatRow>> {
    let mut sql = String::from(
        "SELECT ch.id, ch.channel, ch.last_message_at, ch.unanswered, c.id AS candidate_id, c.full_name, c.phone, st.name AS status_name, st.color AS status_color, u.name AS owner_name, \
           (SELECT m.body FROM rx_messages m WHERE m.chat_id = ch.id ORDER BY m.sent_at DESC LIMIT 1) AS last_text, \
           (SELECT m.direction FROM rx_messages m WHERE m.chat_id = ch.id ORDER BY m.sent_at DESC LIMIT 1) AS last_dir, \
           (SELECT d.needs_attention FROM rx_dialogs d WHERE d.chat_id = ch.id ORDER BY d.started_at DESC NULLS LAST LIMIT 1) AS attention \
         FROM rx_chats ch JOIN candidates c ON c.id = ch.candidate_id LEFT JOIN statuses st ON st.id = c.status_id LEFT JOIN users u ON u.id = c.owner_id \
         WHERE NOT c.archived",
    );
    let mut binds: Vec<String> = Vec::new();
    for w in q.q.split_whitespace().take(4) {
        binds.push(format!("%{}%", like_escape(&w.to_lowercase())));
        sql.push_str(&format!(" AND c.search LIKE ${}", binds.len()));
    }
    if CHANNELS.iter().any(|(k, _)| *k == q.channel) {
        binds.push(q.channel.clone());
        sql.push_str(&format!(" AND ch.channel = ${}", binds.len()));
    }
    match q.f.as_str() {
        "unanswered" => sql.push_str(" AND ch.unanswered > 0"),
        "mine" => sql.push_str(&format!(" AND c.owner_id = {}", user.id)),
        "attention" => sql.push_str(" AND EXISTS (SELECT 1 FROM rx_dialogs d WHERE d.chat_id = ch.id AND d.needs_attention)"),
        _ => {}
    }
    sql.push_str(" ORDER BY ch.unanswered > 0 DESC, ch.last_message_at DESC NULLS LAST LIMIT 150");
    let mut query = sqlx::query_as::<_, ChatRow>(&sql);
    for b in &binds {
        query = query.bind(b);
    }
    Ok(query.fetch_all(&s.db).await?)
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<InboxQ>) -> Res<Html<String>> {
    let chats = load_chats(&s, &user, &q).await?;
    let selected = q.chat.clone().or_else(|| chats.first().map(|c| c.id.clone()));
    let thread = match &selected {
        Some(id) => thread_ctx(&s, &user, id).await?,
        None => None,
    };
    let (n_all, n_unans): (i64, i64) = sqlx::query_as("SELECT count(*), count(*) FILTER (WHERE unanswered > 0) FROM rx_chats").fetch_one(&s.db).await?;
    let status = sync_status(&s).await;
    let channels: Vec<_> = CHANNELS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect();
    render(&s, "inbox/index.html", context! { user, nav => "inbox", chats, q, selected, thread, n_all, n_unans, status, channels })
}

pub async fn list_partial(State(s): State<S>, user: User, Query(q): Query<InboxQ>) -> Res<Html<String>> {
    let chats = load_chats(&s, &user, &q).await?;
    render(&s, "inbox/_list.html", context! { user, chats, selected => q.chat, q })
}

#[derive(Serialize, FromRow)]
struct MsgRow {
    id: String,
    direction: String,
    kind: Option<String>,
    body: Option<String>,
    sent_at: DateTime<Utc>,
    delivery: Option<String>,
    is_deleted: bool,
    is_edited: bool,
    channel: Option<String>,
}

#[derive(Serialize, FromRow)]
struct DialogRow {
    id: String,
    started_at: Option<DateTime<Utc>>,
    state: Option<String>,
    needs_attention: bool,
    deal_probability: Option<i32>,
    operator_score: Option<i32>,
    quality_score: Option<i32>,
    intent: Option<String>,
    conclusion: Option<String>,
    next_action: Option<String>,
    category: Option<String>,
    operator_name: Option<String>,
}

const DIALOG_COLS: &str = "id, started_at, state, needs_attention, deal_probability, operator_score, quality_score, intent, conclusion, next_action, category, operator_name";

async fn thread_ctx(s: &S, user: &User, chat_id: &str) -> anyhow::Result<Option<minijinja::Value>> {
    let db = &s.db;
    let Some((cid, channel, unanswered, title)): Option<(i64, String, i32, Option<String>)> =
        sqlx::query_as("SELECT candidate_id, channel, unanswered, title FROM rx_chats WHERE id = $1").bind(chat_id).fetch_optional(db).await?
    else {
        return Ok(None);
    };
    let cand: Option<(String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT c.full_name, c.phone, c.telegram, c.email, c.status_id, c.owner_id, c.job_title, c.city, u.name FROM candidates c LEFT JOIN users u ON u.id = c.owner_id WHERE c.id = $1",
    )
    .bind(cid)
    .fetch_optional(db)
    .await?;
    let Some((name, phone, telegram, email, status_id, _owner, job_title, city, owner_name)) = cand else { return Ok(None) };
    let messages: Vec<MsgRow> = sqlx::query_as(
        "SELECT * FROM (SELECT m.id, m.direction, m.kind, m.body, m.sent_at, m.delivery, m.is_deleted, m.is_edited, NULL::text AS channel FROM rx_messages m WHERE m.chat_id = $1 ORDER BY m.sent_at DESC LIMIT 300) t ORDER BY sent_at",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await?;
    let dialogs: Vec<DialogRow> = sqlx::query_as(&format!("SELECT {DIALOG_COLS} FROM rx_dialogs WHERE chat_id = $1 ORDER BY started_at DESC NULLS LAST LIMIT 3")).bind(chat_id).fetch_all(db).await?;
    let tasks = crate::routes::candidates::load_tasks(db, cid).await?;
    let next_iv: Option<(DateTime<Utc>, String)> = sqlx::query_as(
        "SELECT scheduled_at, status FROM interviews WHERE candidate_id = $1 AND status IN ('planned','confirmed','rescheduled') AND scheduled_at >= now() ORDER BY scheduled_at LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(db)
    .await?;
    let app: Option<(i64, String, i64)> = sqlx::query_as("SELECT ap.id, v.title, v.funnel_id FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = $1 ORDER BY ap.moved_at DESC LIMIT 1")
        .bind(cid)
        .fetch_optional(db)
        .await?;
    let (calls_n, talked_n): (i64, i64) = sqlx::query_as("SELECT count(*), count(*) FILTER (WHERE outcome = 'talked') FROM rx_calls WHERE candidate_id = $1").bind(cid).fetch_one(db).await?;
    let statuses = load_statuses(db).await?;
    let templates = crate::routes::tools::load_templates(db).await?;
    let status_name: Option<String> = match status_id {
        Some(i) => sqlx::query_scalar("SELECT name FROM statuses WHERE id = $1").bind(i).fetch_optional(db).await?,
        None => None,
    };
    let scenarios_active: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM scenarios WHERE active ORDER BY id").fetch_all(db).await?;
    let funnel_id = match &app {
        Some(a) => a.2,
        None => crate::funnel::default_funnel(db).await?,
    };
    let channel_label = CHANNELS.iter().find(|(k, _)| *k == channel).map(|(_, l)| *l).unwrap_or("Чат");
    let digits = phone.as_deref().map(digits).unwrap_or_default();
    Ok(Some(context! {
        user => user, chat_id, cid, name, phone, digits, telegram => telegram.unwrap_or_default().replace('@', ""), email, job_title, city, owner_name, channel, channel_label, unanswered, title,
        messages, dialogs, tasks, next_iv => next_iv.map(|x| context! { at => x.0.to_rfc3339(), status => x.1 }), app => app.map(|a| context! { id => a.0, title => a.1 }), funnel_id, status_id,
        calls_n, talked_n, status_name, statuses, templates, scenarios_active,
    }))
}

pub async fn thread_partial(State(s): State<S>, user: User, Path(id): Path<String>) -> Res<Html<String>> {
    let ctx = thread_ctx(&s, &user, &id).await?.ok_or_else(AppError::not_found)?;
    render(&s, "inbox/_thread.html", context! { t => ctx, user })
}

// ───────────────────────── звонки ─────────────────────────

#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
pub struct CallsQ {
    q: String,
    /// inbound | outbound
    dir: String,
    outcome: String,
    op: String,
    #[serde(deserialize_with = "opt_i64")]
    days: Option<i64>,
    booked: String,
}

#[derive(Serialize, FromRow)]
struct CallRow {
    id: String,
    candidate_id: i64,
    full_name: String,
    direction: String,
    outcome: String,
    started_at: DateTime<Utc>,
    duration_sec: Option<i32>,
    operator_name: Option<String>,
    analysis: Option<String>,
    booked: Option<bool>,
    score: Option<f64>,
    category: Option<String>,
    has_transcript: bool,
}

pub async fn calls(State(s): State<S>, user: User, Query(q): Query<CallsQ>) -> Res<Html<String>> {
    let days = q.days.filter(|d| (1..=730).contains(d)).unwrap_or(30);
    let since = Utc::now() - Duration::days(days);
    let mut sql = String::from(
        "SELECT rc.id, rc.candidate_id, c.full_name, rc.direction, rc.outcome, rc.started_at, rc.duration_sec, \
           COALESCE((SELECT u.name FROM rx_operators o JOIN users u ON u.id = o.user_id WHERE o.id = rc.operator_id), (SELECT o.name FROM rx_operators o WHERE o.id = rc.operator_id)) AS operator_name, \
           rc.analysis, rc.booked, rc.score::float8 AS score, rc.category, (rc.transcript IS NOT NULL) AS has_transcript \
         FROM rx_calls rc JOIN candidates c ON c.id = rc.candidate_id WHERE rc.started_at >= $1",
    );
    let mut binds: Vec<String> = Vec::new();
    let mut add = |sql: &mut String, cond: &str, v: String| {
        binds.push(v);
        sql.push_str(&format!(" AND {cond} ${}", binds.len() + 1));
    };
    if q.dir == "inbound" || q.dir == "outbound" {
        add(&mut sql, "rc.direction =", q.dir.clone());
    }
    if ["talked", "no_answer", "busy", "abandoned", "failed", "unknown"].contains(&q.outcome.as_str()) {
        add(&mut sql, "rc.outcome =", q.outcome.clone());
    }
    if !q.op.is_empty() {
        add(&mut sql, "rc.operator_id =", q.op.clone());
    }
    for w in q.q.split_whitespace().take(3) {
        add(&mut sql, "c.search LIKE", format!("%{}%", like_escape(&w.to_lowercase())));
    }
    match q.booked.as_str() {
        "1" => sql.push_str(" AND rc.booked"),
        "0" => sql.push_str(" AND rc.booked = FALSE"),
        _ => {}
    }
    sql.push_str(" ORDER BY rc.started_at DESC LIMIT 300");
    let mut query = sqlx::query_as::<_, CallRow>(&sql).bind(since);
    for b in &binds {
        query = query.bind(b);
    }
    let rows = query.fetch_all(&s.db).await?;
    let ops: Vec<(String, String)> = sqlx::query_as(
        "SELECT o.id, COALESCE(u.name, o.name) FROM rx_operators o LEFT JOIN users u ON u.id = o.user_id WHERE EXISTS (SELECT 1 FROM rx_calls rc WHERE rc.operator_id = o.id) ORDER BY 2",
    )
    .fetch_all(&s.db)
    .await?;
    let (total, talked, out): (i64, i64, i64) = (
        rows.len() as i64,
        rows.iter().filter(|r| r.outcome == "talked").count() as i64,
        rows.iter().filter(|r| r.direction == "outbound").count() as i64,
    );
    let status = sync_status(&s).await;
    render(&s, "inbox/calls.html", context! { user, nav => "calls", rows, q, days, ops, total, talked, out, status })
}

pub async fn transcript(State(s): State<S>, _user: User, Path(id): Path<String>) -> Res<Html<String>> {
    let (text, ok) = match crate::retynex::transcript(&s.db, &id).await {
        Ok(t) => (t, true),
        Err(e) => (e, false),
    };
    render(&s, "inbox/_transcript.html", context! { text, ok })
}

// ───────────────────────── синхронизация ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SyncQ {
    full: String,
}

pub async fn sync_now(State(s): State<S>, user: User, headers: HeaderMap, Query(q): Query<SyncQ>) -> Res<Redirect> {
    if crate::retynex::api_key().is_some() {
        if user.is_admin() && q.full == "1" {
            sqlx::query("INSERT INTO rx_state (key, value) VALUES ('force_full','1') ON CONFLICT (key) DO UPDATE SET value = '1'").execute(&s.db).await?;
        }
        s.rx_notify.notify_one();
    }
    Ok(back(&headers, "/inbox"))
}
