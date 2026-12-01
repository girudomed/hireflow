//! Оценка кандидата: звёзды рейтинга и структурные оценки (scorecard) по критериям.
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use serde::Deserialize;

use crate::audit;
use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::back;
use crate::util::{nonempty, opt_i64};
use crate::S;

pub const CRITERIA: &[(&str, &str)] = &[
    ("skills", "Профессиональные навыки"),
    ("experience", "Релевантный опыт"),
    ("communication", "Коммуникация"),
    ("motivation", "Мотивация"),
    ("fit", "Соответствие команде"),
];

pub const RECOMMENDATIONS: &[(&str, &str)] =
    &[("strong_yes", "Однозначно брать"), ("yes", "Скорее да"), ("no", "Скорее нет"), ("strong_no", "Точно нет")];

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RatingForm {
    rating: i32,
}

pub async fn set_rating(State(s): State<S>, _user: User, Path(id): Path<i64>, headers: HeaderMap, Form(f): Form<RatingForm>) -> Res<Response> {
    sqlx::query("UPDATE candidates SET rating = $2, updated_at = now() WHERE id = $1").bind(id).bind(f.rating.clamp(0, 5)).execute(&s.db).await?;
    if headers.contains_key("hx-request") {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(back(&headers, &format!("/candidates/{id}")).into_response())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ScoreForm {
    recommendation: String,
    comment: String,
    #[serde(deserialize_with = "opt_i64")]
    vacancy_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    c_skills: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    c_experience: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    c_communication: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    c_motivation: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    c_fit: Option<i64>,
}

pub async fn create(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<ScoreForm>) -> Res<Redirect> {
    if !RECOMMENDATIONS.iter().any(|(k, _)| *k == f.recommendation) {
        return Ok(Redirect::to(&format!("/candidates/{id}?tab=scores")));
    }
    let mut crit = serde_json::Map::new();
    for (k, v) in [("skills", f.c_skills), ("experience", f.c_experience), ("communication", f.c_communication), ("motivation", f.c_motivation), ("fit", f.c_fit)] {
        if let Some(v) = v.filter(|v| (1..=5).contains(v)) {
            crit.insert(k.into(), serde_json::json!(v));
        }
    }
    let sc_id: i64 = sqlx::query_scalar(
        "INSERT INTO scorecards (candidate_id, vacancy_id, user_id, recommendation, criteria, comment) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(id)
    .bind(f.vacancy_id)
    .bind(user.id)
    .bind(&f.recommendation)
    .bind(serde_json::Value::Object(crit))
    .bind(nonempty(&f.comment).unwrap_or_default())
    .fetch_one(&s.db)
    .await?;
    let label = RECOMMENDATIONS.iter().find(|(k, _)| *k == f.recommendation).map(|(_, l)| *l).unwrap_or("");
    crate::funnel::log_activity(&s.db, id, None, user.id, "note", &format!("Оценка: {label}{}", nonempty(&f.comment).map(|c| format!(". {c}")).unwrap_or_default())).await?;
    audit::by(&s.db, &user, "scorecard", "candidate", Some(id), &format!("Оценка #{sc_id}: {label}")).await;
    Ok(Redirect::to(&format!("/candidates/{id}?tab=scores")))
}

pub async fn delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    let row: Option<(i64, Option<i64>)> = sqlx::query_as("SELECT candidate_id, user_id FROM scorecards WHERE id = $1").bind(id).fetch_optional(&s.db).await?;
    let Some((cid, author)) = row else { return Err(AppError::not_found()) };
    if !user.is_admin() && author != Some(user.id) {
        return Err(AppError::forbidden());
    }
    sqlx::query("DELETE FROM scorecards WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to(&format!("/candidates/{cid}?tab=scores")))
}
