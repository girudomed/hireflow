//! Рабочие инструменты: шаблоны сообщений, слияние дублей, публичная форма отклика,
//! интеграции (API-токены, вебхуки), экспорт в Excel.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::Form as MultiForm;
use chrono::{DateTime, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::{new_token, User};
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::candidates::{export_data, find_duplicate, insert, CandFilter, NewCand};
use crate::routes::render;
use crate::security::{client_ip, Limiter};
use crate::util::*;
use crate::S;

fn admin(u: &User) -> Res<()> {
    if u.is_admin() { Ok(()) } else { Err(AppError::forbidden()) }
}

// ───────────────────────── шаблоны сообщений ─────────────────────────

#[derive(FromRow, Serialize)]
pub struct Tpl {
    pub id: i64,
    pub name: String,
    pub body: String,
}

pub async fn load_templates(db: &sqlx::PgPool) -> anyhow::Result<Vec<Tpl>> {
    Ok(sqlx::query_as("SELECT id, name, body FROM message_templates ORDER BY sort, id").fetch_all(db).await?)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TplQ {
    #[serde(deserialize_with = "opt_i64")]
    tpl: Option<i64>,
}

/// Подставляет в шаблон данные соискателя. Возвращает готовый текст.
pub async fn message_text(s: &S, user: &User, Path(cid): Path<i64>, Query(q): Query<TplQ>) -> Res<Response> {
    let body: String = match q.tpl {
        Some(t) => sqlx::query_scalar("SELECT body FROM message_templates WHERE id = $1").bind(t).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?,
        None => String::new(),
    };
    let full: String = sqlx::query_scalar("SELECT full_name FROM candidates WHERE id = $1").bind(cid).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    let vac: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT v.title, v.address FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id \
         WHERE ap.candidate_id = $1 ORDER BY ap.moved_at DESC LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(&s.db)
    .await?;
    let iv: Option<(DateTime<Utc>, Option<String>)> = sqlx::query_as(
        "SELECT scheduled_at, location FROM interviews WHERE candidate_id = $1 AND scheduled_at > now() \
         AND status IN ('planned','confirmed','rescheduled') ORDER BY scheduled_at LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(&s.db)
    .await?;

    let parts: Vec<&str> = full.split_whitespace().collect();
    let first = if parts.len() >= 2 { parts[1] } else { parts.first().copied().unwrap_or("") };
    let (title, vaddr) = vac.map(|(t, a)| (t, a.unwrap_or_default())).unwrap_or_default();
    let (date, iaddr) = match iv {
        Some((at, loc)) => (
            format!(" на {}", at.with_timezone(&tz()).format("%d.%m в %H:%M")),
            loc.unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    let address = if !iaddr.trim().is_empty() { iaddr } else { vaddr };

    let mut text = body;
    if address.trim().is_empty() {
        text = text.replace("Адрес: {адрес}.", "").replace("{адрес}", "");
    }
    let text = text
        .replace("{имя}", first)
        .replace("{фио}", &full)
        .replace("{вакансия}", &title)
        .replace("{адрес}", &address)
        .replace("{рекрутёр}", &user.name)
        .replace("{дата}", &date)
        .replace("  ", " ")
        .replace(" .", ".")
        .trim()
        .to_string();
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response())
}

pub async fn message_route(State(s): State<S>, user: User, p: Path<i64>, q: Query<TplQ>) -> Res<Response> {
    message_text(&s, &user, p, q).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TplForm {
    name: String,
    body: String,
}

pub async fn templates_page(State(s): State<S>, user: User) -> Res<Html<String>> {
    admin(&user)?;
    let templates = load_templates(&s.db).await?;
    render(&s, "settings_templates.html", context! { user, nav => "settings", tab => "templates", templates })
}

pub async fn template_create(State(s): State<S>, user: User, Form(f): Form<TplForm>) -> Res<Redirect> {
    admin(&user)?;
    if !f.name.trim().is_empty() && !f.body.trim().is_empty() {
        sqlx::query("INSERT INTO message_templates (name, body, sort) VALUES ($1, $2, (SELECT COALESCE(max(sort), 0) + 1 FROM message_templates))")
            .bind(f.name.trim())
            .bind(f.body.trim())
            .execute(&s.db)
            .await?;
    }
    Ok(Redirect::to("/settings/templates"))
}

pub async fn template_update(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<TplForm>) -> Res<Redirect> {
    admin(&user)?;
    if !f.name.trim().is_empty() && !f.body.trim().is_empty() {
        sqlx::query("UPDATE message_templates SET name = $2, body = $3 WHERE id = $1").bind(id).bind(f.name.trim()).bind(f.body.trim()).execute(&s.db).await?;
    }
    Ok(Redirect::to("/settings/templates"))
}

pub async fn template_delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("DELETE FROM message_templates WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/templates"))
}

// ───────────────────────── дубли и слияние ─────────────────────────

#[derive(FromRow, Serialize, Clone)]
struct Side {
    id: i64,
    full_name: String,
    phone: Option<String>,
    email: Option<String>,
    city: Option<String>,
    job_title: Option<String>,
    status_name: Option<String>,
    created_at: DateTime<Utc>,
    apps: i64,
    acts: i64,
}

#[derive(Serialize)]
struct Pair {
    a: Side,
    b: Side,
    why: &'static str,
}

pub async fn duplicates(State(s): State<S>, user: User) -> Res<Html<String>> {
    let ids: Vec<(i64, i64, bool)> = sqlx::query_as(
        "SELECT a.id, b.id, (a.phone_norm IS NOT NULL AND a.phone_norm = b.phone_norm) AS by_phone \
         FROM candidates a JOIN candidates b ON a.id < b.id \
         AND ((a.phone_norm IS NOT NULL AND a.phone_norm = b.phone_norm) OR (a.email_norm IS NOT NULL AND a.email_norm = b.email_norm)) \
         ORDER BY a.id LIMIT 100",
    )
    .fetch_all(&s.db)
    .await?;
    let all: Vec<i64> = ids.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
    let sides: Vec<Side> = sqlx::query_as(
        "SELECT c.id, c.full_name, c.phone, c.email, c.city, c.job_title, st.name AS status_name, c.created_at, \
         (SELECT count(*) FROM applications x WHERE x.candidate_id = c.id) AS apps, \
         (SELECT count(*) FROM activities x WHERE x.candidate_id = c.id AND x.kind NOT IN ('stage','system')) AS acts \
         FROM candidates c LEFT JOIN statuses st ON st.id = c.status_id WHERE c.id = ANY($1)",
    )
    .bind(&all)
    .fetch_all(&s.db)
    .await?;
    let get = |id: i64| sides.iter().find(|x| x.id == id).cloned();
    let pairs: Vec<Pair> = ids
        .iter()
        .filter_map(|(a, b, ph)| Some(Pair { a: get(*a)?, b: get(*b)?, why: if *ph { "совпадает телефон" } else { "совпадает email" } }))
        .collect();
    render(&s, "candidates/duplicates.html", context! { user, nav => "candidates", pairs })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct MergeForm {
    keep: i64,
    drop: i64,
}

pub async fn merge(State(s): State<S>, user: User, Form(f): Form<MergeForm>) -> Res<Redirect> {
    if f.keep == f.drop || f.keep == 0 || f.drop == 0 {
        return Ok(Redirect::to("/candidates/duplicates"));
    }
    let dropped: String = sqlx::query_scalar("SELECT full_name FROM candidates WHERE id = $1").bind(f.drop).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    let mut tx = s.db.begin().await?;
    // отклики: общие вакансии дубля удаляем, остальные переносим
    sqlx::query("DELETE FROM applications d USING applications k WHERE d.candidate_id = $2 AND k.candidate_id = $1 AND k.vacancy_id = d.vacancy_id")
        .bind(f.keep).bind(f.drop).execute(&mut *tx).await?;
    for t in ["applications", "activities", "interviews", "offers", "files", "tasks", "status_log"] {
        sqlx::query(&format!("UPDATE {t} SET candidate_id = $1 WHERE candidate_id = $2")).bind(f.keep).bind(f.drop).execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE candidates k SET birth_date = COALESCE(k.birth_date, d.birth_date), email = COALESCE(k.email, d.email), \
         phone = COALESCE(k.phone, d.phone), telegram = COALESCE(k.telegram, d.telegram), city = COALESCE(k.city, d.city), \
         job_title = COALESCE(k.job_title, d.job_title), company = COALESCE(k.company, d.company), \
         experience = COALESCE(k.experience, d.experience), salary_expectation = COALESCE(k.salary_expectation, d.salary_expectation), \
         source = COALESCE(k.source, d.source), link = COALESCE(k.link, d.link), \
         summary = CASE WHEN COALESCE(k.summary,'') = '' THEN d.summary \
                        WHEN COALESCE(d.summary,'') = '' OR d.summary = k.summary THEN k.summary \
                        ELSE k.summary || E'\\n\\n' || d.summary END, \
         tags = (SELECT COALESCE(array_agg(DISTINCT t), '{}') FROM unnest(k.tags || d.tags) t), \
         rating = GREATEST(k.rating, d.rating), custom = d.custom || k.custom, \
         consent = CASE WHEN k.consent = 'none' THEN d.consent ELSE k.consent END, \
         owner_id = COALESCE(k.owner_id, d.owner_id), email_norm = COALESCE(k.email_norm, d.email_norm), \
         phone_norm = COALESCE(k.phone_norm, d.phone_norm), updated_at = now() \
         FROM candidates d WHERE k.id = $1 AND d.id = $2",
    )
    .bind(f.keep).bind(f.drop).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM candidates WHERE id = $1").bind(f.drop).execute(&mut *tx).await?;
    tx.commit().await?;
    crate::audit::by(&s.db, &user, "candidate_merge", "candidate", Some(f.keep), &format!("Дубль «{dropped}» (#{}) объединён с #{}", f.drop, f.keep)).await;

    // пересчёт поискового текста (нижний регистр считаем в Rust, не в БД)
    #[allow(clippy::type_complexity)]
    let r: Option<(String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Vec<String>)> =
        sqlx::query_as("SELECT full_name, email, phone, telegram, city, job_title, company, summary, tags FROM candidates WHERE id = $1")
            .bind(f.keep).fetch_optional(&s.db).await?;
    if let Some((full_name, email, phone, telegram, city, job_title, company, summary, tags)) = r {
        let nc = NewCand { full_name, email, phone, telegram, city, job_title, company, summary, tags, ..Default::default() };
        sqlx::query("UPDATE candidates SET search = $2 WHERE id = $1").bind(f.keep).bind(nc.search_text()).execute(&s.db).await?;
    }
    funnel::log_activity(&s.db, f.keep, None, user.id, "system", &format!("Объединён с дублем «{dropped}»")).await?;
    Ok(Redirect::to("/candidates/duplicates"))
}

// ───────────────────────── публичная форма отклика ─────────────────────────

#[derive(FromRow, Serialize)]
struct PubVac {
    id: i64,
    title: String,
    company: Option<String>,
    city: Option<String>,
    address: Option<String>,
    employment: Option<String>,
    salary_from: Option<i32>,
    salary_to: Option<i32>,
    description: Option<String>,
}

async fn public_vacancy(s: &S, token: &str) -> Res<PubVac> {
    sqlx::query_as(
        "SELECT id, title, company, city, address, employment, salary_from, salary_to, description \
         FROM vacancies WHERE apply_token = $1 AND status = 'active'",
    )
    .bind(token)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(AppError::not_found)
}

/// Публичная страница «Вакансии компании»: все активные вакансии с включённой формой отклика.
pub async fn careers(State(s): State<S>) -> Res<Html<String>> {
    let vacancies: serde_json::Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t), '[]'::jsonb) FROM (SELECT title, city, employment, salary_from, salary_to, apply_token FROM vacancies \
         WHERE status = 'active' AND apply_token IS NOT NULL ORDER BY created_at DESC) t",
    )
    .fetch_one(&s.db)
    .await?;
    render(&s, "careers.html", context! { vacancies })
}

pub async fn apply_page(State(s): State<S>, Path(token): Path<String>) -> Res<Html<String>> {
    let v = public_vacancy(&s, &token).await?;
    render(&s, "apply.html", context! { v, token, f => context! {}, error => false })
}

#[derive(Deserialize, Default, Serialize)]
#[serde(default)]
pub struct ApplyForm {
    full_name: String,
    phone: String,
    email: String,
    city: String,
    summary: String,
    consent: String,
    website: String, // honeypot: человек поле не видит
}

pub async fn apply_submit(State(s): State<S>, headers: HeaderMap, Path(token): Path<String>, Form(f): Form<ApplyForm>) -> Res<Response> {
    let v = public_vacancy(&s, &token).await?;
    let key = [format!("ip:apply:{}", client_ip(&headers))];
    let lim: &Limiter = &s.limiter;
    if lim.blocked(&key) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, "Слишком много заявок с вашего адреса. Попробуйте позже.").into_response());
    }
    // бот заполнил скрытое поле — делаем вид, что всё хорошо
    if !f.website.is_empty() {
        return Ok(render(&s, "apply_done.html", context! { v })?.into_response());
    }
    let phone = nonempty(&f.phone);
    let email = nonempty(&f.email);
    let err = if f.full_name.trim().len() < 3 {
        Some("Укажите фамилию и имя")
    } else if phone.as_deref().map(|p| digits(p).len() < 10).unwrap_or(true) {
        Some("Укажите телефон — по нему с вами свяжутся")
    } else if email.as_deref().map(|e| !e.contains('@')).unwrap_or(false) {
        Some("Проверьте адрес почты")
    } else if f.consent.is_empty() {
        Some("Нужно согласие на обработку персональных данных")
    } else {
        None
    };
    if let Some(e) = err {
        return Ok(render(&s, "apply.html", context! { v, token, f, error => e })?.into_response());
    }
    lim.fail(&key);

    let nc = NewCand {
        full_name: f.full_name.trim().to_string(),
        phone,
        email,
        city: nonempty(&f.city),
        summary: nonempty(&f.summary),
        source: Some("Форма отклика".into()),
        ..Default::default()
    };
    let (cid, created) = match find_duplicate(&s.db, &nc, None).await? {
        Some((id, _)) => (id, false),
        None => (insert(&s.db, &nc).await?, true),
    };
    sqlx::query("UPDATE candidates SET consent = 'given', consent_at = COALESCE(consent_at, now()) WHERE id = $1 AND consent <> 'given'").bind(cid).execute(&s.db).await?;
    let note = if created { "Отклик через форму на сайте" } else { "Повторный отклик через форму на сайте" };
    let body = match nonempty(&f.summary) {
        Some(t) => format!("{note} «{}». Сообщение: {t}", v.title),
        None => format!("{note} «{}»", v.title),
    };
    funnel::log_activity(&s.db, cid, None, None, "system", &body).await?;
    if created {
        crate::events::candidate_created(&s.db, cid);
    }
    funnel::add_to_vacancy(&s.db, None, cid, v.id, Some(None)).await?;
    Ok(render(&s, "apply_done.html", context! { v })?.into_response())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct LinkForm {
    action: String,
}

