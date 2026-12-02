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
// Диалог — на человека: у одного врача могут быть чаты в WhatsApp, Telegram и MAX; каналы переключаются вкладками.
// В поиске находятся и соискатели без чата (с пометкой «нет чата») — можно открыть и написать по контактам.

#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
pub struct InboxQ {
    q: String,
    /// all | unanswered | mine | attention | nochat
    f: String,
    channel: String,
    #[serde(deserialize_with = "opt_i64")]
    cand: Option<i64>,
    /// устаревшая ссылка на чат
    #[serde(deserialize_with = "opt_str")]
    chat: Option<String>,
    /// канал открытого диалога
    ch: String,
}

fn opt_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|s| !s.trim().is_empty()))
}

#[derive(Serialize, FromRow)]
struct ListRow {
    candidate_id: i64,
    full_name: String,
    phone: Option<String>,
    has_contact: bool,
    status_name: Option<String>,
    status_color: Option<String>,
    channels: Vec<String>,
    unanswered: i64,
    last_at: Option<DateTime<Utc>>,
    last_text: Option<String>,
    last_dir: Option<String>,
    attention: bool,
}

async fn load_list(s: &S, user: &User, q: &InboxQ) -> anyhow::Result<Vec<ListRow>> {
    let mut sql = String::from(
        "SELECT c.id AS candidate_id, c.full_name, c.phone, (COALESCE(c.phone, '') <> '' OR COALESCE(c.telegram, '') <> '' OR COALESCE(c.email, '') <> '') AS has_contact, \
           st.name AS status_name, st.color AS status_color, \
           COALESCE(array_agg(DISTINCT ch.channel) FILTER (WHERE ch.id IS NOT NULL), '{}') AS channels, COALESCE(sum(ch.unanswered), 0)::bigint AS unanswered, GREATEST(max(ch.last_message_at), (SELECT max(h.created_at) FROM hf_messages h WHERE h.candidate_id = c.id AND h.status = 'sent')) AS last_at, \
           (SELECT m.body FROM v_messages m WHERE m.candidate_id = c.id ORDER BY m.sent_at DESC LIMIT 1) AS last_text, \
           (SELECT m.direction FROM v_messages m WHERE m.candidate_id = c.id ORDER BY m.sent_at DESC LIMIT 1) AS last_dir, \
           EXISTS (SELECT 1 FROM rx_dialogs d WHERE d.candidate_id = c.id AND d.needs_attention) AS attention \
         FROM candidates c LEFT JOIN rx_chats ch ON ch.candidate_id = c.id LEFT JOIN statuses st ON st.id = c.status_id \
         WHERE NOT c.archived",
    );
    let mut binds: Vec<String> = Vec::new();
    for w in crate::routes::candidates::search_words(&q.q).into_iter().take(4) {
        binds.push(format!("%{}%", like_escape(&w)));
        sql.push_str(&format!(" AND c.search LIKE ${}", binds.len()));
    }
    if CHANNELS.iter().any(|(k, _)| *k == q.channel) {
        binds.push(q.channel.clone());
        sql.push_str(&format!(" AND EXISTS (SELECT 1 FROM rx_chats x WHERE x.candidate_id = c.id AND x.channel = ${})", binds.len()));
    }
    match q.f.as_str() {
        "mine" => sql.push_str(&format!(" AND c.owner_id = {}", user.id)),
        _ => {}
    }
    sql.push_str(" GROUP BY c.id, st.name, st.color");
    let searching = !q.q.trim().is_empty();
    match q.f.as_str() {
        "unanswered" => sql.push_str(" HAVING COALESCE(sum(ch.unanswered), 0) > 0"),
        "attention" => sql.push_str(" HAVING EXISTS (SELECT 1 FROM rx_dialogs d WHERE d.candidate_id = c.id AND d.needs_attention)"),
        "nochat" => sql.push_str(" HAVING count(ch.id) = 0 AND (COALESCE(c.phone, '') <> '' OR COALESCE(c.telegram, '') <> '' OR COALESCE(c.email, '') <> '')"),
        _ if !searching => sql.push_str(" HAVING count(ch.id) > 0"),
        _ => {}
    }
    sql.push_str(" ORDER BY COALESCE(sum(ch.unanswered), 0) > 0 DESC, GREATEST(max(ch.last_message_at), (SELECT max(h.created_at) FROM hf_messages h WHERE h.candidate_id = c.id AND h.status = 'sent')) DESC NULLS LAST, c.full_name LIMIT 120");
    let mut query = sqlx::query_as::<_, ListRow>(&sql);
    for b in &binds {
        query = query.bind(b);
    }
    Ok(query.fetch_all(&s.db).await?)
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<InboxQ>) -> Res<Html<String>> {
    let rows = load_list(&s, &user, &q).await?;
    let mut selected = q.cand;
    if selected.is_none() {
        if let Some(chat) = &q.chat {
            selected = sqlx::query_scalar("SELECT candidate_id FROM rx_chats WHERE id = $1").bind(chat).fetch_optional(&s.db).await?;
        }
    }
    let selected = selected.or_else(|| rows.first().map(|c| c.candidate_id));
    let thread = match selected {
        Some(cid) => thread_ctx(&s, &user, cid, &q.ch).await?,
        None => None,
    };
    let (n_all, n_unans, n_nochat): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT candidate_id), count(DISTINCT candidate_id) FILTER (WHERE unanswered > 0), \
                (SELECT count(*) FROM candidates c WHERE NOT c.archived AND (COALESCE(c.phone, '') <> '' OR COALESCE(c.telegram, '') <> '' OR COALESCE(c.email, '') <> '') AND NOT EXISTS (SELECT 1 FROM rx_chats x WHERE x.candidate_id = c.id)) \
         FROM rx_chats",
    )
    .fetch_one(&s.db)
    .await?;
    let status = sync_status(&s).await;
    let channels: Vec<_> = CHANNELS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect();
    render(&s, "inbox/index.html", context! { user, nav => "inbox", chats => rows, q, selected, thread, n_all, n_unans, n_nochat, status, channels })
}

