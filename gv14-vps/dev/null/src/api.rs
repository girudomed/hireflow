//! REST API v1 для интеграций (Retynex, сайты, боты, Zapier, n8n…).
//!
//! Авторизация: `Authorization: Bearer hf_…` (токен — «Настройки → Интеграции и API»), права `read` / `write`.
//! Списки: `?limit=&offset=` → `{items,total,limit,offset}`. Даты — RFC 3339 (или `YYYY-MM-DDTHH:MM` по времени сервера).
//! Ошибки: `{"error": "…"}` + HTTP-код. Спецификация: `/api/v1/openapi.json`, справка: `/api/docs`.

use std::collections::HashMap;

use axum::async_trait;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Multipart, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::funnel;
use crate::routes::candidates::{find_duplicate, insert, update_row, NewCand};
use crate::util::*;
use crate::S;

type Obj = Map<String, Value>;

pub fn token_hash(t: &str) -> String {
    Sha256::digest(t.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

// ───────────────────────── ошибки и авторизация ─────────────────────────

pub struct ApiErr(StatusCode, String, Option<u64>);

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let mut r = (self.0, Json(json!({ "error": self.1 }))).into_response();
        if let Some(sec) = self.2 {
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(sec));
        }
        r
    }
}

impl<E: Into<anyhow::Error>> From<E> for ApiErr {
    fn from(e: E) -> Self {
        let e: anyhow::Error = e.into();
        tracing::error!("api: {e:#}");
        ApiErr(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into(), None)
    }
}

fn err(code: StatusCode, msg: &str) -> ApiErr {
    ApiErr(code, msg.into(), None)
}
fn bad(msg: &str) -> ApiErr {
    err(StatusCode::BAD_REQUEST, msg)
}
fn nf(what: &str) -> ApiErr {
    err(StatusCode::NOT_FOUND, &format!("{what} not found"))
}

type R<T = Json<Value>> = Result<T, ApiErr>;
fn ok() -> R {
    Ok(Json(json!({ "ok": true })))
}

pub struct ApiAuth {
    pub name: String,
    write: bool,
}

impl ApiAuth {
    fn w(&self) -> Result<(), ApiErr> {
        if self.write { Ok(()) } else { Err(err(StatusCode::FORBIDDEN, "token has read-only scope")) }
    }
}

#[async_trait]
impl FromRequestParts<S> for ApiAuth {
    type Rejection = ApiErr;
    async fn from_request_parts(parts: &mut Parts, s: &S) -> Result<Self, ApiErr> {
        let tok = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .unwrap_or("");
        let row: Option<(i64, String, String)> =
            sqlx::query_as("UPDATE api_tokens SET last_used_at = now() WHERE token_hash = $1 AND active RETURNING id, name, scope")
                .bind(token_hash(tok))
                .fetch_optional(&s.db)
                .await?;
        let (id, name, scope) = row.ok_or(err(StatusCode::UNAUTHORIZED, "invalid or missing token"))?;
        s.api_rate.hit(id).map_err(|sec| ApiErr(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded".into(), Some(sec)))?;
        Ok(ApiAuth { name, write: scope == "write" })
    }
}

// ───────────────────────── разбор JSON-полей ─────────────────────────

/// None — ключа нет; Some(None) — null/пусто (очистить); Some(Some(s)) — значение.
fn gs(m: &Obj, k: &str) -> Result<Option<Option<String>>, ApiErr> {
    Ok(match m.get(k) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(nonempty(s)),
        Some(Value::Number(n)) => Some(Some(n.to_string())),
        Some(_) => return Err(bad(&format!("{k}: expected string"))),
    })
}

fn gi(m: &Obj, k: &str) -> Result<Option<Option<i64>>, ApiErr> {
    Ok(match m.get(k) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Number(n)) => Some(Some(n.as_i64().ok_or_else(|| bad(&format!("{k}: expected integer")))?)),
        Some(Value::String(s)) if s.trim().is_empty() => Some(None),
        Some(Value::String(s)) => Some(Some(s.trim().parse().map_err(|_| bad(&format!("{k}: expected integer")))?)),
        Some(_) => return Err(bad(&format!("{k}: expected integer"))),
    })
}

fn parse_date(s: &str) -> Result<NaiveDate, ApiErr> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| bad("date must be YYYY-MM-DD"))
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>, ApiErr> {
    DateTime::parse_from_rfc3339(s.trim())
        .map(|d| d.with_timezone(&Utc))
        .ok()
        .or_else(|| parse_local(s.trim()))
        .ok_or_else(|| bad("datetime must be RFC 3339, e.g. 2026-11-24T10:00:00+03:00"))
}

fn obj(v: Value) -> Result<Obj, ApiErr> {
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(bad("JSON object expected")),
    }
}

#[derive(Clone, Copy)]
enum K {
    T,  // text
    I,  // int4
    B,  // bigint
    D,  // date
    Z,  // timestamptz
    F,  // bool
}

/// PATCH-обновление только присланных ключей из белого списка. Ok(false) — запись не найдена.
async fn patch(db: &PgPool, table: &str, id: i64, m: &Obj, allowed: &[(&str, K)]) -> Result<bool, ApiErr> {
    let mut qb = QueryBuilder::<Postgres>::new(format!("UPDATE {table} SET "));
    let mut n = 0;
    for (key, kind) in allowed {
        if !m.contains_key(*key) {
            continue;
        }
        if n > 0 {
            qb.push(", ");
        }
        n += 1;
        qb.push(format!("{key} = "));
        match kind {
            K::T => { qb.push_bind(gs(m, key)?.flatten()); }
            K::I => { qb.push_bind(gi(m, key)?.flatten().map(|v| v as i32)); }
            K::B => { qb.push_bind(gi(m, key)?.flatten()); }
            K::D => { qb.push_bind(gs(m, key)?.flatten().map(|v| parse_date(&v)).transpose()?); }
            K::Z => { qb.push_bind(gs(m, key)?.flatten().map(|v| parse_ts(&v)).transpose()?); }
            K::F => {
                let v = match m.get(*key) { Some(Value::Bool(b)) => *b, _ => return Err(bad(&format!("{key}: expected boolean"))) };
                qb.push_bind(v);
            }
        }
    }
    if n == 0 {
        return Err(bad("no updatable fields in body"));
    }
    qb.push(" WHERE id = ").push_bind(id);
    Ok(qb.build().execute(db).await?.rows_affected() > 0)
}

// ───────────────────────── JSON из SQL ─────────────────────────

async fn one(db: &PgPool, sql: &str, id: i64) -> R<Value> {
    let v: Option<Value> = sqlx::query_scalar(&format!("SELECT to_jsonb(t) FROM ({sql}) t")).bind(id).fetch_optional(db).await?;
    v.ok_or_else(|| nf("resource"))
}

async fn all(db: &PgPool, sql: &str) -> R {
    let v: Value = sqlx::query_scalar(&format!("SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM ({sql}) t")).fetch_one(db).await?;
    Ok(Json(v))
}

type Q = Query<HashMap<String, String>>;

