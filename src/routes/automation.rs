//! Настройки → Автоматизации (только администратор).
use axum::extract::{Path, State};
use axum::response::{Html, Redirect};
use axum::Form;
use minijinja::context;
use serde::{Deserialize, Serialize};

use crate::audit;
use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::{load_statuses, render};
use crate::util::{nonempty, opt_i32, opt_i64};
use crate::S;

#[derive(Serialize, sqlx::FromRow)]
struct Row {
    id: i64,
    name: String,
    status_id: i64,
    status_name: String,
    status_color: String,
    action: String,
    title: String,
    due_hours: i32,
    active: bool,
    runs: i32,
}

pub async fn page(State(s): State<S>, user: User) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.id, a.name, a.status_id, st.name AS status_name, st.color AS status_color, a.action, a.title, a.due_hours, a.active, a.runs \
         FROM automations a JOIN statuses st ON st.id = a.status_id ORDER BY a.id",
    )
    .fetch_all(&s.db)
    .await?;
    let statuses = load_statuses(&s.db).await?;
    render(&s, "settings_automations.html", context! { user, nav => "settings", tab => "automations", rows, statuses })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewRule {
    name: String,
    #[serde(deserialize_with = "opt_i64")]
    status_id: Option<i64>,
    action: String,
    title: String,
    #[serde(deserialize_with = "opt_i32")]
    due_hours: Option<i32>,
}

pub async fn create(State(s): State<S>, user: User, Form(f): Form<NewRule>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let action = match f.action.as_str() { "note" => "note", "assign_me" => "assign_me", _ => "task" };
    let (Some(st), true) = (f.status_id, !f.name.trim().is_empty()) else { return Ok(Redirect::to("/settings/automations")) };
    let id: i64 = sqlx::query_scalar("INSERT INTO automations (name, status_id, action, title, due_hours) VALUES ($1,$2,$3,$4,$5) RETURNING id")
        .bind(f.name.trim())
        .bind(st)
        .bind(action)
        .bind(nonempty(&f.title).unwrap_or_default())
        .bind(f.due_hours.unwrap_or(24).clamp(0, 24 * 90))
        .fetch_one(&s.db)
        .await?;
    audit::by(&s.db, &user, "automation", "automation", Some(id), &format!("Создана автоматизация «{}»", f.name.trim())).await;
    Ok(Redirect::to("/settings/automations"))
}

pub async fn toggle(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("UPDATE automations SET active = NOT active WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/automations"))
}

pub async fn delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("DELETE FROM automations WHERE id = $1").bind(id).execute(&s.db).await?;
    audit::by(&s.db, &user, "automation", "automation", Some(id), "Удалена автоматизация").await;
    Ok(Redirect::to("/settings/automations"))
}
