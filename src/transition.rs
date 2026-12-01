//! Смена этапа с вопросами: на каждом этапе воронки свой диалог (дата, причина, итог, комментарий, следующий шаг).
//! Одна точка входа для карточки, списка, канбана и календаря: GET /ui/transition отдаёт форму,
//! POST /candidates/:id/transition применяет переход (собеседование + статус воронки + история + задачи).
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::Form;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::funnel;
use crate::routes::{load_users, render};
use crate::util::*;
use crate::S;

#[derive(Debug, Clone, FromRow, Serialize)]
struct TStatus {
    id: i64,
    name: String,
    grp: String,
    color: String,
    interview_state: Option<String>,
    is_hired: bool,
}

#[derive(Debug, Clone, FromRow, Serialize)]
struct TApp {
    id: i64,
    vacancy_id: i64,
    vacancy_title: String,
    funnel_id: i64,
}

#[derive(Debug, Clone, FromRow)]
struct TIv {
    id: i64,
    scheduled_at: DateTime<Utc>,
    duration_min: i32,
    kind: String,
    location: Option<String>,
    interviewer_id: Option<i64>,
    status: String,
}

/// Колонки собеседования для карточек (общие для карточки соискателя и календаря).
pub const IV_EXTRA: &str = "i.initiator, i.outcome, i.result_comment, i.confirmed_at, i.confirmed_via, i.reschedule_count, \
    (SELECT COALESCE(jsonb_agg(jsonb_build_object('event', l.event, 'at', l.at, 'from_at', l.from_at, 'to_at', l.to_at, 'reason', lr.name, \
       'initiator', l.initiator, 'comment', l.comment, 'user', lu.name) ORDER BY l.at), '[]'::jsonb) \
     FROM interview_log l LEFT JOIN reject_reasons lr ON lr.id = l.reason_id LEFT JOIN users lu ON lu.id = l.user_id WHERE l.interview_id = i.id) AS log";

#[derive(Serialize, FromRow)]
struct ReasonK {
    id: i64,
    name: String,
    kind: String,
}

/// Тип диалога: состояние собеседования у статуса, иначе — по группе статуса.
fn kind_of(st: Option<&TStatus>, hint: &str) -> String {
    if let Some(s) = st.and_then(|s| s.interview_state.clone()).filter(|s| !s.is_empty()) {
        return s;
    }
    if !hint.is_empty() {
        return hint.to_string();
    }
    match st {
        Some(s) if s.grp == "reject" => "reject",
        Some(s) if s.grp == "reserve" => "reserve",
        Some(s) if s.is_hired => "hired",
        Some(s) if s.grp == "final" => "offer",
        Some(_) => "work",
        None => "none",
    }
    .to_string()
}

fn local_input(d: DateTime<Utc>) -> String {
    d.with_timezone(&tz()).format("%Y-%m-%dT%H:%M").to_string()
}

fn tomorrow_at(h: u32) -> DateTime<Utc> {
    let d = (Utc::now().with_timezone(&tz()) + Duration::days(1)).date_naive().and_hms_opt(h, 0, 0).unwrap();
    use chrono::TimeZone;
    tz().from_local_datetime(&d).single().map(|x| x.with_timezone(&Utc)).unwrap_or_else(Utc::now)
}

async fn load_status(db: &PgPool, id: i64) -> anyhow::Result<Option<TStatus>> {
    Ok(sqlx::query_as("SELECT id, name, grp, color, interview_state, is_hired FROM statuses WHERE id = $1").bind(id).fetch_optional(db).await?)
}

async fn load_app(db: &PgPool, cid: i64, app_id: Option<i64>) -> anyhow::Result<Option<TApp>> {
    Ok(match app_id {
        Some(a) => sqlx::query_as(
            "SELECT ap.id, ap.vacancy_id, v.title AS vacancy_title, v.funnel_id FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.id = $1 AND ap.candidate_id = $2",
        )
        .bind(a)
        .bind(cid)
        .fetch_optional(db)
        .await?,
        None => sqlx::query_as(
            "SELECT ap.id, ap.vacancy_id, v.title AS vacancy_title, v.funnel_id FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = $1 ORDER BY ap.moved_at DESC LIMIT 1",
        )
        .bind(cid)
        .fetch_optional(db)
        .await?,
    })
}