pub async fn list_partial(State(s): State<S>, user: User, Query(q): Query<InboxQ>) -> Res<Html<String>> {
    let rows = load_list(&s, &user, &q).await?;
    render(&s, "inbox/_list.html", context! { user, chats => rows, selected => q.cand, q })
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

#[derive(Serialize, FromRow)]
struct ChanRow {
    channel: String,
    chats: i64,
    unanswered: i64,
    last_at: Option<DateTime<Utc>>,
}

async fn thread_ctx(s: &S, user: &User, cid: i64, want: &str) -> anyhow::Result<Option<minijinja::Value>> {
    let db = &s.db;
    let cand: Option<(String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT c.full_name, c.phone, c.telegram, c.email, c.status_id, c.job_title, c.city, u.name FROM candidates c LEFT JOIN users u ON u.id = c.owner_id WHERE c.id = $1 AND NOT c.archived",
    )
    .bind(cid)
    .fetch_optional(db)
    .await?;
    let Some((name, phone, telegram, email, status_id, job_title, city, owner_name)) = cand else { return Ok(None) };
    // каналы, в которых у человека реально есть чат (проверено по Retynex)
    let chans: Vec<ChanRow> = sqlx::query_as(
        "SELECT channel, sum(chats)::bigint AS chats, sum(unanswered)::bigint AS unanswered, max(last_at) AS last_at FROM ( \
           SELECT channel, 1 AS chats, unanswered::bigint AS unanswered, last_message_at AS last_at FROM rx_chats WHERE candidate_id = $1 \
           UNION ALL SELECT channel, 0, 0, max(created_at) FROM hf_messages WHERE candidate_id = $1 AND status = 'sent' GROUP BY channel) x \
         GROUP BY channel ORDER BY max(last_at) DESC NULLS LAST",
    )
    .bind(cid)
    .fetch_all(db)
    .await?;
    let unanswered: i64 = chans.iter().map(|c| c.unanswered).sum();
    let can_send = crate::sender::can_send(db, phone.as_deref()).await;
    let digits = phone.as_deref().map(digits).unwrap_or_default();
    let tg = telegram.clone().unwrap_or_default().replace('@', "");
    // вкладки каналов: реальные чаты + «новый чат» в WhatsApp, если есть телефон, а чата там нет
    // основной канал — где ждут ответа, иначе где была последняя переписка
    let primary = chans.iter().find(|c| c.unanswered > 0).or_else(|| chans.first()).map(|c| c.channel.clone());
    let mode_for = |k: &str| -> &'static str {
        match k {
            "whatsapp" if can_send => "api",
            "whatsapp" if !digits.is_empty() => "wa_link",
            "telegram" if !tg.is_empty() || !digits.is_empty() => "tg_link",
            _ => "copy",
        }
    };
    let mut tabs: Vec<minijinja::Value> = chans
        .iter()
        .map(|c| {
            context! {
                key => c.channel.clone(), label => CHANNELS.iter().find(|(k, _)| *k == c.channel).map(|(_, l)| *l).unwrap_or("Чат"),
                unanswered => c.unanswered, primary => primary.as_deref() == Some(c.channel.as_str()), virtual_ => false, mode => mode_for(&c.channel),
                last_at => c.last_at.map(|d| d.to_rfc3339()),
            }
        })
        .collect();
    let has_wa = chans.iter().any(|c| c.channel == "whatsapp");
    if !has_wa && !digits.is_empty() {
        tabs.push(context! { key => "whatsapp", label => "WhatsApp", unanswered => 0, primary => chans.is_empty(), virtual_ => true, mode => mode_for("whatsapp"), last_at => None::<String> });
    }
    let valid = |k: &str| chans.iter().any(|c| c.channel == k) || (k == "whatsapp" && !digits.is_empty());
    let ch = if want == "all" && chans.len() > 1 {
        "all".to_string()
    } else if !want.is_empty() && valid(want) {
        want.to_string()
    } else if let Some(p) = &primary {
        p.clone()
    } else if !digits.is_empty() {
        "whatsapp".to_string()
    } else {
        String::new()
    };
    // во вкладке «Все» ответ уходит в основной канал
    let send_ch = if ch == "all" { primary.clone().unwrap_or_default() } else { ch.clone() };
    let ch_mode = mode_for(&send_ch);
    let med: serde_json::Value = sqlx::query_scalar("SELECT med FROM candidates WHERE id = $1").bind(cid).fetch_one(db).await?;
    let (last_out, last_in, last_call): (Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT (SELECT max(sent_at) FROM v_messages WHERE candidate_id = $1 AND direction = 'outbound'), \
                (SELECT max(sent_at) FROM v_messages WHERE candidate_id = $1 AND direction = 'inbound'), \
                GREATEST((SELECT max(started_at) FROM rx_calls WHERE candidate_id = $1), (SELECT max(occurred_at) FROM activities WHERE candidate_id = $1 AND kind = 'call'))",
    )
    .bind(cid)
    .fetch_one(db)
    .await?;
    let next_task: Option<(i64, String, DateTime<Utc>, String)> =
        sqlx::query_as("SELECT id, title, due_at, kind FROM tasks WHERE candidate_id = $1 AND NOT done AND due_at IS NOT NULL ORDER BY due_at LIMIT 1").bind(cid).fetch_optional(db).await?;
    // переписка из Retynex + отправленное из HireFlow (дубль, который потом придёт из Retynex, отбрасывается по тексту и времени)
    let messages: Vec<MsgRow> = if ch.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT * FROM (\
               SELECT m.id, m.direction, m.kind, m.body, m.sent_at, m.delivery, m.is_deleted, m.is_edited, c.channel FROM rx_messages m JOIN rx_chats c ON c.id = m.chat_id \
                 WHERE m.candidate_id = $1 AND ($2 = 'all' OR c.channel = $2) \
               UNION ALL \
               SELECT 'hf-' || h.id, 'outbound', NULL, h.body, h.created_at, NULL, false, false, h.channel FROM hf_messages h \
                 WHERE h.candidate_id = $1 AND h.status = 'sent' AND ($2 = 'all' OR h.channel = $2) AND NOT EXISTS (SELECT 1 FROM rx_messages m WHERE m.candidate_id = h.candidate_id \
                   AND m.direction = 'outbound' AND m.body = h.body AND abs(extract(epoch FROM m.sent_at - h.created_at)) < 600) \
               ORDER BY sent_at DESC LIMIT 300) t ORDER BY sent_at",
        )
        .bind(cid)
        .bind(&ch)
        .fetch_all(db)
        .await?
    };
    let wa_known = crate::sender::wa_known(db, cid).await;
    let dialogs: Vec<DialogRow> = sqlx::query_as(&format!("SELECT {DIALOG_COLS} FROM rx_dialogs WHERE candidate_id = $1 ORDER BY started_at DESC NULLS LAST LIMIT 3")).bind(cid).fetch_all(db).await?;
    let tasks = crate::routes::candidates::load_tasks(db, cid).await?;
    let timeline = crate::routes::candidates::load_timeline(db, cid).await?;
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
    let channels_ru: Vec<_> = chans
        .iter()
        .map(|c| context! { key => c.channel.clone(), label => CHANNELS.iter().find(|(k, _)| *k == c.channel).map(|(_, l)| *l).unwrap_or("Чат"), chats => c.chats, unanswered => c.unanswered })
        .collect();
    let verified: Vec<String> = chans.iter().map(|c| c.channel.clone()).collect();
    Ok(Some(context! {
        user => user, cid, name, phone, digits, telegram => tg, email, job_title, city, owner_name, med,
        channels => channels_ru, tabs, verified, ch, ch_mode, send_ch, has_chat => !chans.is_empty(), can_send, wa_known, unanswered,
        last_out => last_out.map(|d| d.to_rfc3339()), last_in => last_in.map(|d| d.to_rfc3339()), last_call => last_call.map(|d| d.to_rfc3339()),
        next_task => next_task.map(|t| context! { id => t.0, title => t.1, due => t.2.to_rfc3339(), kind => t.3 }), messages, dialogs, tasks, timeline,
        next_iv => next_iv.map(|x| context! { at => x.0.to_rfc3339(), status => x.1 }), app => app.map(|a| context! { id => a.0, title => a.1 }), funnel_id, status_id,
        calls_n, talked_n, status_name, statuses, templates, scenarios_active,
    }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ThreadQ {
    ch: String,
}

pub async fn thread_partial(State(s): State<S>, user: User, Path(cid): Path<i64>, Query(q): Query<ThreadQ>) -> Res<Html<String>> {
    let ctx = thread_ctx(&s, &user, cid, &q.ch).await?.ok_or_else(AppError::not_found)?;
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
