//! Интеграция с Retynex (https://api.retynex.pro/v1, публичный API — только чтение).
//! В HireFlow попадают ТОЛЬКО звонки, чаты, сообщения и разборы диалогов по номерам, которые есть у соискателей
//! (сопоставление по последним 10 цифрам телефона). Остальное из аккаунта Retynex не сохраняется.
//! Ключ — RETYNEX_API_KEY (lk_live_…) в окружении сервера; без него раздел работает на уже загруженных данных.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;

use crate::S;

pub fn api_key() -> Option<String> {
    std::env::var("RETYNEX_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

fn base_url() -> String {
    std::env::var("RETYNEX_API_URL").unwrap_or_else(|_| "https://api.retynex.pro".into()).trim_end_matches('/').to_string()
}

/// Последние 10 цифр телефона — ключ сопоставления.
pub fn last10(s: &str) -> Option<String> {
    let d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() >= 10 {
        Some(d[d.len() - 10..].to_string())
    } else {
        None
    }
}

fn s_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty())
}

fn ts(v: &Value, k: &str) -> Option<DateTime<Utc>> {
    s_of(v, k).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc))
}

async fn get(c: &reqwest::Client, key: &str, path: &str) -> Result<Value, String> {
    for attempt in 0..4 {
        let r = c
            .get(format!("{}{}", base_url(), path))
            .bearer_auth(key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| format!("нет связи с Retynex: {e}"))?;
        match r.status().as_u16() {
            200 => return r.json::<Value>().await.map_err(|e| format!("ответ Retynex не разобран: {e}")),
            429 if attempt < 3 => {
                tokio::time::sleep(Duration::from_secs(4 * (attempt + 1))).await;
            }
            401 => return Err("Retynex: ключ API не принят (401)".into()),
            403 => return Err("Retynex: у ключа нет нужного права (403, missing-scope)".into()),
            c => return Err(format!("Retynex: HTTP {c}")),
        }
    }
    Err("Retynex: превышен лимит запросов".into())
}

/// Постраничная загрузка списка (новые записи первыми). Возвращает все строки до `max_pages` страниц.
async fn fetch_all(c: &reqwest::Client, key: &str, path: &str, max_pages: usize) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut cursor = String::new();
    for _ in 0..max_pages {
        let sep = if path.contains('?') { '&' } else { '?' };
        let mut p = format!("{path}{sep}limit=200");
        if !cursor.is_empty() {
            p.push_str(&format!("&cursor={cursor}"));
        }
        let v = get(c, key, &p).await?;
        let rows = v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
        let empty = rows.is_empty();
        out.extend(rows);
        cursor = v.get("next_cursor").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if cursor.is_empty() || empty {
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    Ok(out)
}

async fn set_state(db: &PgPool, key: &str, value: &str) {
    let _ = sqlx::query("INSERT INTO rx_state (key, value) VALUES ($1,$2) ON CONFLICT (key) DO UPDATE SET value = $2, updated_at = now()")
        .bind(key)
        .bind(value)
        .execute(db)
        .await;
}

pub async fn get_state(db: &PgPool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM rx_state WHERE key = $1").bind(key).fetch_optional(db).await.ok().flatten()
}

fn outcome_ru(o: &str) -> &'static str {
    match o {
        "talked" => "разговор состоялся",
        "no_answer" => "не взяли трубку",
        "busy" => "занято",
        "abandoned" => "сброшен",
        "failed" => "не удался",
        _ => "результат неизвестен",
    }
}

#[derive(Default, Debug)]
pub struct SyncReport {
    pub calls: usize,
    pub chats: usize,
    pub messages: usize,
    pub dialogs: usize,
}

