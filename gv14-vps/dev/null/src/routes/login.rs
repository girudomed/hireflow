use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use minijinja::context;
use serde::Deserialize;

use crate::audit;
use crate::auth::{new_token, verify_password};
use crate::error::Res;
use crate::routes::render;
use crate::security::client_ip;
use crate::totp;
use crate::S;

pub async fn page(State(s): State<S>) -> Res<Response> {
    Ok(render(&s, "login.html", context! { error => false })?.into_response())
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

fn cookie(name: &'static str, value: String, max_age: time::Duration) -> Cookie<'static> {
    let secure = std::env::var("COOKIE_SECURE").as_deref() == Ok("1");
    Cookie::build((name, value)).path("/").http_only(true).secure(secure).same_site(SameSite::Lax).max_age(max_age).build()
}

/// Создаёт сессию и отправляет в приложение.
async fn start_session(s: &S, jar: CookieJar, headers: &HeaderMap, uid: i64, name: &str) -> Res<Response> {
    let token = new_token();
    let ua: String = headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").chars().take(200).collect();
    let ip = client_ip(headers);
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at, ip, ua) VALUES ($1, $2, now() + interval '30 days', $3, $4)")
        .bind(&token)
        .bind(uid)
        .bind(&ip)
        .bind(ua)
        .execute(&s.db)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE expires_at < now()").execute(&s.db).await?;
    // не больше 10 одновременных входов на пользователя: самые старые завершаются
    sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token NOT IN (SELECT token FROM sessions WHERE user_id = $1 ORDER BY last_seen DESC LIMIT 10)")
        .bind(uid)
        .execute(&s.db)
        .await?;
    sqlx::query("DELETE FROM pending_2fa WHERE expires_at < now()").execute(&s.db).await?;
    sqlx::query("UPDATE users SET last_login_at = now() WHERE id = $1").bind(uid).execute(&s.db).await?;
    audit::log(&s.db, Some(uid), name, &ip, "login", "user", Some(uid), "Вход в систему").await;
    Ok((jar.add(cookie("sid", token, time::Duration::days(30))).remove(Cookie::build("p2").path("/")), Redirect::to("/")).into_response())
}

pub async fn submit(State(s): State<S>, headers: HeaderMap, jar: CookieJar, Form(f): Form<LoginForm>) -> Res<Response> {
    let ip = client_ip(&headers);
    let keys = [format!("ip:{ip}"), format!("em:{}", f.email.trim().to_lowercase())];
    if s.limiter.blocked(&keys) {
        let mut r = render(&s, "login.html", context! { error => "Слишком много неудачных попыток. Подождите 15 минут.", email => f.email })?
            .into_response();
        *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        return Ok(r);
    }
    let row: Option<(i64, String, String, bool)> =
        sqlx::query_as("SELECT id, password_hash, name, totp_enabled FROM users WHERE email = $1 AND active")
            .bind(f.email.trim().to_lowercase())
            .fetch_optional(&s.db)
            .await?;

    let user = match row {
        Some((id, hash, name, totp_on)) => {
            let pw = f.password.clone();
            let ok = tokio::task::spawn_blocking(move || verify_password(&pw, &hash)).await?;
            ok.then_some((id, name, totp_on))
        }
        None => {
            // выравниваем время ответа, чтобы нельзя было перебирать существующие email
            let pw = f.password.clone();
            let _ = tokio::task::spawn_blocking(move || verify_password(&pw, "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")).await;
            None
        }
    };

    let Some((uid, name, totp_on)) = user else {
        s.limiter.fail(&keys);
        tracing::warn!("неудачный вход: {}", keys[1]);
        audit::log(&s.db, None, &f.email.trim().to_lowercase(), &ip, "login_failed", "user", None, "Неверный email или пароль").await;
        return Ok(render(&s, "login.html", context! { error => "Неверный email или пароль", email => f.email })?.into_response());
    };
    s.limiter.clear(&keys);

    if totp_on {
        let token = new_token();
        sqlx::query("INSERT INTO pending_2fa (token, user_id, expires_at) VALUES ($1, $2, now() + interval '10 minutes')")
            .bind(&token)
            .bind(uid)
            .execute(&s.db)
            .await?;
        let page = render(&s, "login_2fa.html", context! { error => false })?;
        return Ok((jar.add(cookie("p2", token, time::Duration::minutes(10))), page).into_response());
    }
    start_session(&s, jar, &headers, uid, &name).await
}

#[derive(Deserialize)]
pub struct CodeForm {
    code: String,
}

pub async fn submit_2fa(State(s): State<S>, headers: HeaderMap, jar: CookieJar, Form(f): Form<CodeForm>) -> Res<Response> {
    let Some(tok) = jar.get("p2").map(|c| c.value().to_string()) else {
        return Ok(Redirect::to("/login").into_response());
    };
    let ip = client_ip(&headers);
    let row: Option<(i64, i32)> = sqlx::query_as("SELECT user_id, tries FROM pending_2fa WHERE token = $1 AND expires_at > now()")
        .bind(&tok)
        .fetch_optional(&s.db)
        .await?;
    let Some((uid, tries)) = row else {
        return Ok((jar.remove(Cookie::build("p2").path("/")), Redirect::to("/login")).into_response());
    };
    if tries >= 5 {
        sqlx::query("DELETE FROM pending_2fa WHERE token = $1").bind(&tok).execute(&s.db).await?;
        return Ok((jar.remove(Cookie::build("p2").path("/")), Redirect::to("/login")).into_response());
    }
    let (secret, name, codes): (Option<String>, String, Vec<String>) =
        sqlx::query_as("SELECT totp_secret, name, recovery_codes FROM users WHERE id = $1 AND active").bind(uid).fetch_one(&s.db).await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut ok = secret.as_deref().map(|sec| totp::verify(sec, &f.code, now)).unwrap_or(false);
    if !ok {
        // резервный одноразовый код
        let h = totp::hash_code(&f.code);
        if codes.contains(&h) {
            sqlx::query("UPDATE users SET recovery_codes = array_remove(recovery_codes, $2) WHERE id = $1").bind(uid).bind(&h).execute(&s.db).await?;
            audit::log(&s.db, Some(uid), &name, &ip, "login", "user", Some(uid), "Вход по резервному коду 2FA").await;
            ok = true;
        }
    }
    if !ok {
        sqlx::query("UPDATE pending_2fa SET tries = tries + 1 WHERE token = $1").bind(&tok).execute(&s.db).await?;
        audit::log(&s.db, Some(uid), &name, &ip, "login_failed", "user", Some(uid), "Неверный код 2FA").await;
        return Ok(render(&s, "login_2fa.html", context! { error => "Неверный код. Проверьте время на телефоне и попробуйте ещё раз." })?.into_response());
    }
    sqlx::query("DELETE FROM pending_2fa WHERE token = $1").bind(&tok).execute(&s.db).await?;
    start_session(&s, jar, &headers, uid, &name).await
}

pub async fn logout(State(s): State<S>, headers: HeaderMap, jar: CookieJar) -> Res<Response> {
    if let Some(c) = jar.get("sid") {
        let who: Option<(i64, String)> = sqlx::query_as("SELECT u.id, u.name FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token = $1")
            .bind(c.value())
            .fetch_optional(&s.db)
            .await?;
        if let Some((id, name)) = who {
            audit::log(&s.db, Some(id), &name, &client_ip(&headers), "logout", "user", Some(id), "Выход").await;
        }
        sqlx::query("DELETE FROM sessions WHERE token = $1").bind(c.value()).execute(&s.db).await?;
    }
    Ok((jar.remove(Cookie::build("sid").path("/")), Redirect::to("/login")).into_response())
}