fn qi(q: &HashMap<String, String>, k: &str) -> Result<Option<i64>, ApiErr> {
    match q.get(k).map(|v| v.trim()).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => v.parse().map(Some).map_err(|_| bad(&format!("{k}: expected integer"))),
    }
}
fn qs<'a>(q: &'a HashMap<String, String>, k: &str) -> Option<&'a str> {
    q.get(k).map(|v| v.trim()).filter(|v| !v.is_empty())
}
fn qt(q: &HashMap<String, String>, k: &str) -> Result<Option<DateTime<Utc>>, ApiErr> {
    qs(q, k).map(parse_ts).transpose()
}

/// Список с пагинацией. `from_where` — «таблицы … WHERE …» (вызывается дважды: для count и для выборки).
async fn page(
    db: &PgPool,
    q: &HashMap<String, String>,
    cols: &str,
    order: &str,
    from_where: impl Fn(&mut QueryBuilder<'_, Postgres>),
) -> R {
    let limit = qi(q, "limit")?.unwrap_or(50).clamp(1, 200);
    let offset = qi(q, "offset")?.unwrap_or(0).max(0);
    let mut c = QueryBuilder::<Postgres>::new("SELECT count(*) FROM ");
    from_where(&mut c);
    let total: i64 = c.build_query_scalar().fetch_one(db).await?;
    let mut qb = QueryBuilder::<Postgres>::new("SELECT COALESCE(jsonb_agg(to_jsonb(t)), '[]'::jsonb) FROM (SELECT ");
    qb.push(cols).push(" FROM ");
    from_where(&mut qb);
    qb.push(format!(" ORDER BY {order} LIMIT {limit} OFFSET {offset}) t"));
    let items: Value = qb.build_query_scalar().fetch_one(db).await?;
    Ok(Json(json!({ "items": items, "total": total, "limit": limit, "offset": offset })))
}

fn order_by(q: &HashMap<String, String>, allowed: &[(&str, &str)], default: &str) -> String {
    let col = allowed.iter().find(|(k, _)| Some(*k) == qs(q, "sort")).map(|(_, c)| *c).unwrap_or(default);
    let dir = if qs(q, "dir") == Some("desc") { "DESC" } else { "ASC" };
    format!("{col} {dir}, 1 ASC")
}

// ───────────────────────── маршруты ─────────────────────────

pub fn router() -> Router<S> {
    Router::new()
        .route("/api/v1/ping", get(ping))
        .route("/api/v1/me", get(me))
        .route("/api/v1/openapi.json", get(openapi))
        // справочники
        .route("/api/v1/vacancies", get(vacancies_list).post(vacancy_create))
        .route("/api/v1/vacancies/:id", get(vacancy_get).patch(vacancy_patch))
        .route("/api/v1/funnels", get(funnels))
        .route("/api/v1/statuses", get(statuses))
        .route("/api/v1/reject-reasons", get(reasons))
        .route("/api/v1/users", get(users))
        .route("/api/v1/custom-fields", get(custom_fields))
        .route("/api/v1/message-templates", get(templates))
        // соискатели
        .route("/api/v1/candidates", get(candidates_list).post(candidate_upsert))
        .route("/api/v1/candidates/:id", get(candidate_get).patch(candidate_patch).delete(candidate_delete))
        .route("/api/v1/candidates/:id/archive", post(candidate_archive))
        .route("/api/v1/candidates/:id/unarchive", post(candidate_unarchive))
        .route("/api/v1/candidates/:id/consent", post(candidate_consent))
        .route("/api/v1/candidates/:id/custom", post(candidate_custom))
        .route("/api/v1/candidates/:id/external", post(candidate_external))
        // отклики и статусы
        .route("/api/v1/candidates/:id/applications", get(cand_applications).post(application_create))
        .route("/api/v1/candidates/:id/status", post(candidate_status))
        .route("/api/v1/applications", get(applications_list))
        .route("/api/v1/applications/:id/status", post(application_status))
        .route("/api/v1/applications/:id", axum::routing::delete(application_delete))
        // история, задачи, собеседования, офферы, файлы
        .route("/api/v1/candidates/:id/activities", get(activities_list).post(activity_create))
        .route("/api/v1/activities/:id", axum::routing::delete(activity_delete))
        .route("/api/v1/candidates/:id/scorecards", get(scorecards_list).post(scorecard_create))
        .route("/api/v1/candidates/:id/tasks", post(task_create_for))
        .route("/api/v1/tasks", get(tasks_list).post(task_create))
        .route("/api/v1/tasks/:id", axum::routing::patch(task_patch).delete(task_delete))
        .route("/api/v1/interviews", get(interviews_list).post(interview_create))
        .route("/api/v1/interviews/:id", get(interview_get).patch(interview_patch).delete(interview_delete))
        .route("/api/v1/candidates/:id/offers", get(offers_list).post(offer_create))
        .route("/api/v1/offers/:id", axum::routing::patch(offer_patch).delete(offer_delete))
        .route("/api/v1/candidates/:id/files", get(files_list).post(file_upload).layer(DefaultBodyLimit::max(30 * 1024 * 1024)))
        .route("/api/v1/files/:id", get(file_download).delete(file_delete))
}

async fn ping(_a: ApiAuth) -> Json<Value> {
    Json(json!({ "ok": true, "service": "hireflow", "version": 1 }))
}

async fn me(a: ApiAuth) -> Json<Value> {
    Json(json!({ "token": a.name, "scope": if a.write { "write" } else { "read" } }))
}

async fn openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/json; charset=utf-8")], include_str!("openapi.json")).into_response()
}

// ───────────────────────── справочники ─────────────────────────

async fn funnels(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT f.id, f.name, f.is_default, \
        (SELECT COALESCE(jsonb_agg(jsonb_build_object('id', st.id, 'name', st.name, 'group', st.grp, 'color', st.color, \
         'is_hired', st.is_hired, 'interview_state', st.interview_state) ORDER BY st.sort, st.id), '[]'::jsonb) FROM statuses st WHERE st.funnel_id = f.id) AS statuses \
        FROM funnels f WHERE NOT f.archived ORDER BY f.is_default DESC, f.id").await
}

async fn statuses(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT s.id, s.funnel_id, s.name, s.grp AS \"group\", s.color, s.is_hired, s.interview_state FROM statuses s \
        JOIN funnels f ON f.id = s.funnel_id WHERE NOT f.archived ORDER BY s.funnel_id, s.sort, s.id").await
}

async fn reasons(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT id, name FROM reject_reasons WHERE active AND kind = 'reject' ORDER BY sort, id").await
}

async fn users(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT id, name, email, role FROM users WHERE active ORDER BY name").await
}

async fn custom_fields(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT id, name, kind, options FROM custom_fields ORDER BY sort, id").await
}

async fn templates(State(s): State<S>, _a: ApiAuth) -> R {
    all(&s.db, "SELECT id, name, body FROM message_templates ORDER BY sort, id").await
}

// ───────────────────────── вакансии ─────────────────────────

const VAC_COLS: &str = "v.id, v.title, v.company, v.department, v.city, v.address, v.employment, v.salary_from, v.salary_to, v.currency, \
    v.description, v.status, v.owner_id, v.funnel_id, f.name AS funnel, v.plan_hires, v.deadline, v.created_at, \
    v.apply_token IS NOT NULL AS public_form, \
    (SELECT count(*) FROM applications a WHERE a.vacancy_id = v.id) AS candidates, \
    (SELECT count(*) FROM applications a JOIN statuses s ON s.id = a.status_id WHERE a.vacancy_id = v.id AND s.is_hired) AS hired";