/// Один проход синхронизации. `full` — по всей истории (иначе только последние дни).
pub async fn sync_once(db: &PgPool, key: &str, full: bool) -> Result<SyncReport, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(40)).build().map_err(|e| e.to_string())?;
    // основной и дополнительные номера соискателя (med.extra_phones)
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT min(id), p FROM (SELECT id, phone10 AS p FROM candidates WHERE phone10 IS NOT NULL \
         UNION ALL SELECT c.id, right(regexp_replace(x, '\\D', '', 'g'), 10) FROM candidates c, jsonb_array_elements_text(COALESCE(c.med->'extra_phones', '[]'::jsonb)) x) t \
         WHERE p IS NOT NULL AND length(p) = 10 GROUP BY p",
    )
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let phones: HashMap<String, i64> = rows.into_iter().map(|(id, p)| (p, id)).collect();
    let mut rep = SyncReport::default();
    if phones.is_empty() {
        set_state(db, "last_sync_at", &Utc::now().to_rfc3339()).await;
        return Ok(rep);
    }
    let last_ok: Option<DateTime<Utc>> = get_state(db, "last_sync_at").await.and_then(|s| DateTime::parse_from_rfc3339(&s).ok()).map(|d| d.with_timezone(&Utc));
    let since = if full { None } else { last_ok.map(|d| (d - chrono::Duration::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)) };
    let max_pages = if full { 400 } else { 40 };
    let started = Utc::now();

    // ── звонки ──
    let path = match &since {
        Some(s) => format!("/v1/calls?from={s}"),
        None => "/v1/calls".to_string(),
    };
    for c in fetch_all(&client, key, &path, max_pages).await? {
        let dir = match s_of(&c, "direction") {
            Some("inbound") => "inbound",
            Some("outbound") => "outbound",
            _ => continue,
        };
        let from = s_of(&c, "from_number").and_then(last10);
        let to = s_of(&c, "to_number").and_then(last10);
        // клиент — внешняя сторона: у входящего звонящий, у исходящего вызываемый
        let (ext, other) = if dir == "inbound" { (from, to) } else { (to, from) };
        let Some(cid) = ext.as_ref().and_then(|p| phones.get(p)).or_else(|| other.as_ref().and_then(|p| phones.get(p))).copied() else { continue };
        let (Some(id), Some(at)) = (s_of(&c, "id"), ts(&c, "started_at")) else { continue };
        let outcome = s_of(&c, "outcome").unwrap_or("unknown");
        let dur = c.get("duration_seconds").and_then(|x| x.as_i64()).map(|x| x as i32);
        let cat = c.get("category").filter(|x| x.is_object()).and_then(|x| s_of(x, "name")).map(String::from);
        let new: Option<bool> = sqlx::query_scalar(
            "INSERT INTO rx_calls (id, candidate_id, direction, outcome, started_at, duration_sec, from_number, to_number, operator_id, analysis, booked, score, category) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) \
             ON CONFLICT (id) DO UPDATE SET outcome = EXCLUDED.outcome, duration_sec = EXCLUDED.duration_sec, analysis = EXCLUDED.analysis, booked = EXCLUDED.booked, \
               score = EXCLUDED.score, category = EXCLUDED.category RETURNING (xmax = 0)",
        )
        .bind(id)
        .bind(cid)
        .bind(dir)
        .bind(outcome)
        .bind(at)
        .bind(dur)
        .bind(s_of(&c, "from_number"))
        .bind(s_of(&c, "to_number"))
        .bind(s_of(&c, "operator_id"))
        .bind(s_of(&c, "analysis"))
        .bind(c.get("booked").and_then(|b| b.as_bool()))
        .bind(c.get("score").and_then(|x| x.as_f64()))
        .bind(cat)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
        if let Some(op) = s_of(&c, "operator_id") {
            let _ = sqlx::query("INSERT INTO rx_operators (id, name) VALUES ($1, $1) ON CONFLICT DO NOTHING").bind(op).execute(db).await;
        }
        rep.calls += 1;
        let mins = dur.map(|d| format!(", {}:{:02}", d / 60, d % 60)).unwrap_or_default();
        let _ = sqlx::query(
            "INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id) VALUES ($1,'call',$2,$3,'retynex',$4) ON CONFLICT (source, external_id) WHERE external_id IS NOT NULL DO NOTHING",
        )
        .bind(cid)
        .bind(format!("{} звонок — {}{}", if dir == "inbound" { "Входящий" } else { "Исходящий" }, outcome_ru(outcome), mins))
        .bind(at)
        .bind(format!("call:{id}"))
        .execute(db)
        .await;
        if new == Some(true) && outcome == "talked" && dur.unwrap_or(0) > 20 {
            crate::scenarios::stop_for(db, cid, "дозвонились (звонок в Retynex)", false).await;
        }
    }

    // ── чаты и сообщения ──
    let path = match &since {
        Some(s) => format!("/v1/chats?active_since={s}"),
        None => "/v1/chats".to_string(),
    };
    let mut chat_cand: HashMap<String, i64> = HashMap::new();
    for ch in fetch_all(&client, key, &path, max_pages).await? {
        if ch.get("is_group").and_then(|g| g.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(id) = s_of(&ch, "id") else { continue };
        let Some(cid) = s_of(&ch, "phone").and_then(last10).and_then(|p| phones.get(&p).copied()) else { continue };
        let last = ts(&ch, "last_message_at");
        let unanswered = ch.get("unanswered").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
        let channel = s_of(&ch, "channel").unwrap_or("unknown");
        let synced: Option<DateTime<Utc>> = sqlx::query_scalar(
            "INSERT INTO rx_chats (id, candidate_id, channel, phone10, title, last_message_at, unanswered) VALUES ($1,$2,$3,$4,$5,$6,$7) \
             ON CONFLICT (id) DO UPDATE SET channel = EXCLUDED.channel, title = EXCLUDED.title, last_message_at = EXCLUDED.last_message_at, unanswered = EXCLUDED.unanswered \
             RETURNING msgs_synced_at",
        )
        .bind(id)
        .bind(cid)
        .bind(channel)
        .bind(s_of(&ch, "phone").and_then(last10))
        .bind(s_of(&ch, "title"))
        .bind(last)
        .bind(unanswered)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
        rep.chats += 1;
        chat_cand.insert(id.to_string(), cid);
        let need = match (synced, last) {
            (None, _) => true,
            (Some(s), Some(l)) => l > s - chrono::Duration::minutes(2),
            _ => false,
        };
        if !need {
            continue;
        }
        let mut cursor = String::new();
        let mut inbound_new = 0;
        'pages: for _ in 0..30 {
            let mut p = format!("/v1/chats/{id}/messages?limit=100");
            if !cursor.is_empty() {
                p.push_str(&format!("&cursor={cursor}"));
            }
            let v = get(&client, key, &p).await?;
            let rows = v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            for m in &rows {
                let (Some(mid), Some(at)) = (s_of(m, "id"), ts(m, "sent_at")) else { continue };
                if let Some(s) = synced {
                    if at < s - chrono::Duration::hours(1) {
                        break 'pages;
                    }
                }
                let dir = if s_of(m, "direction") == Some("inbound") { "inbound" } else { "outbound" };
                let ins = sqlx::query(
                    "INSERT INTO rx_messages (id, chat_id, candidate_id, direction, kind, body, sent_at, delivery, is_deleted, is_edited) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) \
                     ON CONFLICT (id) DO UPDATE SET body = EXCLUDED.body, delivery = EXCLUDED.delivery, is_deleted = EXCLUDED.is_deleted, is_edited = EXCLUDED.is_edited",
                )
                .bind(mid)
                .bind(id)
                .bind(cid)
                .bind(dir)
                .bind(s_of(m, "kind"))
                .bind(s_of(m, "text"))
                .bind(at)
                .bind(m.get("delivery").and_then(|d| d.as_str()))
                .bind(m.get("is_deleted").and_then(|b| b.as_bool()).unwrap_or(false))
                .bind(m.get("is_edited").and_then(|b| b.as_bool()).unwrap_or(false))
                .execute(db)
                .await
                .map_err(|e| e.to_string())?;
                if ins.rows_affected() > 0 {
                    rep.messages += 1;
                    if dir == "inbound" && synced.map(|s| at > s).unwrap_or(false) {
                        inbound_new += 1;
                    }
                }
            }
            cursor = v.get("next_cursor").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if cursor.is_empty() || rows.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        sqlx::query("UPDATE rx_chats SET msgs_synced_at = $2 WHERE id = $1").bind(id).bind(started).execute(db).await.map_err(|e| e.to_string())?;
        // дневная сводка переписки в истории соискателя (идемпотентно, без шума по каждому сообщению)
        let _ = sqlx::query(
            "INSERT INTO activities (candidate_id, kind, body, occurred_at, source, external_id) \
             SELECT m.candidate_id, 'chat', 'Переписка: исходящих ' || count(*) FILTER (WHERE m.direction = 'outbound') || ', входящих ' || count(*) FILTER (WHERE m.direction = 'inbound'), \
                    max(m.sent_at), 'retynex', 'chat:' || m.chat_id || ':' || to_char(date_trunc('day', m.sent_at), 'YYYY-MM-DD') \
             FROM rx_messages m WHERE m.chat_id = $1 GROUP BY m.candidate_id, m.chat_id, date_trunc('day', m.sent_at) \
             ON CONFLICT (source, external_id) WHERE external_id IS NOT NULL DO UPDATE SET body = EXCLUDED.body, occurred_at = EXCLUDED.occurred_at",
        )
        .bind(id)
        .execute(db)
        .await;
        if inbound_new > 0 {
            crate::scenarios::stop_for(db, cid, "кандидат ответил в чате", true).await;
        }
    }

    // ── разборы диалогов (AI-оценка, следующий шаг) ──
    if !chat_cand.is_empty() || full {
        let known: Vec<(String, i64)> = sqlx::query_as("SELECT id, candidate_id FROM rx_chats").fetch_all(db).await.map_err(|e| e.to_string())?;
        let known: HashMap<String, i64> = known.into_iter().collect();
        let path = match &since {
            Some(s) => format!("/v1/dialogs?from={s}"),
            None => "/v1/dialogs".to_string(),
        };
        for d in fetch_all(&client, key, &path, max_pages).await? {
            let (Some(id), Some(chat)) = (s_of(&d, "id"), s_of(&d, "chat_id")) else { continue };
            let Some(cid) = known.get(chat).copied() else { continue };
            let op = d.get("operator").filter(|o| o.is_object());
            let op_id = op.and_then(|o| s_of(o, "id"));
            let op_name = op.and_then(|o| s_of(o, "name"));
            if let (Some(i), Some(n)) = (op_id, op_name) {
                let _ = sqlx::query("INSERT INTO rx_operators (id, name) VALUES ($1,$2) ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name").bind(i).bind(n).execute(db).await;
            }
            let gi = |k: &str| d.get(k).and_then(|x| x.as_i64()).map(|x| x as i32);
            sqlx::query(
                "INSERT INTO rx_dialogs (id, candidate_id, chat_id, started_at, ended_at, state, needs_attention, deal_probability, operator_score, quality_score, intent, conclusion, next_action, messages, category, operator_id, operator_name) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) \
                 ON CONFLICT (id) DO UPDATE SET ended_at = EXCLUDED.ended_at, state = EXCLUDED.state, needs_attention = EXCLUDED.needs_attention, deal_probability = EXCLUDED.deal_probability, \
                   operator_score = EXCLUDED.operator_score, quality_score = EXCLUDED.quality_score, intent = EXCLUDED.intent, conclusion = EXCLUDED.conclusion, next_action = EXCLUDED.next_action, \
                   messages = EXCLUDED.messages, category = EXCLUDED.category, operator_id = EXCLUDED.operator_id, operator_name = EXCLUDED.operator_name",
            )
            .bind(id)
            .bind(cid)
            .bind(chat)
            .bind(ts(&d, "started_at"))
            .bind(ts(&d, "ended_at"))
            .bind(s_of(&d, "state"))
            .bind(d.get("needs_attention").and_then(|b| b.as_bool()).unwrap_or(false))
            .bind(gi("deal_probability"))
            .bind(gi("operator_score"))
            .bind(gi("quality_score"))
            .bind(s_of(&d, "intent"))
            .bind(s_of(&d, "conclusion"))
            .bind(s_of(&d, "next_action"))
            .bind(gi("messages"))
            .bind(d.get("category").filter(|x| x.is_object()).and_then(|x| s_of(x, "name")))
            .bind(op_id)
            .bind(op_name)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            rep.dialogs += 1;
        }
    }

    if full {
        sqlx::query("UPDATE candidates SET rx_checked_at = $1 WHERE phone10 IS NOT NULL AND rx_checked_at IS NULL").bind(started).execute(db).await.map_err(|e| e.to_string())?;
        set_state(db, "last_full_at", &started.to_rfc3339()).await;
    }
    set_state(db, "last_sync_at", &started.to_rfc3339()).await;
    Ok(rep)
}

