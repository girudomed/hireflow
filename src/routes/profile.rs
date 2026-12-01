//! Профиль: пароль, двухфакторная защита (TOTP), активные сессии.
use axum::extract::State;
use axum::response::{Html, Redirect};
use axum::Form;
use axum_extra::extract::cookie::CookieJar;
use chrono::{DateTime, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};

use crate::audit;
use crate::auth::{hash_password, verify_password, User};
use crate::error::Res;
use crate::routes::render;
use crate::totp;
use crate::S;

#[derive(Serialize, sqlx::FromRow)]
struct Me {
    name: String,
    email: String,
    role: String,
    totp_enabled: bool,
    last_login_at: Option<DateTime<Utc>>,
    pw_changed_at: DateTime<Utc>,
    codes_left: i32,
}

#[derive(Serialize, sqlx::FromRow)]
struct Sess {
    token: String,
    ip: Option<String>,
    ua: Option<String>,
    created_at: DateTime<Utc>,
    last_seen: DateTime<Utc>,
}

#[derive(Serialize)]
struct Setup {
    secret: String,
    qr: String,
    uri: String,
}

/// Проверка пароля на очевидную слабость.
pub fn weak_password(pw: &str) -> Option<&'static str> {
    if pw.chars().count() < 10 {
        return Some("Пароль — минимум 10 символов");
    }
    let l = pw.to_lowercase();
    if ["password", "12345678", "qwerty", "hireflow", "йцукен", "пароль"].iter().any(|w| l.contains(w)) {
        return Some("Слишком простой пароль — не используйте очевидные слова и последовательности");
    }
    let kinds = [pw.chars().any(|c| c.is_lowercase()), pw.chars().any(|c| c.is_uppercase()), pw.chars().any(|c| c.is_ascii_digit()), pw.chars().any(|c| !c.is_alphanumeric())];
    if kinds.iter().filter(|b| **b).count() < 2 {
        return Some("Добавьте в пароль цифры, заглавные буквы или символы");
    }
    None
}

async fn show(s: &S, user: User, jar: &CookieJar, setup: Option<Setup>, recovery: Option<Vec<String>>, error: Option<String>, ok: Option<String>) -> Res<Html<String>> {
    let me: Me = sqlx::query_as(
        "SELECT name, email, role, totp_enabled, last_login_at, pw_changed_at, cardinality(recovery_codes) AS codes_left FROM users WHERE id = $1",
    )
    .bind(user.id)
    .fetch_one(&s.db)
    .await?;
    let sessions: Vec<Sess> = sqlx::query_as("SELECT token, ip, ua, created_at, last_seen FROM sessions WHERE user_id = $1 AND expires_at > now() ORDER BY last_seen DESC")
        .bind(user.id)
        .fetch_all(&s.db)
        .await?;
    let cur = jar.get("sid").map(|c| c.value().to_string()).unwrap_or_default();
    let sess: Vec<serde_json::Value> = sessions
        .iter()
        .map(|x| serde_json::json!({ "id": &x.token[..12.min(x.token.len())], "current": x.token == cur, "ip": x.ip, "ua": short_ua(x.ua.as_deref().unwrap_or("")), "created_at": x.created_at, "last_seen": x.last_seen }))
        .collect();
    let ics_path = format!("/calendar.ics?token={}", crate::routes::calendar::token_for(s, user.id).await?);
    render(s, "profile.html", context! { user, nav => "profile", me, sessions => sess, setup, recovery, error, ok, ics_path })
}

fn short_ua(ua: &str) -> String {
    let os = if ua.contains("iPhone") || ua.contains("iPad") { "iOS" } else if ua.contains("Android") { "Android" } else if ua.contains("Mac OS") { "macOS" } else if ua.contains("Windows") { "Windows" } else if ua.contains("Linux") { "Linux" } else { "Устройство" };
    let br = if ua.contains("Edg/") { "Edge" } else if ua.contains("OPR/") || ua.contains("Opera") { "Opera" } else if ua.contains("YaBrowser") { "Яндекс Браузер" } else if ua.contains("Chrome/") { "Chrome" } else if ua.contains("Firefox/") { "Firefox" } else if ua.contains("Safari/") { "Safari" } else { "Браузер" };
    format!("{br} · {os}")
}