async fn vacancies_list(State(s): State<S>, _a: ApiAuth, Query(q): Q) -> R {
    let status = qs(&q, "status").map(String::from);
    page(&s.db, &q, VAC_COLS, &order_by(&q, &[("created", "v.created_at"), ("title", "v.title")], "v.id"), |qb| {
        qb.push("vacancies v JOIN funnels f ON f.id = v.funnel_id WHERE TRUE");
        match &status {
            Some(st) => { qb.push(" AND v.status = ").push_bind(st.clone()); }
            None => { qb.push(" AND v.status <> 'archived'"); }
        }
    })
    .await
}

async fn vacancy_get(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    one(&s.db, &format!("SELECT {VAC_COLS} FROM vacancies v JOIN funnels f ON f.id = v.funnel_id WHERE v.id = $1"), id).await.map(Json)
}

const VAC_FIELDS: &[(&str, K)] = &[
    ("title", K::T), ("company", K::T), ("department", K::T), ("city", K::T), ("address", K::T), ("employment", K::T),
    ("salary_from", K::I), ("salary_to", K::I), ("description", K::T), ("status", K::T), ("owner_id", K::B),
    ("funnel_id", K::B), ("plan_hires", K::I), ("deadline", K::D),
];

fn check_vacancy(m: &Obj) -> Result<(), ApiErr> {
    if let Some(Some(st)) = gs(m, "status")? {
        if !["active", "paused", "archived"].contains(&st.as_str()) {
            return Err(bad("status: active|paused|archived"));
        }
    }
    Ok(())
}

async fn vacancy_create(State(s): State<S>, a: ApiAuth, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_vacancy(&m)?;
    let title = gs(&m, "title")?.flatten().ok_or_else(|| bad("title is required"))?;
    let funnel_id = match gi(&m, "funnel_id")?.flatten() {
        Some(f) => f,
        None => funnel::default_funnel(&s.db).await?,
    };
    let id: i64 = sqlx::query_scalar("INSERT INTO vacancies (title, funnel_id) VALUES ($1, $2) RETURNING id").bind(title).bind(funnel_id).fetch_one(&s.db).await
        .map_err(|e| match e { sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("funnel_id not found"), e => e.into() })?;
    let mut rest = m.clone();
    rest.remove("title");
    rest.remove("funnel_id");
    if rest.keys().any(|k| VAC_FIELDS.iter().any(|(f, _)| f == k)) {
        patch(&s.db, "vacancies", id, &rest, VAC_FIELDS).await?;
    }
    sqlx::query("UPDATE vacancies SET archived_at = CASE WHEN status = 'archived' THEN now() END WHERE id = $1").bind(id).execute(&s.db).await?;
    vacancy_get(State(s), a, Path(id)).await
}

async fn vacancy_patch(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_vacancy(&m)?;
    if m.get("title").map(|t| t.as_str().map(|x| x.trim().is_empty()).unwrap_or(true)).unwrap_or(false) {
        return Err(bad("title cannot be empty"));
    }
    if !patch(&s.db, "vacancies", id, &m, VAC_FIELDS).await? {
        return Err(nf("vacancy"));
    }
    sqlx::query("UPDATE vacancies SET archived_at = CASE WHEN status = 'archived' THEN COALESCE(archived_at, now()) END WHERE id = $1").bind(id).execute(&s.db).await?;
    vacancy_get(State(s), a, Path(id)).await
}

// ───────────────────────── соискатели ─────────────────────────

const CAND_COLS: &str = "c.id, c.full_name, c.birth_date, c.email, c.phone, c.telegram, c.city, c.job_title, c.company, c.experience, \
    c.salary_expectation, c.currency, c.source, c.link, c.summary, c.tags, c.rating, c.owner_id, c.status_id, \
    (SELECT st.name FROM statuses st WHERE st.id = c.status_id) AS status, c.consent, c.consent_at, c.custom, c.archived, c.viewed, \
    c.created_at, c.updated_at";

async fn candidates_list(State(s): State<S>, _a: ApiAuth, Query(q): Q) -> R {
    let text = qs(&q, "q").map(|t| format!("%{}%", like_escape(&t.to_lowercase())));
    let (status, vacancy, owner) = (qi(&q, "status_id")?, qi(&q, "vacancy_id")?, qi(&q, "owner_id")?);
    let (source, city, tag) = (qs(&q, "source").map(String::from), qs(&q, "city").map(String::from), qs(&q, "tag").map(|t| t.to_lowercase()));
    let phone = qs(&q, "phone").and_then(phone_key);
    if qs(&q, "phone").is_some() && phone.is_none() {
        return Err(bad("phone: cannot parse"));
    }
    let email = qs(&q, "email").map(|e| e.to_lowercase());
    let ext = match (qs(&q, "external_system"), qs(&q, "external_id")) {
        (Some(a), Some(b)) => Some((a.to_string(), b.to_string())),
        (None, None) => None,
        _ => return Err(bad("pass both external_system and external_id")),
    };
    let (updated_since, created_since) = (qt(&q, "updated_since")?, qt(&q, "created_since")?);
    let archived = qs(&q, "archived").unwrap_or("false").to_string();
    page(&s.db, &q, CAND_COLS, &order_by(&q, &[("id", "c.id"), ("updated", "c.updated_at"), ("created", "c.created_at"), ("name", "c.full_name")], "c.id"), |qb| {
        qb.push("candidates c WHERE TRUE");
        match archived.as_str() {
            "true" => { qb.push(" AND c.archived"); }
            "all" => {}
            _ => { qb.push(" AND NOT c.archived"); }
        }
        if let Some(t) = &text { qb.push(" AND c.search LIKE ").push_bind(t.clone()).push(" ESCAPE '\\'"); }
        if let Some(x) = status { qb.push(" AND c.status_id = ").push_bind(x); }
        if let Some(x) = owner { qb.push(" AND c.owner_id = ").push_bind(x); }
        if let Some(x) = vacancy { qb.push(" AND EXISTS (SELECT 1 FROM applications ap WHERE ap.candidate_id = c.id AND ap.vacancy_id = ").push_bind(x).push(")"); }
        if let Some(x) = &source { qb.push(" AND c.source = ").push_bind(x.clone()); }
        if let Some(x) = &city { qb.push(" AND c.city = ").push_bind(x.clone()); }
        if let Some(x) = &tag { qb.push(" AND ").push_bind(x.clone()).push(" = ANY(c.tags)"); }
        if let Some(x) = &phone { qb.push(" AND c.phone_norm = ").push_bind(x.clone()); }
        if let Some(x) = &email { qb.push(" AND c.email_norm = ").push_bind(x.clone()); }
        if let Some((a, b)) = &ext {
            qb.push(" AND EXISTS (SELECT 1 FROM external_refs er WHERE er.candidate_id = c.id AND er.system = ").push_bind(a.clone()).push(" AND er.ext_id = ").push_bind(b.clone()).push(")");
        }
        if let Some(x) = updated_since { qb.push(" AND c.updated_at >= ").push_bind(x); }
        if let Some(x) = created_since { qb.push(" AND c.created_at >= ").push_bind(x); }
    })
    .await
}