/// Собеседование, к которому относится действие: указанное явно или ближайшее активное.
async fn find_iv(db: &PgPool, cid: i64, vacancy: Option<i64>, explicit: Option<i64>) -> anyhow::Result<Option<TIv>> {
    const COLS: &str = "id, scheduled_at, duration_min, kind, location, interviewer_id, status";
    if let Some(id) = explicit {
        return Ok(sqlx::query_as(&format!("SELECT {COLS} FROM interviews WHERE id = $1 AND candidate_id = $2")).bind(id).bind(cid).fetch_optional(db).await?);
    }
    Ok(sqlx::query_as(&format!(
        "SELECT {COLS} FROM interviews WHERE candidate_id = $1 AND ($2::bigint IS NULL OR vacancy_id = $2) \
         AND status IN ('planned','confirmed','rescheduled') ORDER BY abs(extract(epoch FROM scheduled_at - now())) LIMIT 1"
    ))
    .bind(cid)
    .bind(vacancy)
    .fetch_optional(db)
    .await?)
}

// ───────────────────────── форма ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TrQuery {
    #[serde(deserialize_with = "opt_i64")]
    cid: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    application_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    status_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    interview_id: Option<i64>,
    /// явное состояние собеседования (кнопки в календаре), если статус не указан
    state: String,
}

/// Отклик: указанный явно, иначе — по вакансии собеседования, иначе последний отклик кандидата.
async fn resolve_app(db: &PgPool, cid: i64, app: Option<i64>, interview: Option<i64>) -> anyhow::Result<Option<TApp>> {
    let app = match (app, interview) {
        (None, Some(iv)) => sqlx::query_scalar("SELECT ap.id FROM interviews i JOIN applications ap ON ap.candidate_id = i.candidate_id AND ap.vacancy_id = i.vacancy_id WHERE i.id = $1")
            .bind(iv)
            .fetch_optional(db)
            .await?,
        (a, _) => a,
    };
    load_app(db, cid, app).await
}

pub async fn form(State(s): State<S>, user: User, Query(q): Query<TrQuery>) -> Res<Html<String>> {
    let db = &s.db;
    let cid = q.cid.ok_or_else(AppError::not_found)?;
    let (name, phone): (String, Option<String>) =
        sqlx::query_as("SELECT full_name, phone FROM candidates WHERE id = $1").bind(cid).fetch_optional(db).await?.ok_or_else(AppError::not_found)?;
    let app = resolve_app(db, cid, q.application_id, q.interview_id).await?;
    let vacancy = app.as_ref().map(|a| a.vacancy_id);
    let funnel_id = match &app {
        Some(a) => a.funnel_id,
        None => funnel::default_funnel(db).await?,
    };
    let status: Option<TStatus> = match q.status_id {
        Some(id) => load_status(db, id).await?,
        None if !q.state.is_empty() => match funnel::status_for_state(db, funnel_id, &q.state).await? {
            Some(id) => load_status(db, id).await?,
            None => None,
        },
        None => None,
    };
    let kind = kind_of(status.as_ref(), &q.state);
    let iv = match kind.as_str() {
        "confirmed" | "rescheduled" | "cancelled" | "no_show" | "done" => find_iv(db, cid, vacancy, q.interview_id).await?,
        _ => None,
    };
    let reasons: Vec<ReasonK> = sqlx::query_as("SELECT id, name, kind FROM reject_reasons WHERE active ORDER BY sort, id").fetch_all(db).await?;
    let users = load_users(db).await?;
    let now = Utc::now();
    let default_when = match (&iv, kind.as_str()) {
        (Some(i), "rescheduled") => local_input((i.scheduled_at + Duration::days(1)).max(now + Duration::hours(2))),
        _ => local_input(tomorrow_at(11)),
    };
    let iv_ctx = iv.as_ref().map(|i| {
        context! {
            id => i.id, when => local_input(i.scheduled_at), when_ru => i.scheduled_at.with_timezone(&tz()).format("%d.%m.%Y %H:%M").to_string(),
            duration => i.duration_min, kind => i.kind.clone(), location => i.location.clone(), interviewer_id => i.interviewer_id, status => i.status.clone(),
        }
    });
    let next_default = match kind.as_str() {
        "no_show" => Some(("Перезвонить, выяснить причину неявки", local_input(now + Duration::hours(2)))),
        "unsuitable" => None,
        _ => None,
    };
    let reserve_default = (now.with_timezone(&tz()).date_naive() + Duration::days(30)).format("%Y-%m-%d").to_string();
    render(
        &s,
        "_transition.html",
        context! {
            user, cid, name, phone, app, status, kind, iv => iv_ctx, reasons, users, default_when, reserve_default,
            next_title => next_default.as_ref().map(|n| n.0).unwrap_or(""), next_due => next_default.map(|n| n.1).unwrap_or_default(),
            status_id => status.as_ref().map(|s| s.id), state => q.state,
        },
    )
}

