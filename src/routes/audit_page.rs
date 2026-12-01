//! Журнал действий (только администратор).
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use chrono::{DateTime, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, QueryBuilder};

use crate::audit;
use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::render;
use crate::util::{like_escape, opt_i64};
use crate::S;

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct AuditQ {
    q: String,
    action: String,
    #[serde(deserialize_with = "opt_i64")]
    user: Option<i64>,
    from: String,
    to: String,
    #[serde(deserialize_with = "opt_i64")]
    page: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Row {
    id: i64,
    at: DateTime<Utc>,
    user_id: Option<i64>,
    user_name: String,
    action: String,
    entity: String,
    entity_id: Option<i64>,
    summary: String,
    ip: String,
}

fn filters(qb: &mut QueryBuilder<'_, Postgres>, f: &AuditQ) {
    qb.push(" WHERE TRUE");
    if !f.action.is_empty() {
        qb.push(" AND action = ").push_bind(f.action.clone());
    }
    if let Some(u) = f.user {
        qb.push(" AND user_id = ").push_bind(u);
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&f.from, "%Y-%m-%d") {
        qb.push(" AND at >= ").push_bind(d.and_hms_opt(0, 0, 0).unwrap().and_utc());
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&f.to, "%Y-%m-%d") {
        qb.push(" AND at < ").push_bind(d.and_hms_opt(0, 0, 0).unwrap().and_utc() + chrono::Duration::days(1));
    }
    for w in f.q.split_whitespace().take(4) {
        qb.push(" AND (summary ILIKE ").push_bind(format!("%{}%", like_escape(w))).push(" OR user_name ILIKE ").push_bind(format!("%{}%", like_escape(w))).push(" OR ip ILIKE ").push_bind(format!("%{}%", like_escape(w))).push(")");
    }
}

const PER: i64 = 50;

pub async fn page(State(s): State<S>, user: User, Query(f): Query<AuditQ>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let page = f.page.unwrap_or(1).max(1);
    let mut cq = QueryBuilder::new("SELECT count(*) FROM audit_log");
    filters(&mut cq, &f);
    let total: i64 = cq.build_query_scalar().fetch_one(&s.db).await?;
    let mut qb = QueryBuilder::new("SELECT id, at, user_id, user_name, action, entity, entity_id, summary, ip FROM audit_log");
    filters(&mut qb, &f);
    qb.push(" ORDER BY at DESC, id DESC LIMIT ").push_bind(PER).push(" OFFSET ").push_bind((page - 1) * PER);
    let rows: Vec<Row> = qb.build_query_as().fetch_all(&s.db).await?;
    let users: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM users ORDER BY name").fetch_all(&s.db).await?;
    let users: Vec<serde_json::Value> = users.into_iter().map(|(id, name)| serde_json::json!({"id": id, "name": name})).collect();
    let actions: Vec<serde_json::Value> = audit::ACTIONS.iter().map(|(k, l)| serde_json::json!({"key": k, "label": l})).collect();
    let mut pairs = vec![("q", f.q.clone()), ("action", f.action.clone()), ("from", f.from.clone()), ("to", f.to.clone())];
    if let Some(u) = f.user { pairs.push(("user", u.to_string())); }
    pairs.retain(|(_, v)| !v.is_empty());
    let qs = serde_urlencoded::to_string(&pairs).unwrap_or_default();
    let pages = ((total + PER - 1) / PER).max(1);
    let rows_json: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| serde_json::json!({ "at": r.at, "user_id": r.user_id, "user_name": r.user_name, "action": r.action, "action_ru": audit::label(&r.action), "entity": r.entity, "entity_id": r.entity_id, "summary": r.summary, "ip": r.ip }))
        .collect();
    render(&s, "audit.html", context! { user, nav => "audit", rows => rows_json, total, page, pages, f => serde_json::json!({"q": f.q, "action": f.action, "user": f.user, "from": f.from, "to": f.to}), users, actions, qs })
}

pub async fn csv(State(s): State<S>, user: User, Query(f): Query<AuditQ>) -> Res<Response> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let mut qb = QueryBuilder::new("SELECT id, at, user_id, user_name, action, entity, entity_id, summary, ip FROM audit_log");
    filters(&mut qb, &f);
    qb.push(" ORDER BY at DESC, id DESC LIMIT 50000");
    let rows: Vec<Row> = qb.build_query_as().fetch_all(&s.db).await?;
    let mut w = csv::Writer::from_writer(vec![0xEF, 0xBB, 0xBF]);
    w.write_record(["Время", "Пользователь", "Действие", "Объект", "ID", "Описание", "IP"])?;
    for r in rows {
        w.write_record([
            r.at.with_timezone(&crate::util::tz()).format("%d.%m.%Y %H:%M:%S").to_string(),
            crate::util::csv_safe(&r.user_name),
            audit::label(&r.action).to_string(),
            r.entity,
            r.entity_id.map(|x| x.to_string()).unwrap_or_default(),
            crate::util::csv_safe(&r.summary),
            r.ip,
        ])?;
    }
    audit::by(&s.db, &user, "export", "audit", None, "Выгрузка журнала действий").await;
    Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8"), (header::CONTENT_DISPOSITION, "attachment; filename=\"audit.csv\"")], w.into_inner().map_err(|e| anyhow::anyhow!("{e}"))?).into_response())
}