async fn candidate_get(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    one(
        &s.db,
        &format!(
            "SELECT {CAND_COLS}, \
             (SELECT COALESCE(jsonb_agg(jsonb_build_object('id', ap.id, 'vacancy_id', ap.vacancy_id, 'vacancy', v.title, 'status_id', ap.status_id, \
                'status', s.name, 'group', s.grp, 'reject_reason', r.name, 'reject_comment', ap.reject_comment, 'created_at', ap.created_at, 'moved_at', ap.moved_at) \
                ORDER BY ap.id), '[]'::jsonb) FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id \
                LEFT JOIN statuses s ON s.id = ap.status_id LEFT JOIN reject_reasons r ON r.id = ap.reject_reason_id WHERE ap.candidate_id = c.id) AS applications, \
             (SELECT COALESCE(jsonb_agg(jsonb_build_object('system', er.system, 'id', er.ext_id)), '[]'::jsonb) FROM external_refs er WHERE er.candidate_id = c.id) AS external \
             FROM candidates c WHERE c.id = $1"
        ),
        id,
    )
    .await
    .map(Json)
    .map_err(|_| nf("candidate"))
}

/// Накладывает присланные поля на заготовку.
fn apply_cand(nc: &mut NewCand, m: &Obj) -> Result<(), ApiErr> {
    if let Some(v) = gs(m, "full_name")? { nc.full_name = v.unwrap_or_default(); }
    if let Some(v) = gs(m, "email")? { nc.email = v; }
    if let Some(v) = gs(m, "phone")? { nc.phone = v; }
    if let Some(v) = gs(m, "telegram")? { nc.telegram = v; }
    if let Some(v) = gs(m, "city")? { nc.city = v; }
    if let Some(v) = gs(m, "job_title")? { nc.job_title = v; }
    if let Some(v) = gs(m, "company")? { nc.company = v; }
    if let Some(v) = gs(m, "source")? { nc.source = v; }
    if let Some(v) = gs(m, "link")? { nc.link = v; }
    if let Some(v) = gs(m, "summary")? { nc.summary = v; }
    if let Some(v) = gs(m, "birth_date")? { nc.birth_date = v.map(|d| parse_date(&d)).transpose()?; }
    if let Some(v) = gs(m, "experience")? {
        if let Some(e) = &v {
            if !crate::view::EXPERIENCES.iter().any(|(k, _)| k == e) {
                return Err(bad("experience: none|lt1|1-3|3-5|5-10|10plus"));
            }
        }
        nc.experience = v;
    }
    if let Some(v) = gi(m, "salary_expectation")? { nc.salary = v.map(|x| x as i32); }
    if let Some(v) = gi(m, "rating")? { nc.rating = v.unwrap_or(0).clamp(0, 5) as i32; }
    if let Some(v) = gi(m, "owner_id")? { nc.owner_id = v; }
    if let Some(t) = m.get("tags") {
        nc.tags = match t {
            Value::Array(a) => normalize_tags(&a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(",")),
            Value::String(s) => normalize_tags(s),
            Value::Null => Vec::new(),
            _ => return Err(bad("tags: expected array of strings")),
        };
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct CandRow {
    full_name: String,
    birth_date: Option<NaiveDate>,
    email: Option<String>,
    phone: Option<String>,
    telegram: Option<String>,
    city: Option<String>,
    job_title: Option<String>,
    company: Option<String>,
    experience: Option<String>,
    salary_expectation: Option<i32>,
    source: Option<String>,
    link: Option<String>,
    summary: Option<String>,
    tags: Vec<String>,
    rating: i32,
    owner_id: Option<i64>,
}

async fn load_nc(db: &PgPool, id: i64) -> Result<NewCand, ApiErr> {
    let r: CandRow = sqlx::query_as(
        "SELECT full_name, birth_date, email, phone, telegram, city, job_title, company, experience, salary_expectation, source, link, summary, tags, rating, owner_id \
         FROM candidates WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| nf("candidate"))?;
    Ok(NewCand {
        full_name: r.full_name, birth_date: r.birth_date, email: r.email, phone: r.phone, telegram: r.telegram, city: r.city,
        job_title: r.job_title, company: r.company, experience: r.experience, salary: r.salary_expectation, source: r.source,
        link: r.link, summary: r.summary, tags: r.tags, rating: r.rating, owner_id: r.owner_id,
    })
}

async fn attach_external(db: &PgPool, cid: i64, m: &Obj) -> Result<(), ApiErr> {
    if let Some(e) = m.get("external") {
        let eo = e.as_object().ok_or_else(|| bad("external: expected {system, id}"))?;
        let (sys, ext) = (gs(eo, "system")?.flatten(), gs(eo, "id")?.flatten());
        let (Some(sys), Some(ext)) = (sys, ext) else { return Err(bad("external: system and id are required")) };
        sqlx::query("INSERT INTO external_refs (candidate_id, system, ext_id) VALUES ($1,$2,$3) ON CONFLICT (system, ext_id) DO NOTHING").bind(cid).bind(sys).bind(ext).execute(db).await?;
    }
    Ok(())
}

/// Создаёт или находит соискателя (по external → телефону → email). `update_existing: true` — обновить найденного присланными полями.
async fn candidate_upsert(State(s): State<S>, a: ApiAuth, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let mut nc = NewCand::default();
    apply_cand(&mut nc, &m)?;
    if nc.full_name.is_empty() {
        return Err(bad("full_name is required"));
    }
    if nc.phone.is_none() && nc.email.is_none() && nc.telegram.is_none() && !m.contains_key("external") {
        return Err(bad("need phone, email, telegram or external"));
    }
    if nc.source.is_none() {
        nc.source = Some(a.name.clone());
    }
    let by_ext: Option<i64> = match m.get("external").and_then(|e| e.as_object()) {
        Some(eo) => match (gs(eo, "system")?.flatten(), gs(eo, "id")?.flatten()) {
            (Some(sys), Some(ext)) => sqlx::query_scalar("SELECT candidate_id FROM external_refs WHERE system = $1 AND ext_id = $2").bind(sys).bind(ext).fetch_optional(&s.db).await?,
            _ => None,
        },
        None => None,
    };
    let found = match by_ext {
        Some(id) => Some(id),
        None => find_duplicate(&s.db, &nc, None).await?.map(|(id, _)| id),
    };
    let (id, created) = match found {
        Some(id) => {
            if m.get("update_existing") == Some(&Value::Bool(true)) {
                let mut cur = load_nc(&s.db, id).await?;
                let mut upd = m.clone();
                upd.remove("source");
                apply_cand(&mut cur, &upd)?;
                update_row(&s.db, id, &cur).await?;
                crate::events::candidate_updated(&s.db, id);
            }
            (id, false)
        }
        None => {
            let id = insert(&s.db, &nc).await?;
            funnel::log_activity(&s.db, id, None, None, "system", &format!("Добавлен через API ({})", a.name)).await?;
            crate::events::candidate_created(&s.db, id);
            (id, true)
        }
    };
    attach_external(&s.db, id, &m).await?;
    let mut app = false;
    if let Some(vid) = gi(&m, "vacancy_id")?.flatten() {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM vacancies WHERE id = $1)").bind(vid).fetch_one(&s.db).await?;
        if !exists {
            return Err(bad("vacancy_id not found"));
        }
        app = funnel::add_to_vacancy(&s.db, None, id, vid, Some(None)).await?;
    }
    Ok(Json(json!({ "id": id, "created": created, "application_created": app })))
}

async fn candidate_patch(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let mut nc = load_nc(&s.db, id).await?;
    apply_cand(&mut nc, &m)?;
    if nc.full_name.is_empty() {
        return Err(bad("full_name cannot be empty"));
    }
    if let Some((other, name)) = find_duplicate(&s.db, &nc, Some(id)).await? {
        return Err(err(StatusCode::CONFLICT, &format!("contacts belong to another candidate #{other} ({name})")));
    }
    update_row(&s.db, id, &nc).await?;
    attach_external(&s.db, id, &m).await?;
    crate::events::candidate_updated(&s.db, id);
    candidate_get(State(s), a, Path(id)).await
}

async fn candidate_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    let stored: Vec<String> = sqlx::query_scalar("SELECT stored FROM files WHERE candidate_id = $1").bind(id).fetch_all(&s.db).await?;
    if sqlx::query("DELETE FROM candidates WHERE id = $1").bind(id).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("candidate"));
    }
    for f in stored {
        let _ = tokio::fs::remove_file(crate::routes::extras::upload_dir().join(f)).await;
    }
    ok()
}

