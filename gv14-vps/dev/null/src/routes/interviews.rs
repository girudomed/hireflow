use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{Html, Redirect};
use axum::Form;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::candidates::open_vacancies;
use crate::routes::{back, load_users, render};
use crate::util::*;
use crate::view::{INTERVIEW_KINDS, INTERVIEW_STATUSES};
use crate::S;

#[derive(Serialize, FromRow, Clone)]
struct IvRow {
    id: i64,
    candidate_id: i64,
    full_name: String,
    phone: Option<String>,
    vacancy_id: Option<i64>,
    vacancy_title: Option<String>,
    scheduled_at: DateTime<Utc>,
    duration_min: i32,
    kind: String,
    location: Option<String>,
    status: String,
    comment: Option<String>,
    interviewer_name: Option<String>,
    reason: Option<String>,
    initiator: Option<String>,
    outcome: Option<String>,
    result_comment: Option<String>,
    confirmed_at: Option<DateTime<Utc>>,
    confirmed_via: Option<String>,
    reschedule_count: i32,
    log: serde_json::Value,
}

#[derive(Serialize)]
struct Chip {
    id: i64,
    time: String,
    name: String,
    status: String,
}

#[derive(Serialize)]
struct TChip {
    id: i64,
    time: String,
    title: String,
    kind: String,
    done: bool,
}