pub async fn page(State(s): State<S>, user: User, jar: CookieJar) -> Res<Html<String>> {
    show(&s, user, &jar, None, None, None, None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PwForm {
    current: String,
    new: String,
    confirm: String,
}

pub async fn password(State(s): State<S>, user: User, jar: CookieJar, Form(f): Form<PwForm>) -> Res<Html<String>> {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1").bind(user.id).fetch_one(&s.db).await?;
    let cur = f.current.clone();
    if !tokio::task::spawn_blocking(move || verify_password(&cur, &hash)).await? {
        return show(&s, user, &jar, None, None, Some("Текущий пароль указан неверно".into()), None).await;
    }
    if f.new != f.confirm {
        return show(&s, user, &jar, None, None, Some("Новый пароль и подтверждение не совпадают".into()), None).await;
    }
    if let Some(m) = weak_password(&f.new) {
        return show(&s, user, &jar, None, None, Some(m.into()), None).await;
    }
    let pw = f.new.clone();
    let h = tokio::task::spawn_blocking(move || hash_password(&pw)).await??;
    sqlx::query("UPDATE users SET password_hash = $2, pw_changed_at = now() WHERE id = $1").bind(user.id).bind(h).execute(&s.db).await?;
    // остальные устройства выходим из системы
    if let Some(c) = jar.get("sid") {
        sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token <> $2").bind(user.id).bind(c.value()).execute(&s.db).await?;
    }
    audit::by(&s.db, &user, "password", "user", Some(user.id), "Пользователь сменил пароль").await;
    show(&s, user, &jar, None, None, None, Some("Пароль изменён. На других устройствах выполнен выход.".into())).await
}

pub async fn twofa_start(State(s): State<S>, user: User, jar: CookieJar) -> Res<Html<String>> {
    let secret = totp::new_secret();
    sqlx::query("UPDATE users SET totp_secret = $2, totp_enabled = FALSE WHERE id = $1").bind(user.id).bind(&secret).execute(&s.db).await?;
    let uri = totp::uri(&secret, &user.email, "HireFlow");
    let setup = Setup { qr: totp::qr_svg(&uri), secret, uri };
    show(&s, user, &jar, Some(setup), None, None, None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct CodeForm {
    code: String,
}

pub async fn twofa_enable(State(s): State<S>, user: User, jar: CookieJar, Form(f): Form<CodeForm>) -> Res<Html<String>> {
    let secret: Option<String> = sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = $1").bind(user.id).fetch_one(&s.db).await?;
    let Some(secret) = secret else {
        return show(&s, user, &jar, None, None, Some("Сначала начните настройку".into()), None).await;
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if !totp::verify(&secret, &f.code, now) {
        let uri = totp::uri(&secret, &user.email, "HireFlow");
        let setup = Setup { qr: totp::qr_svg(&uri), secret, uri };
        return show(&s, user, &jar, Some(setup), None, Some("Код не подошёл. Проверьте время на телефоне и введите актуальный код.".into()), None).await;
    }
    let codes = totp::recovery_codes(8);
    let hashed: Vec<String> = codes.iter().map(|c| totp::hash_code(c)).collect();
    sqlx::query("UPDATE users SET totp_enabled = TRUE, recovery_codes = $2 WHERE id = $1").bind(user.id).bind(&hashed).execute(&s.db).await?;
    audit::by(&s.db, &user, "2fa_on", "user", Some(user.id), "Включена двухфакторная защита").await;
    show(&s, user, &jar, None, Some(codes), None, Some("Двухфакторная защита включена".into())).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DisableForm {
    password: String,
}

pub async fn twofa_disable(State(s): State<S>, user: User, jar: CookieJar, Form(f): Form<DisableForm>) -> Res<Html<String>> {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1").bind(user.id).fetch_one(&s.db).await?;
    let pw = f.password.clone();
    if !tokio::task::spawn_blocking(move || verify_password(&pw, &hash)).await? {
        return show(&s, user, &jar, None, None, Some("Неверный пароль".into()), None).await;
    }
    sqlx::query("UPDATE users SET totp_enabled = FALSE, totp_secret = NULL, recovery_codes = '{}' WHERE id = $1").bind(user.id).execute(&s.db).await?;
    audit::by(&s.db, &user, "2fa_off", "user", Some(user.id), "Отключена двухфакторная защита").await;
    show(&s, user, &jar, None, None, None, Some("Двухфакторная защита отключена".into())).await
}

pub async fn sessions_revoke(State(s): State<S>, user: User, jar: CookieJar) -> Res<Redirect> {
    if let Some(c) = jar.get("sid") {
        sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token <> $2").bind(user.id).bind(c.value()).execute(&s.db).await?;
    }
    Ok(Redirect::to("/profile"))
}