async fn set_archived(s: &S, a: &ApiAuth, id: i64, v: bool) -> R {
    a.w()?;
    if sqlx::query("UPDATE candidates SET archived = $2, updated_at = now() WHERE id = $1").bind(id).bind(v).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("candidate"));
    }
    crate::events::candidate_updated(&s.db, id);
    ok()
}
async fn candidate_archive(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    set_archived(&s, &a, id, true).await
}
async fn candidate_unarchive(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    set_archived(&s, &a, id, false).await
}

async fn candidate_consent(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let st = gs(&m, "state")?.flatten().unwrap_or_default();
    if !["none", "requested", "given"].contains(&st.as_str()) {
        return Err(bad("state: none|requested|given"));
    }
    if sqlx::query("UPDATE candidates SET consent = $2, consent_at = CASE WHEN $2 = 'given' THEN now() ELSE consent_at END, updated_at = now() WHERE id = $1").bind(id).bind(&st).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("candidate"));
    }
    funnel::log_activity(&s.db, id, None, None, "system", &format!("Согласие на обработку ПДн: {st} ({})", a.name)).await?;
    ok()
}

/// Значения доп. полей: `{"<id поля>": "значение" | null}`.
async fn candidate_custom(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM custom_fields").fetch_all(&s.db).await?;
    let mut upd = Map::new();
    for (k, val) in m {
        let fid: i64 = k.parse().map_err(|_| bad("keys must be custom field ids"))?;
        if !ids.contains(&fid) {
            return Err(bad(&format!("custom field {k} not found")));
        }
        upd.insert(k, match val { Value::String(s) if s.trim().is_empty() => Value::Null, Value::Number(n) => Value::String(n.to_string()), o => o });
    }
    if sqlx::query("UPDATE candidates SET custom = jsonb_strip_nulls(custom || $2), updated_at = now() WHERE id = $1").bind(id).bind(Value::Object(upd)).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("candidate"));
    }
    crate::events::candidate_updated(&s.db, id);
    ok()
}

async fn candidate_external(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let (sys, ext) = (gs(&m, "system")?.flatten(), gs(&m, "id")?.flatten());
    let (Some(sys), Some(ext)) = (sys, ext) else { return Err(bad("system and id are required")) };
    let owner: Option<i64> = sqlx::query_scalar("SELECT candidate_id FROM external_refs WHERE system = $1 AND ext_id = $2").bind(&sys).bind(&ext).fetch_optional(&s.db).await?;
    match owner {
        Some(o) if o != id => Err(err(StatusCode::CONFLICT, &format!("already linked to candidate #{o}"))),
        Some(_) => ok(),
        None => {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(id).fetch_one(&s.db).await?;
            if !exists {
                return Err(nf("candidate"));
            }
            sqlx::query("INSERT INTO external_refs (candidate_id, system, ext_id) VALUES ($1,$2,$3)").bind(id).bind(sys).bind(ext).execute(&s.db).await?;
            ok()
        }
    }
}

// ───────────────────────── отклики и статусы ─────────────────────────

const APP_COLS: &str = "ap.id, ap.candidate_id, c.full_name, ap.vacancy_id, v.title AS vacancy, ap.status_id, s.name AS status, s.grp AS \"group\", \
    ap.reject_reason_id, rr.name AS reject_reason, ap.reject_comment, ap.created_at, ap.moved_at";
const APP_FROM: &str = "applications ap JOIN candidates c ON c.id = ap.candidate_id JOIN vacancies v ON v.id = ap.vacancy_id \
    LEFT JOIN statuses s ON s.id = ap.status_id LEFT JOIN reject_reasons rr ON rr.id = ap.reject_reason_id WHERE TRUE";

async fn applications_list(State(s): State<S>, _a: ApiAuth, Query(q): Q) -> R {
    let (cand, vac, st) = (qi(&q, "candidate_id")?, qi(&q, "vacancy_id")?, qi(&q, "status_id")?);
    let since = qt(&q, "moved_since")?;
    page(&s.db, &q, APP_COLS, &order_by(&q, &[("moved", "ap.moved_at"), ("created", "ap.created_at")], "ap.id"), |qb| {
        qb.push(APP_FROM);
        if let Some(x) = cand { qb.push(" AND ap.candidate_id = ").push_bind(x); }
        if let Some(x) = vac { qb.push(" AND ap.vacancy_id = ").push_bind(x); }
        if let Some(x) = st { qb.push(" AND ap.status_id = ").push_bind(x); }
        if let Some(x) = since { qb.push(" AND ap.moved_at >= ").push_bind(x); }
    })
    .await
}

async fn cand_applications(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    all(&s.db, &format!("SELECT {APP_COLS} FROM {APP_FROM} AND ap.candidate_id = {id} ORDER BY ap.id")).await
}

async fn application_create(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let vid = gi(&m, "vacancy_id")?.flatten().ok_or_else(|| bad("vacancy_id is required"))?;
    let exists: (bool, bool) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1), EXISTS(SELECT 1 FROM vacancies WHERE id = $2)").bind(id).bind(vid).fetch_one(&s.db).await?;
    if !exists.0 { return Err(nf("candidate")); }
    if !exists.1 { return Err(bad("vacancy_id not found")); }
    // status_id не задан — отклик «Новый»; status_id: 0/null явно — тоже новый
    let status = Some(gi(&m, "status_id")?.flatten().filter(|x| *x > 0));
    let created = funnel::add_to_vacancy(&s.db, None, id, vid, status).await?;
    let app: i64 = sqlx::query_scalar("SELECT id FROM applications WHERE candidate_id = $1 AND vacancy_id = $2").bind(id).bind(vid).fetch_one(&s.db).await?;
    Ok(Json(json!({ "application_id": app, "created": created })))
}