/// Расшифровка звонка: из кэша, иначе из API (нужно право calls:transcript). Персональные данные — кэш только в нашей БД.
pub async fn transcript(db: &PgPool, call_id: &str) -> Result<String, String> {
    let row: Option<Option<String>> = sqlx::query_scalar("SELECT transcript FROM rx_calls WHERE id = $1").bind(call_id).fetch_optional(db).await.map_err(|e| e.to_string())?;
    let Some(cached) = row else { return Err("Звонок не найден".into()) };
    if let Some(t) = cached.filter(|t| !t.is_empty()) {
        return Ok(t);
    }
    let Some(key) = api_key() else { return Err("Расшифровка недоступна: Retynex не подключён".into()) };
    let client = reqwest::Client::builder().timeout(Duration::from_secs(40)).build().map_err(|e| e.to_string())?;
    let v = get(&client, &key, &format!("/v1/calls/{call_id}/transcript")).await?;
    let mut text = String::new();
    if let Some(segs) = v.get("segments").and_then(|s| s.as_array()) {
        for s in segs {
            let who = match s_of(s, "speaker") {
                Some("operator") => "Сотрудник",
                Some("client") => "Кандидат",
                _ => "—",
            };
            text.push_str(&format!("{who}: {}\n", s_of(s, "text").unwrap_or("")));
        }
    }
    if text.is_empty() {
        text = s_of(&v, "text").unwrap_or("Расшифровки нет").to_string();
    }
    let _ = sqlx::query("UPDATE rx_calls SET transcript = $2 WHERE id = $1").bind(call_id).bind(&text).execute(db).await;
    Ok(text)
}

