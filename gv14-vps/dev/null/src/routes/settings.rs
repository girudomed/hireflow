//! Настройки: воронки и статусы, причины отказа, дополнительные поля. Только для администратора.
use axum::extract::{Path, Query, State};
use axum::response::{Html, Redirect};
use axum::Form;
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::{load_funnels, render};
use crate::util::*;
use crate::view::{COLORS, GROUPS};
use crate::S;

fn admin(user: &User) -> Res<()> {
    if user.is_admin() { Ok(()) } else { Err(AppError::forbidden()) }
}

fn go(tab: &str, funnel: Option<i64>, msg: &str) -> Redirect {
    let mut url = format!("/settings?tab={tab}");
    if let Some(f) = funnel {
        url.push_str(&format!("&funnel={f}"));
    }
    if !msg.is_empty() {
        url.push_str(&format!("&msg={}", serde_urlencoded::to_string([("", msg)]).unwrap_or_default().trim_start_matches('=')));
    }
    Redirect::to(&url)
}

fn group_base(grp: &str) -> i32 {
    match grp {
        "work" => 10,
        "final" => 110,
        "reserve" => 150,
        _ => 210,
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SettingsQ {
    tab: String,
    #[serde(deserialize_with = "opt_i64")]
    funnel: Option<i64>,
    msg: String,
}

#[derive(Serialize, FromRow)]
struct StatusRow {
    id: i64,
    name: String,
    grp: String,
    color: String,
    is_hired: bool,
    interview_state: Option<String>,
    n: i64,
}

#[derive(Serialize)]
struct Group {
    key: &'static str,
    label: &'static str,
    statuses: Vec<StatusRow>,
}

#[derive(Serialize, FromRow)]
struct ReasonRow {
    id: i64,
    name: String,
    kind: String,
    n: i64,
}

#[derive(Serialize, FromRow)]
struct FieldRow {
    id: i64,
    name: String,
    kind: String,
    options: Vec<String>,
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<SettingsQ>) -> Res<Html<String>> {
    admin(&user)?;
    let tab = match q.tab.as_str() {
        "reasons" | "fields" => q.tab.clone(),
        _ => "funnels".to_string(),
    };
    let funnels = load_funnels(&s.db).await?;
    let current = match q.funnel.filter(|id| funnels.iter().any(|f| f.id == *id)) {
        Some(id) => id,
        None => funnel::default_funnel(&s.db).await?,
    };
    let rows: Vec<StatusRow> = sqlx::query_as(
        "SELECT s.id, s.name, s.grp, s.color, s.is_hired, s.interview_state, \
         (SELECT count(*) FROM candidates c WHERE c.status_id = s.id) + (SELECT count(*) FROM applications a WHERE a.status_id = s.id) AS n \
         FROM statuses s WHERE s.funnel_id = $1 ORDER BY s.sort, s.id",
    )
    .bind(current)
    .fetch_all(&s.db)
    .await?;
    let mut groups: Vec<Group> = GROUPS.iter().map(|(k, l)| Group { key: k, label: l, statuses: Vec::new() }).collect();
    for r in rows {
        if let Some(g) = groups.iter_mut().find(|g| g.key == r.grp) {
            g.statuses.push(r);
        }
    }
    let reasons: Vec<ReasonRow> = sqlx::query_as(
        "SELECT r.id, r.name, r.kind, (SELECT count(*) FROM applications a WHERE a.reject_reason_id = r.id) + (SELECT count(*) FROM interviews i WHERE i.reason_id = r.id) AS n \
         FROM reject_reasons r WHERE r.active ORDER BY r.kind, r.sort, r.id",
    )
    .fetch_all(&s.db)
    .await?;
    let fields: Vec<FieldRow> = sqlx::query_as("SELECT id, name, kind, options FROM custom_fields ORDER BY sort, id").fetch_all(&s.db).await?;
    let states = crate::view::INTERVIEW_STATUSES;
    let states: Vec<_> = states.iter().map(|(k, l)| context! { key => *k, label => *l }).collect();
    render(
        &s,
        "settings.html",
        context! { user, nav => "settings", tab, funnels, current, groups, reasons, fields, colors => COLORS, states, msg => q.msg },
    )
}

// ───────── воронки ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewFunnel {
    name: String,
    #[serde(deserialize_with = "opt_i64")]
    copy_from: Option<i64>,
}

pub async fn create_funnel(State(s): State<S>, user: User, Form(f): Form<NewFunnel>) -> Res<Redirect> {
    admin(&user)?;
    let Some(name) = nonempty(&f.name) else { return Ok(go("funnels", None, "Укажите название воронки")) };
    let id: i64 = sqlx::query_scalar("INSERT INTO funnels (name) VALUES ($1) RETURNING id").bind(name).fetch_one(&s.db).await?;
    let src = match f.copy_from {
        Some(x) => x,
        None => funnel::default_funnel(&s.db).await?,
    };
    sqlx::query(
        "INSERT INTO statuses (funnel_id, name, grp, sort, color, is_hired, interview_state) \
         SELECT $1, name, grp, sort, color, is_hired, interview_state FROM statuses WHERE funnel_id = $2",
    )
    .bind(id)
    .bind(src)
    .execute(&s.db)
    .await?;
    Ok(go("funnels", Some(id), ""))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Name {
    name: String,
}

pub async fn rename_funnel(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<Name>) -> Res<Redirect> {
    admin(&user)?;
    if let Some(n) = nonempty(&f.name) {
        sqlx::query("UPDATE funnels SET name = $2 WHERE id = $1").bind(id).bind(n).execute(&s.db).await?;
    }
    Ok(go("funnels", Some(id), ""))
}

pub async fn archive_funnel(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    let (is_default,): (bool,) = sqlx::query_as("SELECT is_default FROM funnels WHERE id = $1").bind(id).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    if is_default {
        return Ok(go("funnels", Some(id), "Базовую воронку удалить нельзя"));
    }
    let used: i64 = sqlx::query_scalar("SELECT count(*) FROM vacancies WHERE funnel_id = $1 AND status <> 'archived'").bind(id).fetch_one(&s.db).await?;
    if used > 0 {
        return Ok(go("funnels", Some(id), "Воронка используется в активных вакансиях"));
    }
    sqlx::query("UPDATE funnels SET archived = TRUE WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(go("funnels", None, ""))
}

// ───────── статусы ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewStatus {
    #[serde(deserialize_with = "opt_i64")]
    funnel_id: Option<i64>,
    grp: String,
    name: String,
}

fn grp_ok(g: &str) -> &str {
    if GROUPS.iter().any(|(k, _)| *k == g) { g } else { "work" }
}

pub async fn create_status(State(s): State<S>, user: User, Form(f): Form<NewStatus>) -> Res<Redirect> {
    admin(&user)?;
    let (Some(fid), Some(name)) = (f.funnel_id, nonempty(&f.name)) else { return Ok(go("funnels", f.funnel_id, "")) };
    let grp = grp_ok(&f.grp);
    sqlx::query(
        "INSERT INTO statuses (funnel_id, name, grp, sort, color) \
         VALUES ($1, $2, $3, COALESCE((SELECT max(sort) FROM statuses WHERE funnel_id = $1 AND grp = $3), $4 - 5) + 5, $5)",
    )
    .bind(fid)
    .bind(name)
    .bind(grp)
    .bind(group_base(grp))
    .bind(match grp { "reject" => "rose", "final" => "emerald", "reserve" => "yellow", _ => "sky" })
    .execute(&s.db)
    .await?;
    Ok(go("funnels", Some(fid), ""))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EditStatus {
    name: String,
    grp: String,
    color: String,
    is_hired: Option<String>,
    interview_state: String,
}

pub async fn update_status(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<EditStatus>) -> Res<Redirect> {
    admin(&user)?;
    let (fid, old_grp): (i64, String) =
        sqlx::query_as("SELECT funnel_id, grp FROM statuses WHERE id = $1").bind(id).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    let grp = grp_ok(&f.grp);
    let color = if COLORS.contains(&f.color.as_str()) { f.color.as_str() } else { "slate" };
    let state = crate::view::INTERVIEW_STATUSES.iter().find(|(k, _)| *k == f.interview_state).map(|(k, _)| *k);
    let name = nonempty(&f.name);
    sqlx::query(
        "UPDATE statuses SET name = COALESCE($2, name), grp = $3, color = $4, is_hired = $5, interview_state = $6 WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(grp)
    .bind(color)
    .bind(f.is_hired.is_some() && grp == "final")
    .bind(state)
    .execute(&s.db)
    .await?;
    if grp != old_grp {
        sqlx::query(
            "UPDATE statuses SET sort = COALESCE((SELECT max(sort) FROM statuses WHERE funnel_id = $2 AND grp = $3 AND id <> $1), $4 - 5) + 5 WHERE id = $1",
        )
        .bind(id)
        .bind(fid)
        .bind(grp)
        .bind(group_base(grp))
        .execute(&s.db)
        .await?;
    }
    Ok(go("funnels", Some(fid), ""))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Dir {
    dir: String,
}

pub async fn move_status(State(s): State<S>, user: User, Path(id): Path<i64>, Form(f): Form<Dir>) -> Res<Redirect> {
    admin(&user)?;
    let (fid, grp, sort): (i64, String, i32) =
        sqlx::query_as("SELECT funnel_id, grp, sort FROM statuses WHERE id = $1").bind(id).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    let up = f.dir == "up";
    let sql = if up {
        "SELECT id, sort FROM statuses WHERE funnel_id = $1 AND grp = $2 AND (sort, id) < ($3, $4) ORDER BY sort DESC, id DESC LIMIT 1"
    } else {
        "SELECT id, sort FROM statuses WHERE funnel_id = $1 AND grp = $2 AND (sort, id) > ($3, $4) ORDER BY sort, id LIMIT 1"
    };
    let neighbor: Option<(i64, i32)> = sqlx::query_as(sql).bind(fid).bind(&grp).bind(sort).bind(id).fetch_optional(&s.db).await?;
    if let Some((nid, nsort)) = neighbor {
        // при равных sort разводим на 1, чтобы порядок поменялся
        let (a, b) = if nsort == sort { (sort + if up { -1 } else { 1 }, sort) } else { (nsort, sort) };
        sqlx::query("UPDATE statuses SET sort = $2 WHERE id = $1").bind(id).bind(a).execute(&s.db).await?;
        sqlx::query("UPDATE statuses SET sort = $2 WHERE id = $1").bind(nid).bind(b).execute(&s.db).await?;
    }
    Ok(go("funnels", Some(fid), ""))
}

pub async fn delete_status(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    let fid: i64 = sqlx::query_scalar("SELECT funnel_id FROM statuses WHERE id = $1").bind(id).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    let used: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM candidates WHERE status_id = $1) + (SELECT count(*) FROM applications WHERE status_id = $1)",
    )
    .bind(id)
    .fetch_one(&s.db)
    .await?;
    if used > 0 {
        return Ok(go("funnels", Some(fid), &format!("В статусе есть кандидаты ({used}) — сначала переведите их")));
    }
    sqlx::query("DELETE FROM statuses WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(go("funnels", Some(fid), ""))
}

// ───────── причины отказа ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ReasonForm {
    name: String,
    kind: String,
}

pub async fn create_reason(State(s): State<S>, user: User, Form(f): Form<ReasonForm>) -> Res<Redirect> {
    admin(&user)?;
    let kind = ["reject", "cancel", "no_show", "reschedule"].into_iter().find(|k| *k == f.kind).unwrap_or("reject");
    if let Some(n) = nonempty(&f.name) {
        sqlx::query("INSERT INTO reject_reasons (name, sort, kind) VALUES ($1, COALESCE((SELECT max(sort) FROM reject_reasons), 0) + 10, $2)")
            .bind(n)
            .bind(kind)
            .execute(&s.db)
            .await?;
    }
    Ok(go("reasons", None, ""))
}

pub async fn delete_reason(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("UPDATE reject_reasons SET active = FALSE WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(go("reasons", None, ""))
}

// ───────── дополнительные поля ─────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewField {
    name: String,
    kind: String,
    options: String,
}

pub async fn create_field(State(s): State<S>, user: User, Form(f): Form<NewField>) -> Res<Redirect> {
    admin(&user)?;
    if let Some(n) = nonempty(&f.name) {
        let kind = match f.kind.as_str() {
            "number" | "date" | "select" => f.kind.as_str(),
            _ => "text",
        };
        let options: Vec<String> = f.options.split([',', ';', '\n']).filter_map(nonempty).collect();
        sqlx::query("INSERT INTO custom_fields (name, kind, options, sort) VALUES ($1,$2,$3, COALESCE((SELECT max(sort) FROM custom_fields), 0) + 10)")
            .bind(n)
            .bind(kind)
            .bind(options)
            .execute(&s.db)
            .await?;
    }
    Ok(go("fields", None, ""))
}

pub async fn delete_field(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    admin(&user)?;
    sqlx::query("DELETE FROM custom_fields WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(go("fields", None, ""))
}