/// Общая смена статуса: по application_id или vacancy_id, статус по id или названию в воронке отклика.
async fn do_status(s: &S, cid: i64, m: &Obj, forced_app: Option<i64>) -> R {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(cid).fetch_one(&s.db).await?;
    if !exists {
        return Err(nf("candidate"));
    }
    let vac = gi(m, "vacancy_id")?.flatten();
    let app_id = match (forced_app.or(gi(m, "application_id")?.flatten()), vac) {
        (Some(a), _) => {
            let ok_: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM applications WHERE id = $1 AND candidate_id = $2)").bind(a).bind(cid).fetch_one(&s.db).await?;
            if !ok_ { return Err(bad("application does not belong to this candidate")); }
            Some(a)
        }
        (None, Some(v)) => Some(sqlx::query_scalar("SELECT id FROM applications WHERE candidate_id = $1 AND vacancy_id = $2").bind(cid).bind(v).fetch_optional(&s.db).await?.ok_or_else(|| bad("candidate has no application for this vacancy"))?),
        _ => None,
    };
    let funnel_id: Option<i64> = match app_id {
        Some(a) => sqlx::query_scalar("SELECT v.funnel_id FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.id = $1").bind(a).fetch_optional(&s.db).await?,
        None => None,
    };
    let status_id: Option<i64> = match (m.get("status_id"), gs(m, "status_name")?.flatten()) {
        (Some(Value::Null), _) => None, // явный null — «Новый»
        (Some(_), _) => gi(m, "status_id")?.flatten(),
        (None, Some(name)) => {
            let f = match funnel_id { Some(f) => f, None => funnel::default_funnel(&s.db).await? };
            Some(sqlx::query_scalar("SELECT id FROM statuses WHERE funnel_id = $1 AND lower(name) = lower($2) LIMIT 1").bind(f).bind(&name).fetch_optional(&s.db).await?.ok_or_else(|| bad("status_name not found in funnel"))?)
        }
        (None, None) => return Err(bad("status_id or status_name is required")),
    };
    if let Some(sid) = status_id {
        let ok_: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM statuses WHERE id = $1)").bind(sid).fetch_one(&s.db).await?;
        if !ok_ { return Err(bad("status_id not found")); }
    }
    let reason: Option<i64> = match gs(m, "reason")?.flatten() {
        Some(r) => sqlx::query_scalar("SELECT id FROM reject_reasons WHERE lower(name) = lower($1) AND kind = 'reject' LIMIT 1").bind(r).fetch_optional(&s.db).await?,
        None => gi(m, "reason_id")?.flatten(),
    };
    funnel::apply_status(&s.db, None, cid, app_id, status_id, reason, gs(m, "comment")?.flatten()).await?;
    ok()
}

async fn candidate_status(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    do_status(&s, id, &obj(v)?, None).await
}

async fn application_status(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let cid: i64 = sqlx::query_scalar("SELECT candidate_id FROM applications WHERE id = $1").bind(id).fetch_optional(&s.db).await?.ok_or_else(|| nf("application"))?;
    do_status(&s, cid, &obj(v)?, Some(id)).await
}

async fn application_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    let row: Option<(i64, String)> = sqlx::query_as("DELETE FROM applications ap USING vacancies v WHERE ap.id = $1 AND v.id = ap.vacancy_id RETURNING ap.candidate_id, v.title").bind(id).fetch_optional(&s.db).await?;
    let (cid, title) = row.ok_or_else(|| nf("application"))?;
    funnel::log_activity(&s.db, cid, None, None, "system", &format!("Убран из вакансии «{title}» ({})", a.name)).await?;
    ok()
}

// ───────────────────────── история ─────────────────────────

const ACT_COLS: &str = "a.id, a.candidate_id, a.application_id, a.user_id, a.kind, a.body, a.occurred_at, a.source, a.external_id";

async fn activities_list(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>, Query(q): Q) -> R {
    let kind = qs(&q, "kind").map(String::from);
    page(&s.db, &q, ACT_COLS, &format!("a.occurred_at {}, a.id DESC", if qs(&q, "dir") == Some("asc") { "ASC" } else { "DESC" }), |qb| {
        qb.push("activities a WHERE a.candidate_id = ").push_bind(id);
        if let Some(k) = &kind { qb.push(" AND a.kind = ").push_bind(k.clone()); }
    })
    .await
}

/// Запись в историю. `external_id` (+`source`) делает отправку идемпотентной: повтор вернёт `duplicate: true`.
async fn activity_create(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let kind = gs(&m, "kind")?.flatten().unwrap_or_default();
    if !["note", "call", "chat", "email", "meeting"].contains(&kind.as_str()) {
        return Err(bad("kind: note|call|chat|email|meeting"));
    }
    let body = gs(&m, "body")?.flatten().ok_or_else(|| bad("body is required"))?;
    let at = gs(&m, "occurred_at")?.flatten().map(|t| parse_ts(&t)).transpose()?;
    let ext = gs(&m, "external_id")?.flatten();
    let source = gs(&m, "source")?.flatten().unwrap_or_else(|| a.name.clone());
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(id).fetch_one(&s.db).await?;
    if !exists {
        return Err(nf("candidate"));
    }
    match crate::ops::add_activity(&s.db, id, None, &kind, &body, at, Some(&source), ext.as_deref()).await? {
        Some(aid) => Ok(Json(json!({ "id": aid, "duplicate": false }))),
        None => Ok(Json(json!({ "duplicate": true }))),
    }
}

async fn activity_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    if sqlx::query("DELETE FROM activities WHERE id = $1 AND kind NOT IN ('stage', 'system')").bind(id).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("activity"));
    }
    ok()
}

// ───────────────────────── оценки (scorecards) ─────────────────────────

/// Структурные оценки кандидата: рекомендация, оценки 1–5 по критериям, средний балл.
async fn scorecards_list(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    let rows: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(t ORDER BY t.created_at DESC), '[]'::jsonb) FROM (SELECT sc.id, sc.candidate_id, sc.vacancy_id, sc.recommendation, sc.criteria, sc.comment, sc.created_at, \
           u.name AS author, (SELECT round(avg(value::numeric), 2)::float8 FROM jsonb_each_text(sc.criteria)) AS avg \
         FROM scorecards sc LEFT JOIN users u ON u.id = sc.user_id WHERE sc.candidate_id = $1) t",
    )
    .bind(id)
    .fetch_one(&s.db)
    .await?;
    Ok(Json(rows))
}

