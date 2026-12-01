//! Календарь в телефоне: личная ICS-лента (собеседования и напоминания), доступ по секретной ссылке.
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

use crate::auth::User;
use crate::error::Res;
use crate::routes::back;
use crate::S;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct IcsQ {
    token: String,
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', r"\;").replace(',', "\\,").replace('\n', "\\n").replace('\r', "")
}

fn stamp(d: DateTime<Utc>) -> String {
    d.format("%Y%m%dT%H%M%SZ").to_string()
}

/// Свёртка длинных строк по 75 байт (RFC 5545).
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for ch in line.chars() {
        let l = ch.len_utf8();
        if count + l > 74 {
            out.push_str("\r\n ");
            count = 1;
        }
        out.push(ch);
        count += l;
    }
    out
}

pub async fn ics(State(s): State<S>, Query(q): Query<IcsQ>) -> Res<Response> {
    if q.token.len() < 32 {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some((uid, name)): Option<(i64, String)> = sqlx::query_as("SELECT id, name FROM users WHERE ics_token = $1 AND active").bind(&q.token).fetch_optional(&s.db).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let from = Utc::now() - Duration::days(14);
    let to = Utc::now() + Duration::days(120);
    let ivs: Vec<(i64, DateTime<Utc>, i32, String, Option<String>, String, String, Option<String>)> = sqlx::query_as(
        "SELECT i.id, i.scheduled_at, i.duration_min, i.status, i.location, c.full_name, i.kind, v.title FROM interviews i JOIN candidates c ON c.id = i.candidate_id LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         WHERE (i.interviewer_id = $1 OR i.created_by = $1) AND i.scheduled_at BETWEEN $2 AND $3 AND i.status <> 'cancelled' ORDER BY i.scheduled_at",
    )
    .bind(uid)
    .bind(from)
    .bind(to)
    .fetch_all(&s.db)
    .await?;
    let tasks: Vec<(i64, DateTime<Utc>, String, String, Option<String>, i32)> = sqlx::query_as(
        "SELECT t.id, t.due_at, t.title, t.kind, c.full_name, t.duration_min FROM tasks t LEFT JOIN candidates c ON c.id = t.candidate_id \
         WHERE t.assignee_id = $1 AND NOT t.done AND t.due_at BETWEEN $2 AND $3 ORDER BY t.due_at",
    )
    .bind(uid)
    .bind(from)
    .bind(to)
    .fetch_all(&s.db)
    .await?;
    let mut o = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//HireFlow//RU".into(),
        "CALSCALE:GREGORIAN".into(),
        "METHOD:PUBLISH".into(),
        format!("X-WR-CALNAME:HireFlow · {}", esc(&name)),
        "REFRESH-INTERVAL;VALUE=DURATION:PT15M".into(),
    ];
    for (id, at, dur, status, loc, cand, kind, vac) in ivs {
        let st = match status.as_str() {
            "confirmed" | "done" => "CONFIRMED",
            _ => "TENTATIVE",
        };
        let mark = match status.as_str() {
            "confirmed" => "✓ ",
            "done" => "✓ ",
            "no_show" => "✕ ",
            _ => "",
        };
        o.push("BEGIN:VEVENT".into());
        o.push(format!("UID:iv-{id}@hireflow"));
        o.push(format!("DTSTAMP:{}", stamp(Utc::now())));
        o.push(format!("DTSTART:{}", stamp(at)));
        o.push(format!("DTEND:{}", stamp(at + Duration::minutes(dur as i64))));
        o.push(fold(&format!("SUMMARY:{}Собеседование: {}", mark, esc(&cand))));
        if let Some(l) = loc.filter(|l| !l.is_empty()) {
            o.push(fold(&format!("LOCATION:{}", esc(&l))));
        }
        o.push(fold(&format!("DESCRIPTION:{}", esc(&format!("{}{}", vac.map(|v| format!("{v}. ")).unwrap_or_default(), kind)))));
        o.push(format!("STATUS:{st}"));
        o.push("BEGIN:VALARM".into());
        o.push("ACTION:DISPLAY".into());
        o.push("DESCRIPTION:Собеседование через час".into());
        o.push("TRIGGER:-PT1H".into());
        o.push("END:VALARM".into());
        o.push("END:VEVENT".into());
    }
    for (id, at, title, kind, cand, dur) in tasks {
        let icon = match kind.as_str() {
            "call" => "☎ ",
            "message" => "✉ ",
            _ => "",
        };
        o.push("BEGIN:VEVENT".into());
        o.push(format!("UID:task-{id}@hireflow"));
        o.push(format!("DTSTAMP:{}", stamp(Utc::now())));
        o.push(format!("DTSTART:{}", stamp(at)));
        o.push(format!("DTEND:{}", stamp(at + Duration::minutes(dur.max(5) as i64))));
        o.push(fold(&format!("SUMMARY:{}{}{}", icon, esc(&title), cand.map(|c| format!(" — {}", esc(&c))).unwrap_or_default())));
        o.push("BEGIN:VALARM".into());
        o.push("ACTION:DISPLAY".into());
        o.push("DESCRIPTION:Напоминание".into());
        o.push("TRIGGER:-PT10M".into());
        o.push("END:VALARM".into());
        o.push("END:VEVENT".into());
    }
    o.push("END:VCALENDAR".into());
    let body = o.join("\r\n") + "\r\n";
    let mut res = body.into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/calendar; charset=utf-8"));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

pub async fn regenerate(State(s): State<S>, user: User, headers: HeaderMap) -> Res<Redirect> {
    sqlx::query("UPDATE users SET ics_token = $2 WHERE id = $1").bind(user.id).bind(crate::auth::new_token()).execute(&s.db).await?;
    Ok(back(&headers, "/profile"))
}

/// Токен ленты пользователя (создаётся при первом обращении).
pub async fn token_for(s: &S, uid: i64) -> anyhow::Result<String> {
    if let Some(t) = sqlx::query_scalar::<_, Option<String>>("SELECT ics_token FROM users WHERE id = $1").bind(uid).fetch_one(&s.db).await? {
        return Ok(t);
    }
    let t = crate::auth::new_token();
    sqlx::query("UPDATE users SET ics_token = $2 WHERE id = $1 AND ics_token IS NULL").bind(uid).bind(&t).execute(&s.db).await?;
    Ok(sqlx::query_scalar("SELECT ics_token FROM users WHERE id = $1").bind(uid).fetch_one(&s.db).await?)
}