// ───────────────────────── применение ─────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TrForm {
    #[serde(deserialize_with = "opt_i64")]
    application_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    status_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    interview_id: Option<i64>,
    state: String,
    when: String,
    #[serde(deserialize_with = "opt_i32")]
    duration: Option<i32>,
    iv_kind: String,
    location: String,
    #[serde(deserialize_with = "opt_i64")]
    interviewer_id: Option<i64>,
    initiator: String,
    #[serde(deserialize_with = "opt_i64")]
    reason_id: Option<i64>,
    via: String,
    outcome: String,
    comment: String,
    next_title: String,
    next_due: String,
    reserve_until: String,
    position: String,
    #[serde(deserialize_with = "opt_i32")]
    salary: Option<i32>,
    start_date: String,
}

pub async fn submit(State(s): State<S>, user: User, Path(cid): Path<i64>, Form(f): Form<TrForm>) -> Res<Response> {
    match apply(&s.db, user.id, cid, &f).await? {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(msg) => Ok((StatusCode::UNPROCESSABLE_ENTITY, msg).into_response()),
    }
}

fn fmt(d: DateTime<Utc>) -> String {
    d.with_timezone(&tz()).format("%d.%m.%Y %H:%M").to_string()
}

fn who(initiator: &str) -> Option<&'static str> {
    match initiator {
        "candidate" => Some("по инициативе соискателя"),
        "company" => Some("по инициативе компании"),
        _ => None,
    }
}

fn via_ru(v: &str) -> Option<&'static str> {
    match v {
        "call" => Some("по звонку"),
        "messenger" => Some("в мессенджере"),
        "sms" => Some("по SMS"),
        "email" => Some("по почте"),
        "in_person" => Some("лично"),
        _ => None,
    }
}

async fn iv_log(db: &PgPool, iv: i64, user: i64, event: &str, from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>, reason: Option<i64>, initiator: Option<&str>, comment: Option<&str>) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO interview_log (interview_id, user_id, event, from_at, to_at, reason_id, initiator, comment) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(iv)
        .bind(user)
        .bind(event)
        .bind(from)
        .bind(to)
        .bind(reason)
        .bind(initiator)
        .bind(comment)
        .execute(db)
        .await?;
    Ok(())
}

async fn reason_name(db: &PgPool, id: Option<i64>) -> anyhow::Result<Option<String>> {
    Ok(match id {
        Some(i) => sqlx::query_scalar("SELECT name FROM reject_reasons WHERE id = $1").bind(i).fetch_optional(db).await?,
        None => None,
    })
}

macro_rules! bail {
    ($m:expr) => {
        return Ok(Err($m.to_string()))
    };
}