pub async fn apply_link(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<LinkForm>) -> Res<Redirect> {
    let _ = &user;
    if f.action == "enable" {
        let t: String = new_token().chars().take(20).collect();
        sqlx::query("UPDATE vacancies SET apply_token = COALESCE(apply_token, $2) WHERE id = $1").bind(id).bind(t).execute(&s.db).await?;
    } else if f.action == "regenerate" {
        let t: String = new_token().chars().take(20).collect();
        sqlx::query("UPDATE vacancies SET apply_token = $2 WHERE id = $1").bind(id).bind(t).execute(&s.db).await?;
    } else {
        sqlx::query("UPDATE vacancies SET apply_token = NULL WHERE id = $1").bind(id).execute(&s.db).await?;
    }
    Ok(Redirect::to(&format!("/vacancies/{id}")))
}

// ───────────────────────── интеграции ─────────────────────────

#[derive(FromRow, Serialize)]
struct TokenRow {
    id: i64,
    name: String,
    prefix: String,
    scope: String,
    active: bool,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Serialize)]
struct HookRow {
    id: i64,
    name: String,
    url: String,
    events: Vec<String>,
    active: bool,
    last_status: Option<i32>,
    last_error: Option<String>,
    last_at: Option<DateTime<Utc>>,
}

async fn integrations_view(s: &S, user: User, new_token: Option<String>, new_secret: Option<String>, msg: Option<String>) -> Res<Html<String>> {
    admin(&user)?;
    let tokens: Vec<TokenRow> = sqlx::query_as("SELECT id, name, prefix, scope, active, created_at, last_used_at FROM api_tokens ORDER BY id DESC").fetch_all(&s.db).await?;
    let hooks: Vec<HookRow> = sqlx::query_as("SELECT id, name, url, events, active, last_status, last_error, last_at FROM webhooks ORDER BY id DESC").fetch_all(&s.db).await?;
    let events: Vec<_> = crate::events::EVENTS.iter().map(|(k, l)| context! { key => *k, label => *l }).collect();
    render(
        &s,
        "settings_integrations.html",
        context! { user, nav => "settings", tab => "integrations", tokens, hooks, events, new_token, new_secret, msg },
    )
}