#[derive(Serialize)]
struct Day {
    date: String,
    day: u32,
    in_month: bool,
    today: bool,
    selected: bool,
    chips: Vec<Chip>,
    extra: usize,
    tchips: Vec<TChip>,
    textra: usize,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct IvQuery {
    month: String,
    day: String,
    st: String,
    /// напоминания в календаре: mine (по умолчанию) | all | off
    tk: String,
}

fn local_midnight_utc(d: NaiveDate) -> DateTime<Utc> {
    tz().from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).single().map(|x| x.with_timezone(&Utc)).unwrap_or_else(Utc::now)
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<IvQuery>) -> Res<Html<String>> {
    let today = Utc::now().with_timezone(&tz()).date_naive();
    let month_first = NaiveDate::parse_from_str(&format!("{}-01", q.month), "%Y-%m-%d").unwrap_or_else(|_| today.with_day(1).unwrap());
    let next_first = (month_first + Duration::days(32)).with_day(1).unwrap();
    let prev_first = (month_first - Duration::days(1)).with_day(1).unwrap();

    let grid_start = month_first - Duration::days(month_first.weekday().num_days_from_monday() as i64);
    let mut grid_end = next_first;
    while grid_end.weekday().num_days_from_monday() != 0 {
        grid_end += Duration::days(1);
    }

    let st = INTERVIEW_STATUSES.iter().find(|(k, _)| *k == q.st).map(|(k, _)| k.to_string()).unwrap_or_default();
    let rows: Vec<IvRow> = sqlx::query_as(&format!(
        "SELECT i.id, i.candidate_id, c.full_name, c.phone, i.vacancy_id, v.title AS vacancy_title, i.scheduled_at, i.duration_min, \
         i.kind, i.location, i.status, i.comment, u.name AS interviewer_name, rr.name AS reason, {} \
         FROM interviews i JOIN candidates c ON c.id = i.candidate_id LEFT JOIN vacancies v ON v.id = i.vacancy_id \
         LEFT JOIN users u ON u.id = i.interviewer_id LEFT JOIN reject_reasons rr ON rr.id = i.reason_id \
         WHERE i.scheduled_at >= $1 AND i.scheduled_at < $2 AND ($3 = '' OR i.status = $3) ORDER BY i.scheduled_at",
        crate::transition::IV_EXTRA
    ))
    .bind(local_midnight_utc(grid_start))
    .bind(local_midnight_utc(grid_end))
    .bind(&st)
    .fetch_all(&s.db)
    .await?;

    let tk = match q.tk.as_str() {
        "all" => "all",
        "off" => "off",
        _ => "mine",
    };
    let tasks: Vec<crate::routes::TaskRow> = if tk == "off" {
        Vec::new()
    } else {
        sqlx::query_as(&format!(
            "{} WHERE t.due_at >= $1 AND t.due_at < $2 AND ($3 OR t.assignee_id = $4) ORDER BY t.due_at",
            crate::routes::TASK_SELECT
        ))
        .bind(local_midnight_utc(grid_start))
        .bind(local_midnight_utc(grid_end))
        .bind(tk == "all")
        .bind(user.id)
        .fetch_all(&s.db)
        .await?
    };
    let mut tasks_by_day: HashMap<NaiveDate, Vec<&crate::routes::TaskRow>> = HashMap::new();
    for t in &tasks {
        if let Some(d) = t.due_at {
            tasks_by_day.entry(d.with_timezone(&tz()).date_naive()).or_default().push(t);
        }
    }

    let selected = NaiveDate::parse_from_str(&q.day, "%Y-%m-%d")
        .ok()
        .unwrap_or(if today >= month_first && today < next_first { today } else { month_first });

    let mut by_day: HashMap<NaiveDate, Vec<&IvRow>> = HashMap::new();
    let mut month_stats: BTreeMap<String, i64> = BTreeMap::new();
    for r in &rows {
        let d = r.scheduled_at.with_timezone(&tz()).date_naive();
        by_day.entry(d).or_default().push(r);
        if d >= month_first && d < next_first {
            *month_stats.entry(r.status.clone()).or_default() += 1;
        }
    }

    let mut weeks: Vec<Vec<Day>> = Vec::new();
    let mut d = grid_start;
    while d < grid_end {
        let mut week = Vec::new();
        for _ in 0..7 {
            let items = by_day.get(&d).cloned().unwrap_or_default();
            let chips: Vec<Chip> = items
                .iter()
                .take(3)
                .map(|r| Chip {
                    id: r.id,
                    time: r.scheduled_at.with_timezone(&tz()).format("%H:%M").to_string(),
                    name: r.full_name.clone(),
                    status: r.status.clone(),
                })
                .collect();
            let titems = tasks_by_day.get(&d).cloned().unwrap_or_default();
            let tchips: Vec<TChip> = titems
                .iter()
                .take(2)
                .map(|t| TChip {
                    id: t.id,
                    time: t.due_at.map(|x| x.with_timezone(&tz()).format("%H:%M").to_string()).unwrap_or_default(),
                    title: t.title.clone(),
                    kind: t.kind.clone(),
                    done: t.done,
                })
                .collect();
            week.push(Day {
                date: d.format("%Y-%m-%d").to_string(),
                day: d.day(),
                in_month: d >= month_first && d < next_first,
                today: d == today,
                selected: d == selected,
                chips,
                extra: items.len().saturating_sub(3),
                textra: titems.len().saturating_sub(2),
                tchips,
            });
            d += Duration::days(1);
        }
        weeks.push(week);
    }
    let day_items: Vec<&IvRow> = by_day.get(&selected).cloned().unwrap_or_default();
    let day_tasks: Vec<&crate::routes::TaskRow> = tasks_by_day.get(&selected).cloned().unwrap_or_default();

    const MONTHS: [&str; 12] = ["январь", "февраль", "март", "апрель", "май", "июнь", "июль", "август", "сентябрь", "октябрь", "ноябрь", "декабрь"];
    let title = format!("{} {}", MONTHS[month_first.month0() as usize], month_first.year());
    let link = |m: NaiveDate| format!("/interviews?month={}&st={}&tk={}", m.format("%Y-%m"), st, tk);
    let (prev, next, now) = (link(prev_first), link(next_first), link(today.with_day(1).unwrap()));
    let day_href = |dstr: &str| format!("/interviews?month={}&day={}&st={}&tk={}", month_first.format("%Y-%m"), dstr, st, tk);
    let day_links: HashMap<String, String> =
        weeks.iter().flatten().map(|d| (d.date.clone(), day_href(&d.date))).collect();
    let selected_title = format!("{} {}", selected.day(), ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"][selected.month0() as usize]);
    let month_key = month_first.format("%Y-%m").to_string();
    let total_month: i64 = month_stats.values().sum();

    let vacancies = open_vacancies(&s.db).await?;
    let users = load_users(&s.db).await?;
    render(
        &s,
        "interviews/index.html",
        context! {
            user, nav => "interviews", weeks, title, prev, next, now, st, day_links, selected_title, day_items, day_tasks, tk,
            month_stats, total_month, month_key, selected => selected.format("%Y-%m-%d").to_string(), vacancies, users,
        },
    )
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SearchQ {
    q: String,
}

#[derive(Serialize, FromRow)]
struct Found {
    id: i64,
    full_name: String,
    job_title: Option<String>,
    phone: Option<String>,
}

pub async fn search(State(s): State<S>, _user: User, Query(q): Query<SearchQ>) -> Res<Html<String>> {
    let mut sql = String::from("SELECT c.id, c.full_name, c.job_title, c.phone FROM candidates c WHERE NOT c.archived");
    let words: Vec<String> = q.q.split_whitespace().take(5).map(|w| format!("%{}%", like_escape(&w.to_lowercase()))).collect();
    for i in 0..words.len() {
        sql.push_str(&format!(" AND c.search LIKE ${}", i + 1));
    }
    sql.push_str(" ORDER BY c.updated_at DESC LIMIT 10");
    let mut query = sqlx::query_as::<_, Found>(&sql);
    for w in &words {
        query = query.bind(w);
    }
    let found = query.fetch_all(&s.db).await?;
    render(&s, "interviews/_search.html", context! { found })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct IvForm {
    #[serde(deserialize_with = "opt_i64")]
    candidate_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    vacancy_id: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    interviewer_id: Option<i64>,
    scheduled_at: String,
    #[serde(deserialize_with = "opt_i32")]
    duration: Option<i32>,
    kind: String,
    location: String,
    comment: String,
}

pub async fn create(State(s): State<S>, user: User, headers: HeaderMap, Form(f): Form<IvForm>) -> Res<Redirect> {
    let (Some(cid), Some(at)) = (f.candidate_id, parse_local(&f.scheduled_at)) else {
        return Ok(back(&headers, "/interviews"));
    };
    let kind = INTERVIEW_KINDS.iter().find(|(k, _)| *k == f.kind).map(|(k, _)| *k).unwrap_or("office");
    crate::ops::create_interview(
        &s.db, Some(user.id), cid, f.vacancy_id, at, f.duration.unwrap_or(30), kind, nonempty(&f.location),
        f.interviewer_id, nonempty(&f.comment),
    )
    .await?;
    Ok(back(&headers, "/interviews"))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct IvStatus {
    status: String,
}

pub async fn set_status(State(s): State<S>, user: User, headers: HeaderMap, Path(id): Path<i64>, Form(f): Form<IvStatus>) -> Res<Redirect> {
    let Some((status, label)) = INTERVIEW_STATUSES.iter().find(|(k, _)| *k == f.status).copied() else {
        return Ok(back(&headers, "/interviews"));
    };
    let _ = label;
    crate::ops::set_interview_status(&s.db, Some(user.id), id, status).await?.ok_or_else(AppError::not_found)?;
    Ok(back(&headers, "/interviews"))
}

pub async fn delete(State(s): State<S>, _user: User, headers: HeaderMap, Path(id): Path<i64>) -> Res<Redirect> {
    sqlx::query("DELETE FROM interviews WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(back(&headers, "/interviews"))
}
