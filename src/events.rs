//! Исходящие вебхуки: HireFlow сообщает внешним системам (например, Retynex) о событиях.
//! Тело — JSON `{event, at, data}`, подпись — заголовок `X-HireFlow-Signature: sha256=<hmac-sha256(body, secret)>`.

use std::sync::OnceLock;
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;

pub const EVENTS: &[(&str, &str)] = &[
    ("candidate.created", "Новый соискатель в базе"),
    ("application.created", "Соискатель добавлен в вакансию / новый отклик"),
    ("candidate.status_changed", "Изменён статус соискателя"),
    ("candidate.updated", "Изменены данные соискателя"),
    ("activity.created", "Новая запись в истории (звонок, переписка, заметка)"),
    ("interview.created", "Назначено собеседование"),
    ("interview.status_changed", "Изменён статус собеседования"),
    ("offer.created", "Создан оффер"),
    ("offer.status_changed", "Изменён статус оффера"),
];

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().timeout(Duration::from_secs(10)).build().expect("http client"))
}

pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(body);
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn candidate_payload(db: &PgPool, cid: i64) -> Value {
    let r: Option<(String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT c.full_name, c.phone, c.email, c.telegram, c.city, c.job_title, c.source, s.name \
             FROM candidates c LEFT JOIN statuses s ON s.id = c.status_id WHERE c.id = $1",
        )
        .bind(cid)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    match r {
        Some((name, phone, email, telegram, city, job, source, status)) => json!({
            "id": cid, "full_name": name, "phone": phone, "email": email, "telegram": telegram,
            "city": city, "job_title": job, "source": source, "status": status,
        }),
        None => json!({ "id": cid }),
    }
}

async fn status_name(db: &PgPool, id: Option<i64>) -> Option<String> {
    let id = id?;
    sqlx::query_scalar("SELECT name FROM statuses WHERE id = $1").bind(id).fetch_optional(db).await.ok().flatten()
}

pub fn spawn(db: &PgPool, event: &'static str, build: impl std::future::Future<Output = Value> + Send + 'static) {
    let db = db.clone();
    tokio::spawn(async move {
        // быстрый выход, если вебхуков нет
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM webhooks WHERE active AND (cardinality(events) = 0 OR $1 = ANY(events))")
            .bind(event)
            .fetch_one(&db)
            .await
            .unwrap_or(0);
        if n == 0 {
            return;
        }
        let data = build.await;
        deliver(&db, event, data, None).await;
    });
}

pub fn candidate_created(db: &PgPool, cid: i64) {
    let d = db.clone();
    spawn(db, "candidate.created", async move { json!({ "candidate": candidate_payload(&d, cid).await }) });
}

pub fn application_created(db: &PgPool, cid: i64, app_id: i64, vid: i64) {
    let d = db.clone();
    spawn(db, "application.created", async move {
        let title: Option<String> = sqlx::query_scalar("SELECT title FROM vacancies WHERE id = $1").bind(vid).fetch_optional(&d).await.ok().flatten();
        json!({ "application_id": app_id, "vacancy": { "id": vid, "title": title }, "candidate": candidate_payload(&d, cid).await })
    });
}

pub fn status_changed(db: &PgPool, cid: i64, app_id: Option<i64>, vid: Option<i64>, from: Option<i64>, to: Option<i64>) {
    let d = db.clone();
    spawn(db, "candidate.status_changed", async move {
        json!({
            "application_id": app_id, "vacancy_id": vid,
            "from": status_name(&d, from).await.unwrap_or_else(|| "Новый".into()),
            "to": status_name(&d, to).await.unwrap_or_else(|| "Новый".into()),
            "to_status_id": to,
            "candidate": candidate_payload(&d, cid).await,
        })
    });
}

/// Рассылает событие подходящим вебхукам; `only` — один конкретный (кнопка «Проверить»).
pub async fn deliver(db: &PgPool, event: &str, data: Value, only: Option<i64>) -> Vec<(i64, Option<i32>, Option<String>)> {
    let hooks: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, url, secret FROM webhooks WHERE active AND ($2::bigint IS NULL OR id = $2) \
         AND ($2::bigint IS NOT NULL OR cardinality(events) = 0 OR $1 = ANY(events))",
    )
    .bind(event)
    .bind(only)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let body = json!({ "event": event, "at": chrono::Utc::now().to_rfc3339(), "data": data }).to_string();
    let mut out = Vec::new();
    for (id, url, secret) in hooks {
        let res = client()
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", "HireFlow-Webhook/1")
            .header("X-HireFlow-Event", event)
            .header("X-HireFlow-Signature", format!("sha256={}", sign(&secret, body.as_bytes())))
            .body(body.clone())
            .send()
            .await;
        let (status, err) = match res {
            Ok(r) => {
                let c = r.status().as_u16() as i32;
                (Some(c), if r.status().is_success() { None } else { Some(format!("HTTP {c}")) })
            }
            Err(e) => (None, Some(e.to_string().chars().take(200).collect())),
        };
        let _ = sqlx::query("UPDATE webhooks SET last_status = $2, last_error = $3, last_at = now() WHERE id = $1")
            .bind(id)
            .bind(status)
            .bind(&err)
            .execute(db)
            .await;
        if err.is_some() {
            tracing::warn!("webhook {id} {event}: {:?}", err);
        }
        out.push((id, status, err));
    }
    out
}

/// Строка таблицы целиком как JSON (только для внутренних имён таблиц).
pub async fn row_json(db: &PgPool, table: &str, id: i64) -> Value {
    sqlx::query_scalar::<_, Value>(&format!("SELECT to_jsonb(t) FROM {table} t WHERE id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or(Value::Null)
}

pub fn candidate_updated(db: &PgPool, cid: i64) {
    let d = db.clone();
    spawn(db, "candidate.updated", async move { json!({ "candidate": candidate_payload(&d, cid).await }) });
}

pub fn activity_created(db: &PgPool, id: i64) {
    let d = db.clone();
    spawn(db, "activity.created", async move { json!({ "activity": row_json(&d, "activities", id).await }) });
}

pub fn interview_created(db: &PgPool, id: i64) {
    let d = db.clone();
    spawn(db, "interview.created", async move { json!({ "interview": row_json(&d, "interviews", id).await }) });
}

pub fn interview_status_changed(db: &PgPool, id: i64) {
    let d = db.clone();
    spawn(db, "interview.status_changed", async move { json!({ "interview": row_json(&d, "interviews", id).await }) });
}

pub fn offer_created(db: &PgPool, id: i64) {
    let d = db.clone();
    spawn(db, "offer.created", async move { json!({ "offer": row_json(&d, "offers", id).await }) });
}

pub fn offer_status_changed(db: &PgPool, id: i64) {
    let d = db.clone();
    spawn(db, "offer.status_changed", async move { json!({ "offer": row_json(&d, "offers", id).await }) });
}