pub async fn integrations_page(State(s): State<S>, user: User) -> Res<Html<String>> {
    integrations_view(&s, user, None, None, None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NameForm {
    name: String,
    scope: String,
}

pub async fn token_create(State(s): State<S>, user: User, Form(f): Form<NameForm>) -> Res<Html<String>> {
    admin(&user)?;
    let name = if f.name.trim().is_empty() { "Интеграция" } else { f.name.trim() };
    let token = format!("hf_{}", new_token().chars().take(40).collect::<String>());
    let scope = if f.scope == "read" { "read" } else { "write" };
    sqlx::query("INSERT INTO api_tokens (name, token_hash, prefix, created_by, scope) VALUES ($1,$2,$3,$4,$5)")
        .bind(name)
        .bind(crate::api::token_hash(&token))
        .bind(&token[..7])
        .bind(user.id)
        .bind(scope)
        .execute(&s.db)
        .await?;
    crate::audit::by(&s.db, &user, "token", "token", None, &format!("Создан API-токен «{name}» ({scope})")).await;
    integrations_view(&s, user, Some(token), None, None).await
}

pub async fn token_revoke(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("DELETE FROM api_tokens WHERE id = $1").bind(id).execute(&s.db).await?;
    crate::audit::by(&s.db, &user, "token", "token", Some(id), "Отозван API-токен").await;
    Ok(Redirect::to("/settings/integrations"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct HookForm {
    name: String,
    url: String,
    events: Vec<String>,
}

pub async fn hook_create(State(s): State<S>, user: User, MultiForm(f): MultiForm<HookForm>) -> Res<Html<String>> {
    admin(&user)?;
    let url = f.url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return integrations_view(&s, user, None, None, Some("Адрес вебхука должен начинаться с https://".into())).await;
    }
    let secret = new_token().chars().take(32).collect::<String>();
    let events: Vec<String> = f.events.into_iter().filter(|e| crate::events::EVENTS.iter().any(|(k, _)| k == e)).collect();
    sqlx::query("INSERT INTO webhooks (name, url, secret, events) VALUES ($1,$2,$3,$4)")
        .bind(if f.name.trim().is_empty() { "Вебхук" } else { f.name.trim() })
        .bind(url)
        .bind(&secret)
        .bind(&events)
        .execute(&s.db)
        .await?;
    integrations_view(&s, user, None, Some(secret), None).await
}

pub async fn hook_delete(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("DELETE FROM webhooks WHERE id = $1").bind(id).execute(&s.db).await?;
    crate::audit::by(&s.db, &user, "webhook", "webhook", Some(id), "Удалён вебхук").await;
    Ok(Redirect::to("/settings/integrations"))
}

pub async fn hook_toggle(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("UPDATE webhooks SET active = NOT active WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Redirect::to("/settings/integrations"))
}

pub async fn hook_test(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    admin(&user)?;
    let r = crate::events::deliver(&s.db, "ping", serde_json::json!({ "message": "Проверка связи из HireFlow" }), Some(id)).await;
    let msg = match r.first() {
        Some((_, Some(c), None)) => format!("Тест доставлен, ответ сервера: HTTP {c}"),
        Some((_, _, Some(e))) => format!("Не доставлено: {e}"),
        _ => "Вебхук не найден или выключен".into(),
    };
    integrations_view(&s, user, None, None, Some(msg)).await
}

// ───────────────────────── экспорт .xlsx ─────────────────────────

pub async fn export_xlsx(State(s): State<S>, user: User, Query(mut f): Query<CandFilter>) -> Res<Response> {
    f.me = user.id;
    use rust_xlsxwriter::{Format, Workbook};
    if user.read_only() {
        return Err(crate::error::AppError::forbidden());
    }
    let (head, data) = export_data(&s, &f).await?;
    crate::audit::by(&s.db, &user, "export", "candidates", None, &format!("Экспорт в Excel: {} строк", data.len())).await;
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("Соискатели").map_err(|e| anyhow::anyhow!("xlsx: {e}"))?;
    let bold = Format::new().set_bold();
    for (c, h) in head.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, &bold).map_err(|e| anyhow::anyhow!("xlsx: {e}"))?;
    }
    for (r, row) in data.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            ws.write_string((r + 1) as u32, c as u16, v).map_err(|e| anyhow::anyhow!("xlsx: {e}"))?;
        }
    }
    let _ = ws.set_freeze_panes(1, 0);
    let _ = ws.autofilter(0, 0, data.len() as u32, (head.len() - 1) as u16);
    ws.autofit();
    let buf = wb.save_to_buffer().map_err(|e| anyhow::anyhow!("xlsx: {e}"))?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")),
            (header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"candidates.xlsx\"")),
        ],
        buf,
    )
        .into_response())
}

pub async fn api_docs(State(s): State<S>, user: User) -> Res<Html<String>> {
    render(&s, "api_docs.html", context! { user, nav => "settings", tab => "integrations" })
}