/// Фоновая синхронизация: раз в 5 минут и по кнопке. Полный проход — когда появились соискатели, которых ещё не искали в Retynex.
pub fn spawn(s: S) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if let Some(key) = api_key() {
                let unchecked: i64 = sqlx::query_scalar("SELECT count(*) FROM candidates WHERE phone10 IS NOT NULL AND rx_checked_at IS NULL").fetch_one(&s.db).await.unwrap_or(0);
                let forced = get_state(&s.db, "force_full").await.as_deref() == Some("1");
                let last_full: Option<DateTime<Utc>> = get_state(&s.db, "last_full_at").await.and_then(|v| DateTime::parse_from_rfc3339(&v).ok()).map(|d| d.with_timezone(&Utc));
                let full = forced || (unchecked > 0 && last_full.map(|d| Utc::now() - d > chrono::Duration::minutes(15)).unwrap_or(true));
                set_state(&s.db, "busy", "1").await;
                match sync_once(&s.db, &key, full).await {
                    Ok(r) => {
                        tracing::info!("retynex: звонков {}, чатов {}, сообщений {}, диалогов {}{}", r.calls, r.chats, r.messages, r.dialogs, if full { " (полный проход)" } else { "" });
                        set_state(&s.db, "last_error", "").await;
                    }
                    Err(e) => {
                        tracing::warn!("retynex: {e}");
                        set_state(&s.db, "last_error", &e).await;
                    }
                }
                set_state(&s.db, "force_full", "0").await;
                set_state(&s.db, "busy", "0").await;
            }
            let s2: Arc<crate::AppState> = s.clone();
            tokio::select! {
                _ = s2.rx_notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(300)) => {}
            }
        }
    });
}