async fn scorecard_create(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let rec = gs(&m, "recommendation")?.flatten().unwrap_or_default();
    if !crate::routes::eval::RECOMMENDATIONS.iter().any(|(k, _)| *k == rec) {
        return Err(bad("recommendation: strong_yes|yes|no|strong_no"));
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(id).fetch_one(&s.db).await?;
    if !exists {
        return Err(nf("candidate"));
    }
    let mut crit = serde_json::Map::new();
    if let Some(Value::Object(c)) = m.get("criteria") {
        for (k, _) in crate::routes::eval::CRITERIA {
            if let Some(n) = c.get(*k).and_then(|x| x.as_i64()) {
                if !(1..=5).contains(&n) { return Err(bad("criteria values must be 1..5")); }
                crit.insert((*k).into(), json!(n));
            }
        }
    }
    let vac = gi(&m, "vacancy_id")?.flatten();
    let comment = gs(&m, "comment")?.flatten().unwrap_or_default();
    let sid: i64 = sqlx::query_scalar("INSERT INTO scorecards (candidate_id, vacancy_id, recommendation, criteria, comment) VALUES ($1,$2,$3,$4,$5) RETURNING id")
        .bind(id)
        .bind(vac)
        .bind(&rec)
        .bind(Value::Object(crit))
        .bind(comment)
        .fetch_one(&s.db)
        .await?;
    Ok(Json(json!({ "id": sid })))
}

// ───────────────────────── задачи ─────────────────────────

const TASK_COLS: &str = "t.id, t.title, t.due_at, t.done, t.done_at, t.assignee_id, t.candidate_id, t.created_at";

async fn tasks_list(State(s): State<S>, _a: ApiAuth, Query(q): Q) -> R {
    let (cand, asg) = (qi(&q, "candidate_id")?, qi(&q, "assignee_id")?);
    let done = qs(&q, "done").map(|d| d == "true");
    let (from, to) = (qt(&q, "due_from")?, qt(&q, "due_to")?);
    page(&s.db, &q, TASK_COLS, &order_by(&q, &[("due", "t.due_at")], "t.id"), |qb| {
        qb.push("tasks t WHERE TRUE");
        if let Some(x) = cand { qb.push(" AND t.candidate_id = ").push_bind(x); }
        if let Some(x) = asg { qb.push(" AND t.assignee_id = ").push_bind(x); }
        if let Some(x) = done { qb.push(" AND t.done = ").push_bind(x); }
        if let Some(x) = from { qb.push(" AND t.due_at >= ").push_bind(x); }
        if let Some(x) = to { qb.push(" AND t.due_at <= ").push_bind(x); }
    })
    .await
}

async fn insert_task(s: &S, m: &Obj, cid: Option<i64>) -> R {
    let title = gs(m, "title")?.flatten().ok_or_else(|| bad("title is required"))?;
    let due = gs(m, "due_at")?.flatten().map(|t| parse_ts(&t)).transpose()?;
    if let Some(c) = cid {
        let ok_: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(c).fetch_one(&s.db).await?;
        if !ok_ { return Err(nf("candidate")); }
    }
    let asg = match gi(m, "assignee_id")? {
        Some(a) => a,
        None => match cid { Some(c) => sqlx::query_scalar("SELECT owner_id FROM candidates WHERE id = $1").bind(c).fetch_optional(&s.db).await?.flatten(), None => None },
    };
    let id: i64 = sqlx::query_scalar("INSERT INTO tasks (title, due_at, candidate_id, assignee_id) VALUES ($1,$2,$3,$4) RETURNING id").bind(title).bind(due).bind(cid).bind(asg).fetch_one(&s.db).await?;
    Ok(Json(json!({ "id": id })))
}

async fn task_create_for(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    insert_task(&s, &obj(v)?, Some(id)).await
}

async fn task_create(State(s): State<S>, a: ApiAuth, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    let cid = gi(&m, "candidate_id")?.flatten();
    insert_task(&s, &m, cid).await
}

async fn task_patch(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    if !patch(&s.db, "tasks", id, &m, &[("title", K::T), ("due_at", K::Z), ("done", K::F), ("assignee_id", K::B)]).await? {
        return Err(nf("task"));
    }
    sqlx::query("UPDATE tasks SET done_at = CASE WHEN done THEN COALESCE(done_at, now()) END WHERE id = $1").bind(id).execute(&s.db).await?;
    ok()
}

async fn task_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    if sqlx::query("DELETE FROM tasks WHERE id = $1").bind(id).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("task"));
    }
    ok()
}

// ───────────────────────── собеседования ─────────────────────────

const IV_COLS: &str = "i.id, i.candidate_id, c.full_name AS candidate, i.vacancy_id, i.scheduled_at, i.duration_min, i.kind, i.location, i.status, i.interviewer_id, i.comment, i.created_at";
const IV_FROM: &str = "interviews i JOIN candidates c ON c.id = i.candidate_id WHERE TRUE";

async fn interviews_list(State(s): State<S>, _a: ApiAuth, Query(q): Q) -> R {
    let (cand, vac, ivr) = (qi(&q, "candidate_id")?, qi(&q, "vacancy_id")?, qi(&q, "interviewer_id")?);
    let (from, to) = (qt(&q, "from")?, qt(&q, "to")?);
    let status = qs(&q, "status").map(String::from);
    page(&s.db, &q, IV_COLS, &order_by(&q, &[("date", "i.scheduled_at")], "i.id"), |qb| {
        qb.push(IV_FROM);
        if let Some(x) = cand { qb.push(" AND i.candidate_id = ").push_bind(x); }
        if let Some(x) = vac { qb.push(" AND i.vacancy_id = ").push_bind(x); }
        if let Some(x) = ivr { qb.push(" AND i.interviewer_id = ").push_bind(x); }
        if let Some(x) = from { qb.push(" AND i.scheduled_at >= ").push_bind(x); }
        if let Some(x) = to { qb.push(" AND i.scheduled_at < ").push_bind(x); }
        if let Some(x) = &status { qb.push(" AND i.status = ").push_bind(x.clone()); }
    })
    .await
}

async fn interview_get(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    one(&s.db, &format!("SELECT {IV_COLS} FROM {IV_FROM} AND i.id = $1"), id).await.map(Json).map_err(|_| nf("interview"))
}

fn check_iv(m: &Obj) -> Result<(), ApiErr> {
    if let Some(Some(k)) = gs(m, "kind")? {
        if !crate::view::INTERVIEW_KINDS.iter().any(|(x, _)| *x == k) { return Err(bad("kind: office|phone|video")); }
    }
    if let Some(Some(st)) = gs(m, "status")? {
        if !crate::view::INTERVIEW_STATUSES.iter().any(|(x, _)| *x == st) { return Err(bad("status: planned|confirmed|done|no_show|rescheduled|cancelled")); }
    }
    Ok(())
}

async fn interview_create(State(s): State<S>, a: ApiAuth, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_iv(&m)?;
    let cid = gi(&m, "candidate_id")?.flatten().ok_or_else(|| bad("candidate_id is required"))?;
    let at = parse_ts(&gs(&m, "scheduled_at")?.flatten().ok_or_else(|| bad("scheduled_at is required"))?)?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(cid).fetch_one(&s.db).await?;
    if !exists { return Err(nf("candidate")); }
    let vid = gi(&m, "vacancy_id")?.flatten();
    let kind = gs(&m, "kind")?.flatten().unwrap_or_else(|| "office".into());
    let id = crate::ops::create_interview(
        &s.db, None, cid, vid, at, gi(&m, "duration_min")?.flatten().unwrap_or(30) as i32, &kind,
        gs(&m, "location")?.flatten(), gi(&m, "interviewer_id")?.flatten(), gs(&m, "comment")?.flatten(),
    )
    .await
    .map_err(|e| match e.downcast_ref::<sqlx::Error>() { Some(sqlx::Error::Database(d)) if d.is_foreign_key_violation() => bad("vacancy_id or interviewer_id not found"), _ => ApiErr::from(e) })?;
    if let Some(st) = gs(&m, "status")?.flatten().filter(|s| s != "planned") {
        crate::ops::set_interview_status(&s.db, None, id, &st).await?;
    }
    Ok(Json(json!({ "id": id })))
}

