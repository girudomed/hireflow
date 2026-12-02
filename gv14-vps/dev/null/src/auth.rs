use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::async_trait;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::Serialize;
use sqlx::PgPool;

use crate::S;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub name: String,
    pub role: String,
    /// IP клиента (для журнала действий), не из БД.
    #[sqlx(skip)]
    #[serde(skip)]
    pub ip: String,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
    pub fn read_only(&self) -> bool {
        self.role == "viewer"
    }
}

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("hash: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

pub fn new_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Первый запуск: создаём администратора из ADMIN_EMAIL / ADMIN_PASSWORD.
pub async fn ensure_admin(db: &PgPool) -> anyhow::Result<()> {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(db).await?;
    if n > 0 {
        return Ok(());
    }
    let email = std::env::var("ADMIN_EMAIL").unwrap_or_else(|_| "admin@hireflow.local".into());
    let pw = std::env::var("ADMIN_PASSWORD").unwrap_or_default();
    if pw.len() < 10 || pw == "change-me-please" {
        anyhow::bail!(
            "ADMIN_PASSWORD не задан или слишком простой (нужно от 10 символов). Запустите ops/init-env.sh или задайте его в .env"
        );
    }
    let hash = tokio::task::spawn_blocking(move || hash_password(&pw)).await??;
    sqlx::query("INSERT INTO users (email, name, password_hash, role) VALUES ($1, 'Администратор', $2, 'admin')")
        .bind(email.trim().to_lowercase())
        .bind(hash)
        .execute(db)
        .await?;
    tracing::info!("Создан администратор {email}");
    Ok(())
}

#[async_trait]
impl FromRequestParts<S> for User {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get("sid").map(|c| c.value().to_string());
        let user = match token.as_deref() {
            Some(t) => sqlx::query_as::<_, User>(
                "SELECT u.id, u.email, u.name, u.role FROM sessions s JOIN users u ON u.id = s.user_id \
                 WHERE s.token = $1 AND s.expires_at > now() AND u.active",
            )
            .bind(t)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| {
                tracing::error!("auth: {e}");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            })?,
            None => None,
        };
        match user {
            Some(mut u) => {
                u.ip = crate::security::client_ip(&parts.headers);
                // «только просмотр»: любые изменения запрещены (кроме выхода и своего профиля)
                let m = &parts.method;
                if u.read_only() && m != axum::http::Method::GET && m != axum::http::Method::HEAD {
                    let p = parts.uri.path();
                    if !(p == "/logout" || p.starts_with("/profile")) {
                        return Err((StatusCode::FORBIDDEN, "Только просмотр: у вашей роли нет прав на изменения").into_response());
                    }
                }
                if let Some(t) = token {
                    // последняя активность сессии (не чаще раза в 5 минут)
                    let _ = sqlx::query("UPDATE sessions SET last_seen = now() WHERE token = $1 AND last_seen < now() - interval '5 minutes'")
                        .bind(t)
                        .execute(&state.db)
                        .await;
                }
                Ok(u)
            }
            None => Err(unauthorized(&parts.headers)),
        }
    }
}

fn unauthorized(h: &HeaderMap) -> Response {
    if h.contains_key("hx-request") {
        let mut r = StatusCode::UNAUTHORIZED.into_response();
        r.headers_mut().insert("HX-Redirect", HeaderValue::from_static("/login"));
        r
    } else {
        Redirect::to("/login").into_response()
    }
}
