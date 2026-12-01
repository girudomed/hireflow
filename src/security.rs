//! Защита: проверка Origin (CSRF), заголовки безопасности, ограничитель попыток входа.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Любой не-GET запрос с чужим Origin/Referer отклоняется. Cookie и так SameSite=Lax —
/// это второй рубеж. Запросы без Origin (curl, тесты) пропускаются: браузер его всегда шлёт.
pub async fn guard(req: Request, next: Next) -> Response {
    let unsafe_method = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if unsafe_method && !same_origin(req.headers()) {
        tracing::warn!("CSRF: отклонён {} {}", req.method(), req.uri().path());
        return (StatusCode::FORBIDDEN, "Запрос с чужого сайта отклонён").into_response();
    }
    let is_static = req.uri().path().starts_with("/static/");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: HeaderName, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(h, header::X_FRAME_OPTIONS, "DENY");
    set(h, header::REFERRER_POLICY, "same-origin");
    set(h, HeaderName::from_static("x-robots-tag"), "noindex, nofollow");
    set(h, HeaderName::from_static("permissions-policy"), "camera=(), microphone=(), geolocation=(), payment=()");
    set(
        h,
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; \
         object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
    );
    if std::env::var("COOKIE_SECURE").as_deref() == Ok("1") {
        set(h, header::STRICT_TRANSPORT_SECURITY, "max-age=31536000; includeSubDomains");
    }
    if !is_static {
        // в страницах и файлах — персональные данные: не кэшировать
        set(h, header::CACHE_CONTROL, "no-store");
    }
    res
}

fn same_origin(h: &HeaderMap) -> bool {
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let src = h
        .get(header::ORIGIN)
        .or_else(|| h.get(header::REFERER))
        .and_then(|v| v.to_str().ok());
    match src {
        None => true,
        Some("null") => false,
        Some(s) => {
            let rest = s.split_once("://").map(|x| x.1).unwrap_or(s);
            let origin_host = rest.split('/').next().unwrap_or("");
            origin_host.eq_ignore_ascii_case(host)
        }
    }
}

/// Ограничитель неудачных входов: по e-mail и по IP, окно 15 минут.
pub struct Limiter {
    fails: Mutex<HashMap<String, (u32, Instant)>>,
}

const WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_FAILS_EMAIL: u32 = 8;
const MAX_FAILS_IP: u32 = 40; // IP шире: за одним NAT сидит весь офис

impl Limiter {
    pub fn new() -> Self {
        Self { fails: Mutex::new(HashMap::new()) }
    }

    pub fn blocked(&self, keys: &[String]) -> bool {
        let mut m = self.fails.lock().unwrap();
        m.retain(|_, (_, t)| t.elapsed() < WINDOW);
        keys.iter().any(|k| {
            let max = if k.starts_with("ip:") { MAX_FAILS_IP } else { MAX_FAILS_EMAIL };
            m.get(k).map(|(n, _)| *n >= max).unwrap_or(false)
        })
    }

    pub fn fail(&self, keys: &[String]) {
        let mut m = self.fails.lock().unwrap();
        for k in keys {
            let e = m.entry(k.clone()).or_insert((0, Instant::now()));
            e.0 += 1;
        }
    }

    pub fn clear(&self, keys: &[String]) {
        let mut m = self.fails.lock().unwrap();
        for k in keys {
            m.remove(k);
        }
    }
}

/// IP клиента: за Caddy берём X-Forwarded-For (его ставит прокси), иначе общий ключ.
pub fn client_ip(h: &HeaderMap) -> String {
    h.get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "direct".into())
}

/// Лимит запросов API на токен: окно 60 секунд (по умолчанию 600 запросов, `API_RATE_PER_MIN`).
pub struct ApiRate {
    hits: Mutex<HashMap<i64, (u32, Instant)>>,
}

impl ApiRate {
    pub fn new() -> Self {
        Self { hits: Mutex::new(HashMap::new()) }
    }
    /// Err(секунд до сброса), если лимит исчерпан.
    pub fn hit(&self, token: i64) -> Result<(), u64> {
        let max: u32 = std::env::var("API_RATE_PER_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
        let mut m = self.hits.lock().unwrap();
        let e = m.entry(token).or_insert((0, Instant::now()));
        if e.1.elapsed() >= Duration::from_secs(60) {
            *e = (0, Instant::now());
        }
        e.0 += 1;
        if e.0 > max { Err(60 - e.1.elapsed().as_secs().min(59)) } else { Ok(()) }
    }
}