/// Ok(Err(текст)) — ошибка заполнения формы, показывается пользователю.
pub async fn apply(db: &PgPool, user: i64, cid: i64, f: &TrForm) -> anyhow::Result<Result<(), String>> {
    let app = resolve_app(db, cid, f.application_id, f.interview_id).await?;
    let vacancy = app.as_ref().map(|a| a.vacancy_id);
    let app_id = app.as_ref().map(|a| a.id);
    let funnel_id = match &app {
        Some(a) => a.funnel_id,
        None => funnel::default_funnel(db).await?,
    };
    let status: Option<TStatus> = match f.status_id {
        Some(id) => load_status(db, id).await?,
        None if !f.state.is_empty() => match funnel::status_for_state(db, funnel_id, &f.state).await? {
            Some(id) => load_status(db, id).await?,
            None => None,
        },
        None => None,
    };
    let kind = kind_of(status.as_ref(), &f.state);
    let when = parse_local(&f.when);
    let comment = nonempty(&f.comment);
    let initiator = ["candidate", "company"].into_iter().find(|x| *x == f.initiator);
    let reason_nm = reason_name(db, f.reason_id).await?;
    let duration = f.duration.unwrap_or(30);
    let iv_kind = ["office", "phone", "video"].into_iter().find(|x| *x == f.iv_kind).unwrap_or("office");
    let mut note: Option<String> = None;

    match kind.as_str() {
        "planned" => {
            let Some(at) = when else { bail!("Укажите дату и время собеседования") };
            crate::ops::create_interview(db, Some(user), cid, vacancy, at, duration, iv_kind, nonempty(&f.location), f.interviewer_id, comment.clone()).await?;
        }
        "confirmed" => {
            let mut iv = find_iv(db, cid, vacancy, f.interview_id).await?;
            if iv.is_none() {
                if let Some(at) = when {
                    let id = crate::ops::create_interview(db, Some(user), cid, vacancy, at, duration, iv_kind, nonempty(&f.location), f.interviewer_id, None).await?;
                    iv = find_iv(db, cid, vacancy, Some(id)).await?;
                }
            }
            let via = via_ru(&f.via);
            if let Some(i) = &iv {
                sqlx::query("UPDATE interviews SET status = 'confirmed', confirmed_at = now(), confirmed_via = $2 WHERE id = $1").bind(i.id).bind(nonempty(&f.via)).execute(db).await?;
                iv_log(db, i.id, user, "confirmed", None, None, None, None, comment.as_deref()).await?;
                crate::events::interview_status_changed(db, i.id);
                note = Some(format!("Собеседование {} подтверждено{}", fmt(i.scheduled_at), via.map(|v| format!(" ({v})")).unwrap_or_default()));
            } else {
                note = Some(format!("Соискатель подтвердил собеседование{}", via.map(|v| format!(" ({v})")).unwrap_or_default()));
            }
        }
        "rescheduled" => {
            let Some(at) = when else { bail!("Укажите новую дату и время собеседования") };
            if f.reason_id.is_none() {
                bail!("Выберите причину переноса")
            }
            if initiator.is_none() {
                bail!("Укажите, кто инициировал перенос")
            }
            let iv = find_iv(db, cid, vacancy, f.interview_id).await?;
            let rs = reason_nm.clone().unwrap_or_default();
            if let Some(i) = &iv {
                sqlx::query(
                    "UPDATE interviews SET scheduled_at = $2, status = 'rescheduled', reschedule_count = reschedule_count + 1, reason_id = $3, initiator = $4, \
                     duration_min = COALESCE($5, duration_min), location = COALESCE($6, location), interviewer_id = COALESCE($7, interviewer_id) WHERE id = $1",
                )
                .bind(i.id)
                .bind(at)
                .bind(f.reason_id)
                .bind(initiator)
                .bind(f.duration)
                .bind(nonempty(&f.location))
                .bind(f.interviewer_id)
                .execute(db)
                .await?;
                iv_log(db, i.id, user, "rescheduled", Some(i.scheduled_at), Some(at), f.reason_id, initiator, comment.as_deref()).await?;
                crate::events::interview_status_changed(db, i.id);
                note = Some(format!("Собеседование перенесено: {} → {} ({rs}; {})", fmt(i.scheduled_at), fmt(at), who(&f.initiator).unwrap_or("")));
            } else {
                let id = crate::ops::create_interview(db, Some(user), cid, vacancy, at, duration, iv_kind, nonempty(&f.location), f.interviewer_id, None).await?;
                sqlx::query("UPDATE interviews SET status = 'rescheduled', reschedule_count = 1, reason_id = $2, initiator = $3 WHERE id = $1").bind(id).bind(f.reason_id).bind(initiator).execute(db).await?;
                iv_log(db, id, user, "rescheduled", None, Some(at), f.reason_id, initiator, comment.as_deref()).await?;
                note = Some(format!("Собеседование перенесено на {} ({rs})", fmt(at)));
            }
        }
        "cancelled" => {
            if f.reason_id.is_none() {
                bail!("Выберите причину отмены")
            }
            let rs = reason_nm.clone().unwrap_or_default();
            if let Some(i) = find_iv(db, cid, vacancy, f.interview_id).await? {
                sqlx::query("UPDATE interviews SET status = 'cancelled', reason_id = $2, initiator = $3 WHERE id = $1").bind(i.id).bind(f.reason_id).bind(initiator).execute(db).await?;
                iv_log(db, i.id, user, "cancelled", None, None, f.reason_id, initiator, comment.as_deref()).await?;
                crate::events::interview_status_changed(db, i.id);
                note = Some(format!("Собеседование {} отменено ({rs}{})", fmt(i.scheduled_at), who(&f.initiator).map(|w| format!("; {w}")).unwrap_or_default()));
            } else {
                note = Some(format!("Собеседование отменено ({rs})"));
            }
        }
        "no_show" => {
            if f.reason_id.is_none() {
                bail!("Выберите причину неявки")
            }
            let rs = reason_nm.clone().unwrap_or_default();
            if let Some(i) = find_iv(db, cid, vacancy, f.interview_id).await? {
                sqlx::query("UPDATE interviews SET status = 'no_show', reason_id = $2 WHERE id = $1").bind(i.id).bind(f.reason_id).execute(db).await?;
                iv_log(db, i.id, user, "no_show", None, None, f.reason_id, None, comment.as_deref()).await?;
                crate::events::interview_status_changed(db, i.id);
                note = Some(format!("Не пришёл на собеседование {} ({rs})", fmt(i.scheduled_at)));
            } else {
                note = Some(format!("Не пришёл на собеседование ({rs})"));
            }
        }
        "done" => {
            let Some(outcome) = ["suitable", "maybe", "unsuitable"].into_iter().find(|x| *x == f.outcome) else { bail!("Укажите итог собеседования") };
            let label = match outcome {
                "suitable" => "подходит",
                "maybe" => "сомневаюсь",
                _ => "не подходит",
            };
            if let Some(i) = find_iv(db, cid, vacancy, f.interview_id).await? {
                sqlx::query("UPDATE interviews SET status = 'done', done_at = now(), outcome = $2, result_comment = $3 WHERE id = $1").bind(i.id).bind(outcome).bind(&comment).execute(db).await?;
                iv_log(db, i.id, user, "done", None, None, None, None, comment.as_deref()).await?;
                crate::events::interview_status_changed(db, i.id);
                note = Some(format!("Собеседование {} проведено. Итог: {label}", fmt(i.scheduled_at)));
            } else {
                note = Some(format!("Собеседование проведено. Итог: {label}"));
            }
        }
        "reject" => {
            if f.reason_id.is_none() {
                bail!("Выберите причину отказа")
            }
        }
        "offer" => {
            if f.position.trim().is_empty() {
                bail!("Укажите должность в оффере")
            }
        }
        _ => {}
    }

    // статус воронки (для отказа — с причиной и комментарием)
    if let Some(st) = &status {
        let is_reject = kind == "reject";
        funnel::apply_status(db, user, cid, app_id, Some(st.id), if is_reject { f.reason_id } else { None }, if is_reject { comment.clone() } else { None }).await?;
    }

    // комментарий и пояснение в историю
    let interview_kinds = ["planned", "confirmed", "rescheduled", "cancelled", "no_show", "done"];
    if let Some(n) = note {
        let mut text = n;
        if let Some(c) = comment.as_ref().filter(|_| kind != "planned") {
            text.push_str(&format!(". {c}"));
        }
        funnel::log_activity(db, cid, None, user, "meeting", &text).await?;
    } else if let Some(c) = comment.as_ref() {
        if kind != "reject" && !interview_kinds.contains(&kind.as_str()) {
            crate::ops::add_activity(db, cid, Some(user), "note", c, None, None, None).await?;
        }
    }

    // резерв, оффер, выход на работу
    match kind.as_str() {
        "reserve" => {
            let until = NaiveDate::parse_from_str(&f.reserve_until, "%Y-%m-%d").ok();
            if let (Some(u), Some(a)) = (until, app_id) {
                sqlx::query("UPDATE applications SET reserve_until = $2 WHERE id = $1").bind(a).bind(u).execute(db).await?;
            }
            if let Some(u) = until {
                add_task(db, user, cid, "Вернуться к кандидату из резерва", &format!("{u}T10:00")).await?;
                funnel::log_activity(db, cid, app_id, user, "system", &format!("В резерве до {}", u.format("%d.%m.%Y"))).await?;
            }
        }
        "offer" => {
            let open: Option<i64> = sqlx::query_scalar("SELECT id FROM offers WHERE candidate_id = $1 AND vacancy_id IS NOT DISTINCT FROM $2 AND status IN ('draft','sent') LIMIT 1")
                .bind(cid)
                .bind(vacancy)
                .fetch_optional(db)
                .await?;
            if open.is_none() {
                let start = NaiveDate::parse_from_str(&f.start_date, "%Y-%m-%d").ok();
                crate::ops::create_offer(db, Some(user), cid, vacancy, f.position.trim(), f.salary, start, "sent", comment.clone()).await?;
            }
        }
        "hired" => {
            if let Ok(d) = NaiveDate::parse_from_str(&f.start_date, "%Y-%m-%d") {
                add_task(db, user, cid, "Выход на работу", &format!("{d}T09:00")).await?;
                funnel::log_activity(db, cid, app_id, user, "system", &format!("Дата выхода: {}", d.format("%d.%m.%Y"))).await?;
            }
        }
        _ => {}
    }

    // следующий шаг → напоминание (попадает в календарь и «Напоминания»)
    if let Some(title) = nonempty(&f.next_title) {
        let due = nonempty(&f.next_due).unwrap_or_default();
        add_task(db, user, cid, &title, &due).await?;
    }
    Ok(Ok(()))
}

async fn add_task(db: &PgPool, user: i64, cid: i64, title: &str, due_local: &str) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by) VALUES ($1,$2,$3,$4,$3)")
        .bind(title)
        .bind(parse_local(due_local))
        .bind(user)
        .bind(cid)
        .execute(db)
        .await?;
    Ok(())
}
