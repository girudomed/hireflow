//! Отправка сообщений из HireFlow через Green API (WhatsApp): настройка каналов (токены хранятся зашифрованными),
//! проверка «есть ли номер в WhatsApp», отправка, журнал в hf_messages (идёт в историю и статистику).
//! Входящие ответы приходят из Retynex (синхронизация), который подключён к тем же номерам.
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use chrono::{DateTime, Duration, Utc};
use minijinja::context;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool};

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::render;
use crate::util::*;
use crate::S;

// ───────────────────────── шифрование токенов ─────────────────────────

fn secret_key() -> Option<[u8; 32]> {
    let h = std::env::var("SECRETS_KEY").ok()?;
    let h = h.trim();
    if h.len() != 64 {
        return None;
    }
    let mut k = [0u8; 32];
    for i in 0..32 {
        k[i] = u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(k)
}

fn encrypt(plain: &str) -> Result<String, String> {
    let key = secret_key().ok_or("Не задан SECRETS_KEY (64 hex-символа) в окружении сервера")?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), plain.as_bytes()).map_err(|e| e.to_string())?;
    Ok(nonce.iter().chain(ct.iter()).map(|b| format!("{b:02x}")).collect())
}

fn decrypt(hexs: &str) -> Result<String, String> {
    let key = secret_key().ok_or("Не задан SECRETS_KEY")?;
    let bytes: Vec<u8> = (0..hexs.len() / 2).filter_map(|i| u8::from_str_radix(&hexs[i * 2..i * 2 + 2], 16).ok()).collect();
    if bytes.len() < 13 {
        return Err("Повреждённый токен".into());
    }
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let pt = cipher.decrypt(Nonce::from_slice(&bytes[..12]), &bytes[12..]).map_err(|_| "Токен не расшифровать: сменился SECRETS_KEY?".to_string())?;
    String::from_utf8(pt).map_err(|e| e.to_string())
}

// ───────────────────────── Green API ─────────────────────────

pub struct Chan {
    pub id: i64,
    pub name: String,
    api_url: String,
    id_instance: String,
    token: String,
}

fn valid_api_url(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else { return false };
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty() && (host == "api.green-api.com" || host.ends_with(".green-api.com") || host.ends_with(".greenapi.com"))
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(25)).build().map_err(|e| e.to_string())
}

impl Chan {
    fn url(&self, method: &str) -> String {
        format!("{}/waInstance{}/{}/{}", self.api_url.trim_end_matches('/'), self.id_instance, method, self.token)
    }
}