async fn interview_patch(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_iv(&m)?;
    let mut rest = m.clone();
    let status = gs(&m, "status")?.flatten();
    rest.remove("status");
    let fields: &[(&str, K)] = &[("scheduled_at", K::Z), ("duration_min", K::I), ("kind", K::T), ("location", K::T), ("interviewer_id", K::B), ("comment", K::T), ("vacancy_id", K::B)];
    if rest.keys().any(|k| fields.iter().any(|(f, _)| f == k)) {
        if !patch(&s.db, "interviews", id, &rest, fields).await? { return Err(nf("interview")); }
    } else if status.is_none() {
        return Err(bad("no updatable fields in body"));
    }
    if let Some(st) = status {
        crate::ops::set_interview_status(&s.db, None, id, &st).await?.ok_or_else(|| nf("interview"))?;
    }
    interview_get(State(s), a, Path(id)).await
}

async fn interview_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    if sqlx::query("DELETE FROM interviews WHERE id = $1").bind(id).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("interview"));
    }
    ok()
}

// ───────────────────────── офферы ─────────────────────────

const OFFER_COLS: &str = "o.id, o.candidate_id, o.vacancy_id, o.position, o.salary, o.start_date, o.status, o.comment, o.created_at";

async fn offers_list(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    all(&s.db, &format!("SELECT {OFFER_COLS} FROM offers o WHERE o.candidate_id = {id} ORDER BY o.id")).await
}

fn check_offer(m: &Obj) -> Result<(), ApiErr> {
    if let Some(Some(st)) = gs(m, "status")? {
        if !["draft", "sent", "accepted", "declined"].contains(&st.as_str()) { return Err(bad("status: draft|sent|accepted|declined")); }
    }
    Ok(())
}

async fn offer_create(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_offer(&m)?;
    let position = gs(&m, "position")?.flatten().ok_or_else(|| bad("position is required"))?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(id).fetch_one(&s.db).await?;
    if !exists { return Err(nf("candidate")); }
    let oid = crate::ops::create_offer(
        &s.db, None, id, gi(&m, "vacancy_id")?.flatten(), &position, gi(&m, "salary")?.flatten().map(|x| x as i32),
        gs(&m, "start_date")?.flatten().map(|d| parse_date(&d)).transpose()?, &gs(&m, "status")?.flatten().unwrap_or_default(), gs(&m, "comment")?.flatten(),
    )
    .await
    .map_err(|e| match e.downcast_ref::<sqlx::Error>() { Some(sqlx::Error::Database(d)) if d.is_foreign_key_violation() => bad("vacancy_id not found"), _ => ApiErr::from(e) })?;
    Ok(Json(json!({ "id": oid })))
}

async fn offer_patch(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, Json(v): Json<Value>) -> R {
    a.w()?;
    let m = obj(v)?;
    check_offer(&m)?;
    let status = gs(&m, "status")?.flatten();
    let mut rest = m.clone();
    rest.remove("status");
    let fields: &[(&str, K)] = &[("position", K::T), ("salary", K::I), ("start_date", K::D), ("comment", K::T)];
    if rest.keys().any(|k| fields.iter().any(|(f, _)| f == k)) {
        if !patch(&s.db, "offers", id, &rest, fields).await? { return Err(nf("offer")); }
    } else if status.is_none() {
        return Err(bad("no updatable fields in body"));
    }
    if let Some(st) = status {
        crate::ops::set_offer_status(&s.db, None, id, &st).await?.ok_or_else(|| nf("offer"))?;
    }
    one(&s.db, &format!("SELECT {OFFER_COLS} FROM offers o WHERE o.id = $1"), id).await.map(Json)
}

async fn offer_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    if sqlx::query("DELETE FROM offers WHERE id = $1").bind(id).execute(&s.db).await?.rows_affected() == 0 {
        return Err(nf("offer"));
    }
    ok()
}

// ───────────────────────── файлы ─────────────────────────

async fn files_list(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> R {
    all(&s.db, &format!("SELECT id, candidate_id, name, mime, size, created_at FROM files WHERE candidate_id = {id} ORDER BY id")).await
}

/// multipart/form-data, поле `file` (до 30 МБ).
async fn file_upload(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>, mut mp: Multipart) -> R {
    a.w()?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM candidates WHERE id = $1)").bind(id).fetch_one(&s.db).await?;
    if !exists { return Err(nf("candidate")); }
    while let Some(field) = mp.next_field().await.map_err(|e| bad(&format!("multipart: {e}")))? {
        if field.name() != Some("file") { continue; }
        let raw = field.file_name().unwrap_or("file").to_string();
        let name: String = raw.rsplit(['/', '\\']).next().unwrap_or("file").chars().filter(|c| !c.is_control()).take(200).collect();
        let mime = field.content_type().map(|m| m.to_string());
        let data = field.bytes().await.map_err(|e| bad(&format!("multipart: {e}")))?;
        if data.is_empty() { return Err(bad("empty file")); }
        let fid = crate::ops::store_file(&s.db, id, None, if name.is_empty() { "file" } else { &name }, mime, &data).await?;
        return Ok(Json(json!({ "id": fid, "size": data.len() })));
    }
    Err(bad("multipart field 'file' is required"))
}

async fn file_download(State(s): State<S>, _a: ApiAuth, Path(id): Path<i64>) -> Result<Response, ApiErr> {
    let row: Option<(String, String, Option<String>)> = sqlx::query_as("SELECT name, stored, mime FROM files WHERE id = $1").bind(id).fetch_optional(&s.db).await?;
    let (name, stored, mime) = row.ok_or_else(|| nf("file"))?;
    let data = tokio::fs::read(crate::routes::extras::upload_dir().join(&stored)).await.map_err(|_| nf("file"))?;
    let disp = format!("attachment; filename=\"file\"; filename*=UTF-8''{}", crate::routes::extras::pct(&name));
    let ctype = mime.and_then(|m| HeaderValue::from_str(&m).ok()).unwrap_or(HeaderValue::from_static("application/octet-stream"));
    Ok((
        [
            (header::CONTENT_TYPE, ctype),
            (header::CONTENT_DISPOSITION, HeaderValue::from_str(&disp).map_err(|e| anyhow::anyhow!("{e}"))?),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        data,
    )
        .into_response())
}

async fn file_delete(State(s): State<S>, a: ApiAuth, Path(id): Path<i64>) -> R {
    a.w()?;
    let stored: Option<String> = sqlx::query_scalar("DELETE FROM files WHERE id = $1 RETURNING stored").bind(id).fetch_optional(&s.db).await?;
    let stored = stored.ok_or_else(|| nf("file"))?;
    let _ = tokio::fs::remove_file(crate::routes::extras::upload_dir().join(stored)).await;
    ok()
}
