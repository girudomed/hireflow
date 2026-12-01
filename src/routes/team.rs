use axum::extract::{Path, State};
use axum::response::{Html, Redirect};
use axum::Form;
use minijinja::context;
use serde::{Deserialize, Serialize};

use crate::auth::{hash_password, User};
use crate::error::{AppError, Res};
use crate::routes::render;
use crate::S;

#[derive(Serialize, sqlx::FromRow)]
struct Member {
    id: i64,
    email: String,
    name: String,
    role: String,
    active: bool,
    totp_enabled: bool,
}

async fn show(s: &S, user: User, error: Option<String>, ok: Option<String>) -> Res<Html<String>> {
    let members: Vec<Member> = sqlx::query_as("SELECT id, email, name, role, active, totp_enabled FROM users ORDER BY active DESC, name")
        .fetch_all(&s.db)
        .await?;
    render(s, "team.html", context! { user, nav => "team", members, error, ok })
}

pub async fn page(State(s): State<S>, user: User) -> Res<Html<String>> {
    show(&s, user, None, None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewUser {
    name: String,
    email: String,
    password: String,
    role: String,
}

async fn hash(pw: String) -> Res<String> {
    Ok(tokio::task::spawn_blocking(move || hash_password(&pw)).await??)
}

pub async fn create(State(s): State<S>, user: User, Form(f): Form<NewUser>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let email = f.email.trim().to_lowercase();
    if f.name.trim().is_empty() || !email.contains('@') {
        return show(&s, user, Some("Заполните имя и email".into()), None).await;
    }
    if let Some(m) = crate::routes::profile::weak_password(&f.password) {
        return show(&s, user, Some(m.into()), None).await;
    }
    let role = match f.role.as_str() { "admin" => "admin", "viewer" => "viewer", _ => "recruiter" };
    let h = hash(f.password).await?;
    let res = sqlx::query("INSERT INTO users (email, name, password_hash, role) VALUES ($1,$2,$3,$4)")
        .bind(&email)
        .bind(f.name.trim())
        .bind(h)
        .bind(role)
        .execute(&s.db)
        .await;
    match res {
        Ok(_) => {
            crate::audit::by(&s.db, &user, "user", "user", None, &format!("Создан пользователь {email} ({role})")).await;
            show(&s, user, None, Some(format!("Пользователь {email} создан"))).await
        }
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            show(&s, user, Some("Пользователь с таким email уже есть".into()), None).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn toggle(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    if id != user.id {
        sqlx::query("UPDATE users SET active = NOT active WHERE id = $1").bind(id).execute(&s.db).await?;
        crate::audit::by(&s.db, &user, "user", "user", Some(id), "Изменён доступ пользователя (вкл/выкл)").await;
        sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND NOT (SELECT active FROM users WHERE id = $1)")
            .bind(id)
            .execute(&s.db)
            .await?;
    }
    Ok(Redirect::to("/team"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Pw {
    password: String,
}

pub async fn reset_password(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<Pw>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    set_password(&s, user, id, f.password, "Пароль обновлён").await
}

pub async fn my_password(State(s): State<S>, user: User, Form(f): Form<Pw>) -> Res<Html<String>> {
    let id = user.id;
    set_password(&s, user, id, f.password, "Ваш пароль обновлён").await
}

async fn set_password(s: &S, user: User, id: i64, pw: String, msg: &str) -> Res<Html<String>> {
    if let Some(m) = crate::routes::profile::weak_password(&pw) {
        return show(s, user, Some(m.into()), None).await;
    }
    crate::audit::by(&s.db, &user, "password", "user", Some(id), if id == user.id { "Сменён собственный пароль" } else { "Администратор сменил пароль пользователя" }).await;
    let h = hash(pw).await?;
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1").bind(id).bind(h).execute(&s.db).await?;
    if id != user.id {
        // пароль чужой учётки сменён — старые входы теряют силу
        sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&s.db).await?;
    }
    show(s, user, None, Some(msg.into())).await
}

pub async fn reset_2fa(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("UPDATE users SET totp_enabled = FALSE, totp_secret = NULL, recovery_codes = '{}' WHERE id = $1").bind(id).execute(&s.db).await?;
    crate::audit::by(&s.db, &user, "2fa_off", "user", Some(id), "Администратор сбросил 2FA пользователю").await;
    Ok(Redirect::to("/team"))
}