async fn call(c: &Chan, method: &str, body: Option<Value>) -> Result<Value, String> {
    let cl = client()?;
    let req = match &body {
        Some(b) => cl.post(c.url(method)).json(b),
        None => cl.get(c.url(method)),
    };
    let r = req.send().await.map_err(|e| format!("Green API недоступен: {}", e.without_url()))?;
    let status = r.status();
    let text = r.text().await.unwrap_or_default();
    if !status.is_success() {
        let hint = match status.as_u16() {
            401 | 403 => "канал WhatsApp не подключён или ключ неверный — проверьте подключение в Настройках → Каналы отправки",
            429 => "Green API просит подождать — повторите через минуту",
            466 => "закончился лимит тарифа Green API — продлите тариф в кабинете Green API",
            _ => "сбой на стороне Green API — повторите позже",
        };
        return Err(format!("{hint} (HTTP {})", status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|_| "Green API вернул не JSON".to_string())
}

pub async fn load_channel(db: &PgPool) -> Option<Chan> {
    #[derive(FromRow)]
    struct ChanDb {
        id: i64,
        name: String,
        api_url: String,
        id_instance: String,
        token_enc: String,
    }
    let r: ChanDb = sqlx::query_as("SELECT id, name, api_url, id_instance, token_enc FROM send_channels WHERE active AND kind = 'whatsapp' ORDER BY id LIMIT 1").fetch_optional(db).await.ok()??;
    let token = decrypt(&r.token_enc).ok()?;
    Some(Chan { id: r.id, name: r.name, api_url: r.api_url, id_instance: r.id_instance, token })
}

/// Номер в формате 7XXXXXXXXXX из телефона карточки.
fn wa_digits(phone: Option<&str>) -> Option<String> {
    phone_key(phone?).filter(|d| d.len() == 11 && d.starts_with('7'))
}

// ───────────────────────── настройки (админ) ─────────────────────────

#[derive(Serialize, FromRow)]
struct ChanRow {
    id: i64,
    name: String,
    api_url: String,
    id_instance: String,
    active: bool,
    last_state: Option<String>,
    last_checked: Option<DateTime<Utc>>,
    last_sent_at: Option<DateTime<Utc>>,
}

pub async fn page(State(s): State<S>, user: User, axum::extract::Query(q): axum::extract::Query<MsgQ>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let rows: Vec<ChanRow> = sqlx::query_as("SELECT id, name, api_url, id_instance, active, last_state, last_checked, last_sent_at FROM send_channels ORDER BY id").fetch_all(&s.db).await?;
    let sent_today: i64 = sqlx::query_scalar("SELECT count(*) FROM hf_messages WHERE status = 'sent' AND created_at > now() - interval '24 hours'").fetch_one(&s.db).await?;
    render(&s, "settings_channels.html", context! { user, nav => "settings", tab => "channels", rows, key_ok => secret_key().is_some(), msg => q.msg, err => q.err, sent_today })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MsgQ {
    msg: String,
    err: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ChanForm {
    name: String,
    id_instance: String,
    token: String,
    api_url: String,
}

fn enc(s: &str) -> String {
    serde_urlencoded::to_string([("x", s)]).unwrap_or_default().trim_start_matches("x=").to_string()
}

pub async fn add(State(s): State<S>, user: User, Form(f): Form<ChanForm>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let fail = |m: &str| Ok(Redirect::to(&format!("/settings/channels?err={}", enc(m))));
    let id_instance = f.id_instance.trim().to_string();
    let token = f.token.trim().to_string();
    let api_url = nonempty(&f.api_url).unwrap_or_else(|| "https://api.green-api.com".into());
    if id_instance.is_empty() || !id_instance.chars().all(|c| c.is_ascii_digit()) {
        return fail("idInstance — число из личного кабинета Green API");
    }
    if token.len() < 20 {
        return fail("Укажите apiTokenInstance целиком");
    }
    if !valid_api_url(&api_url) {
        return fail("Адрес API должен быть https://…green-api.com / …greenapi.com");
    }
    let token_enc = match encrypt(&token) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    let name = nonempty(&f.name).unwrap_or_else(|| format!("WhatsApp {id_instance}"));
    let id: i64 = sqlx::query_scalar("INSERT INTO send_channels (name, api_url, id_instance, token_enc) VALUES ($1,$2,$3,$4) RETURNING id")
        .bind(name)
        .bind(&api_url)
        .bind(&id_instance)
        .bind(token_enc)
        .fetch_one(&s.db)
        .await?;
    let _ = check_state(&s.db, id).await;
    Ok(Redirect::to("/settings/channels?msg=Канал+добавлен"))
}

async fn check_state(db: &PgPool, id: i64) -> Result<String, String> {
    let (api_url, id_instance, token_enc): (String, String, String) =
        sqlx::query_as("SELECT api_url, id_instance, token_enc FROM send_channels WHERE id = $1").bind(id).fetch_one(db).await.map_err(|e| e.to_string())?;
    let c = Chan { id, name: String::new(), api_url, id_instance, token: decrypt(&token_enc)? };
    let st = match call(&c, "getStateInstance", None).await {
        Ok(v) => v.get("stateInstance").and_then(|x| x.as_str()).unwrap_or("unknown").to_string(),
        Err(e) => format!("ошибка: {e}"),
    };
    let _ = sqlx::query("UPDATE send_channels SET last_state = $2, last_checked = now() WHERE id = $1").bind(id).bind(&st).execute(db).await;
    Ok(st)
}

pub async fn check(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let st = check_state(&s.db, id).await.unwrap_or_else(|e| e);
    Ok(Redirect::to(&format!("/settings/channels?msg={}", enc(&format!("Состояние: {st}")))))
}

pub async fn toggle(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("UPDATE send_channels SET active = NOT active WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/channels"))
}

pub async fn delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    sqlx::query("DELETE FROM send_channels WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/channels"))
}

// ───────────────────────── проверка номера и отправка ─────────────────────────

async fn candidate_phone(db: &PgPool, cid: i64) -> Result<Option<String>, AppError> {
    let r: Option<(Option<String>,)> = sqlx::query_as("SELECT phone FROM candidates WHERE id = $1 AND NOT archived").bind(cid).fetch_optional(db).await?;
    r.map(|x| x.0).ok_or_else(AppError::not_found)
}

/// Есть ли номер в WhatsApp: кэш на 30 дней, иначе запрос к Green API.
async fn wa_exists(db: &PgPool, ch: &Chan, cid: i64, digits: &str) -> Result<bool, String> {
    let cached: Option<(bool, DateTime<Utc>)> = sqlx::query_as("SELECT exists_, checked_at FROM contact_checks WHERE candidate_id = $1 AND kind = 'whatsapp' AND phone10 = $2")
        .bind(cid)
        .bind(&digits[1..])
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if let Some((e, at)) = cached {
        if Utc::now() - at < Duration::days(30) {
            return Ok(e);
        }
    }
    let v = call(ch, "checkWhatsapp", Some(serde_json::json!({ "phoneNumber": digits.parse::<i64>().unwrap_or(0) }))).await?;
    let ex = v.get("existsWhatsapp").and_then(|x| x.as_bool()).ok_or("Green API не вернул результат проверки")?;
    let _ = sqlx::query(
        "INSERT INTO contact_checks (candidate_id, kind, phone10, exists_) VALUES ($1,'whatsapp',$2,$3) ON CONFLICT (candidate_id, kind) DO UPDATE SET phone10 = $2, exists_ = $3, checked_at = now()",
    )
    .bind(cid)
    .bind(&digits[1..])
    .bind(ex)
    .execute(db)
    .await;
    Ok(ex)
}

pub async fn check_wa(State(s): State<S>, _user: User, Path(cid): Path<i64>) -> Res<Html<String>> {
    let phone = candidate_phone(&s.db, cid).await?;
    let Some(digits) = wa_digits(phone.as_deref()) else { return Ok(Html("<span class=\"text-xs text-slate-400\">нет номера</span>".into())) };
    let Some(ch) = load_channel(&s.db).await else { return Ok(Html("<span class=\"text-xs text-slate-400\">канал отправки не подключён</span>".into())) };
    // принудительная перепроверка
    let _ = sqlx::query("DELETE FROM contact_checks WHERE candidate_id = $1 AND kind = 'whatsapp'").bind(cid).execute(&s.db).await;
    Ok(Html(match wa_exists(&s.db, &ch, cid, &digits).await {
        Ok(true) => "<span class=\"rounded bg-emerald-50 px-1.5 py-0.5 text-xs font-medium text-emerald-700\">✓ номер есть в WhatsApp</span>".into(),
        Ok(false) => "<span class=\"rounded bg-rose-50 px-1.5 py-0.5 text-xs font-medium text-rose-700\">нет WhatsApp на этом номере</span>".into(),
        Err(e) => format!("<span class=\"text-xs text-rose-600\">{}</span>", e.replace('<', "&lt;")),
    }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SendForm {
    #[serde(deserialize_with = "opt_i64")]
    cid: Option<i64>,
    text: String,
}

pub async fn send(State(s): State<S>, user: User, Form(f): Form<SendForm>) -> Res<Response> {
    let bad = |m: &str| Ok((StatusCode::UNPROCESSABLE_ENTITY, m.to_string()).into_response());
    let Some(cid) = f.cid else { return bad("Не выбран соискатель") };
    let text = f.text.trim().to_string();
    if text.is_empty() {
        return bad("Введите текст сообщения");
    }
    if text.chars().count() > 4000 {
        return bad("Сообщение длиннее 4000 символов");
    }
    let phone = candidate_phone(&s.db, cid).await?;
    let Some(digits) = wa_digits(phone.as_deref()) else { return bad("У соискателя нет корректного мобильного номера") };
    let Some(ch) = load_channel(&s.db).await else { return bad("Канал отправки не подключён: Настройки → Каналы отправки") };
    // защита номера от блокировки: не чаще раза в 3 секунды на канал
    let recent: Option<DateTime<Utc>> = sqlx::query_scalar("SELECT last_sent_at FROM send_channels WHERE id = $1").bind(ch.id).fetch_one(&s.db).await?;
    if recent.map(|t| Utc::now() - t < Duration::seconds(3)).unwrap_or(false) {
        return bad("Слишком часто: подождите пару секунд между сообщениями");
    }
    match wa_exists(&s.db, &ch, cid, &digits).await {
        Ok(true) => {}
        Ok(false) => return bad("На этом номере нет WhatsApp — сообщение не отправлено"),
        Err(e) => return bad(&format!("Не отправлено: {e}.")),
    }
    sqlx::query("UPDATE send_channels SET last_sent_at = now() WHERE id = $1").bind(ch.id).execute(&s.db).await?;
    let res = call(&ch, "sendMessage", Some(serde_json::json!({ "chatId": format!("{digits}@c.us"), "message": text }))).await;
    match res {
        Ok(v) => {
            let mid = v.get("idMessage").and_then(|x| x.as_str()).map(String::from);
            sqlx::query("INSERT INTO hf_messages (candidate_id, channel, channel_id, user_id, body, status, provider_id) VALUES ($1,'whatsapp',$2,$3,$4,'sent',$5)")
                .bind(cid)
                .bind(ch.id)
                .bind(user.id)
                .bind(&text)
                .bind(mid)
                .execute(&s.db)
                .await?;
            crate::ops::add_activity(&s.db, cid, Some(user.id), "chat", &format!("Отправлено в WhatsApp (из HireFlow): {text}"), None, None, None).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Err(e) => {
            let _ = sqlx::query("INSERT INTO hf_messages (candidate_id, channel, channel_id, user_id, body, status, error) VALUES ($1,'whatsapp',$2,$3,$4,'failed',$5)")
                .bind(cid)
                .bind(ch.id)
                .bind(user.id)
                .bind(&text)
                .bind(&e)
                .execute(&s.db)
                .await;
            bad(&format!("Не отправлено: {e}."))
        }
    }
}

/// Канал подключён и номер соискателя годится для WhatsApp — для кнопки «Отправить» в мессенджере.
pub async fn can_send(db: &PgPool, phone: Option<&str>) -> bool {
    wa_digits(phone).is_some() && sqlx::query_scalar::<_, i64>("SELECT count(*) FROM send_channels WHERE active AND kind = 'whatsapp'").fetch_one(db).await.unwrap_or(0) > 0
}

pub async fn wa_known(db: &PgPool, cid: i64) -> Option<bool> {
    sqlx::query_scalar("SELECT exists_ FROM contact_checks WHERE candidate_id = $1 AND kind = 'whatsapp'").bind(cid).fetch_optional(db).await.ok().flatten()
}
