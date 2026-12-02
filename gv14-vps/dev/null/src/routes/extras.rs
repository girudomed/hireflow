//! Вкладки карточки кандидата: файлы, офферы, доп. поля, согласие на обработку ПДн, удаление.
use std::collections::HashMap;
use std::path::PathBuf;

use axum::extract::{Multipart, Path, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::types::Json;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::util::*;
use crate::S;

fn to(id: i64, tab: &str) -> Redirect {
    Redirect::to(&format!("/candidates/{id}?tab={tab}"))
}

// ───────── согласие на обработку персональных данных ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ConsentForm {
    action: String,
}

pub async fn consent(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<ConsentForm>) -> Res<Redirect> {
    let (value, text) = match f.action.as_str() {
        "request" => ("requested", "Запрошено согласие на обработку персональных данных"),
        "given" => ("given", "Получено согласие на обработку персональных данных"),
        _ => ("none", "Согласие на обработку персональных данных сброшено"),
    };
    sqlx::query("UPDATE candidates SET consent = $2, consent_at = CASE WHEN $2 = 'given' THEN now() ELSE NULL END, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(value)
        .execute(&s.db)
        .await?;
    funnel::log_activity(&s.db, id, None, user.id, "system", text).await?;
    Ok(to(id, "history"))
}

// ───────── удаление кандидата ─────────

pub async fn delete_candidate(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let stored: Vec<String> = sqlx::query_scalar("SELECT stored FROM files WHERE candidate_id = $1").bind(id).fetch_all(&s.db).await?;
    let who: Option<String> = sqlx::query_scalar("SELECT full_name FROM candidates WHERE id = $1").bind(id).fetch_optional(&s.db).await?;
    sqlx::query("DELETE FROM candidates WHERE id = $1").bind(id).execute(&s.db).await?;
    crate::audit::by(&s.db, &user, "candidate_delete", "candidate", Some(id), &format!("Удалён соискатель «{}» вместе с историей и файлами", who.unwrap_or_default())).await;
    for name in stored {
        let _ = tokio::fs::remove_file(upload_dir().join(name)).await;
    }
    Ok(Redirect::to("/candidates"))
}

// ───────── дополнительные поля ─────────

pub async fn save_custom(State(s): State<S>, _user: User, Path(id): Path<i64>, Form(f): Form<HashMap<String, String>>) -> Res<Redirect> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM custom_fields").fetch_all(&s.db).await?;
    let mut map: HashMap<String, String> = HashMap::new();
    for fid in ids {
        if let Some(v) = f.get(&format!("cf_{fid}")).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            map.insert(fid.to_string(), v);
        }
    }
    sqlx::query("UPDATE candidates SET custom = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(Json(map))
        .execute(&s.db)
        .await?;
    Ok(to(id, "fields"))
}

// ───────── файлы ─────────

pub fn upload_dir() -> PathBuf {
    PathBuf::from(std::env::var("UPLOAD_DIR").unwrap_or_else(|_| "uploads".into()))
}

fn clean_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let name: String = base.chars().filter(|c| !c.is_control()).take(200).collect();
    if name.is_empty() { "file".into() } else { name }
}

pub fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

pub async fn upload(State(s): State<S>, user: User, Path(id): Path<i64>, mut mp: Multipart) -> Res<Redirect> {
    tokio::fs::create_dir_all(upload_dir()).await?;
    while let Some(field) = mp.next_field().await.map_err(|e| anyhow::anyhow!("multipart: {e}"))? {
        if field.name() != Some("file") {
            continue;
        }
        let name = clean_name(field.file_name().unwrap_or("file"));
        let mime = field.content_type().map(|m| m.to_string());
        let data = field.bytes().await.map_err(|e| anyhow::anyhow!("multipart: {e}"))?;
        if data.is_empty() {
            continue;
        }
        crate::ops::store_file(&s.db, id, Some(user.id), &name, mime, &data).await?;
    }
    Ok(to(id, "files"))
}

pub async fn download(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Response> {
    let row: Option<(String, String, i64)> = sqlx::query_as("SELECT name, stored, candidate_id FROM files WHERE id = $1").bind(id).fetch_optional(&s.db).await?;
    let (name, stored, cid) = row.ok_or_else(AppError::not_found)?;
    crate::audit::by(&s.db, &user, "file_download", "candidate", Some(cid), &format!("Скачан файл «{name}»")).await;
    let data = tokio::fs::read(upload_dir().join(&stored)).await.map_err(|_| AppError::not_found())?;
    let disp = format!("attachment; filename=\"file\"; filename*=UTF-8''{}", pct(&name));
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_str(&disp).map_err(|e| anyhow::anyhow!("{e}"))?),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        data,
    )
        .into_response())
}

pub async fn delete_file(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    let row: Option<(i64, String)> = sqlx::query_as("DELETE FROM files WHERE id = $1 RETURNING candidate_id, stored")
        .bind(id)
        .fetch_optional(&s.db)
        .await?;
    let (cid, stored) = row.ok_or_else(AppError::not_found)?;
    crate::audit::by(&s.db, &user, "file_delete", "candidate", Some(cid), "Удалён файл соискателя").await;
    let _ = tokio::fs::remove_file(upload_dir().join(stored)).await;
    Ok(to(cid, "files"))
}

// ───────── офферы ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OfferForm {
    position: String,
    #[serde(deserialize_with = "opt_i32")]
    salary: Option<i32>,
    start_date: String,
    status: String,
    comment: String,
    #[serde(deserialize_with = "opt_i64")]
    vacancy_id: Option<i64>,
}

fn offer_status(s: &str) -> &str {
    match s {
        "sent" | "accepted" | "declined" => s,
        _ => "draft",
    }
}

pub async fn create_offer(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<OfferForm>) -> Res<Redirect> {
    let Some(position) = nonempty(&f.position) else { return Ok(to(id, "offers")) };
    let status = offer_status(&f.status);
    crate::ops::create_offer(
        &s.db, Some(user.id), id, f.vacancy_id, &position, f.salary,
        NaiveDate::parse_from_str(f.start_date.trim(), "%Y-%m-%d").ok(), status, nonempty(&f.comment),
    )
    .await?;
    Ok(to(id, "offers"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OfferStatus {
    status: String,
}

pub async fn offer_set_status(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<OfferStatus>) -> Res<Redirect> {
    let status = offer_status(&f.status);
    let cid = crate::ops::set_offer_status(&s.db, Some(user.id), id, status).await?.ok_or_else(AppError::not_found)?;
    Ok(to(cid, "offers"))
}

/// Принятый оффер переводит кандидата в статус с признаком «нанят».
pub async fn delete_offer(State(s): State<S>, _user: User, Path(id): Path<i64>) -> Res<Redirect> {
    let cid: Option<i64> = sqlx::query_scalar("DELETE FROM offers WHERE id = $1 RETURNING candidate_id").bind(id).fetch_optional(&s.db).await?;
    Ok(to(cid.ok_or_else(AppError::not_found)?, "offers"))
}
