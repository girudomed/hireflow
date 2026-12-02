//! Отчёт «Движение статусов»: сколько кандидатов перешло в каждый статус по месяцам / дням.
use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use chrono::{Datelike, Duration, NaiveDate, TimeZone, Utc};
use minijinja::context;
use serde::{Deserialize, Serialize};

use crate::auth::User;
use crate::error::Res;
use crate::funnel;
use crate::routes::{load_funnels, load_users, render};
use crate::util::*;
use crate::S;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ReportQ {
    mode: String,
    from: String,
    to: String,
    #[serde(deserialize_with = "opt_i64")]
    vacancy: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    user: Option<i64>,
    #[serde(deserialize_with = "opt_i64")]
    funnel: Option<i64>,
    export: String,
}

#[derive(Serialize)]
struct Row {
    name: String,
    grp: String,
    color: String,
    cells: Vec<i64>,
    total: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct VacOpt {
    id: i64,
    title: String,
}

pub async fn index(State(s): State<S>, user: User, Query(q): Query<ReportQ>) -> Res<Response> {
    let today = Utc::now().with_timezone(&tz()).date_naive();
    let by_day = q.mode == "day";

    // границы периода и список корзин
    let (labels, keys, from_date, to_date, from_val, to_val): (Vec<String>, Vec<NaiveDate>, NaiveDate, NaiveDate, String, String) = if by_day {
        let to = NaiveDate::parse_from_str(&q.to, "%Y-%m-%d").unwrap_or(today);
        let from = NaiveDate::parse_from_str(&q.from, "%Y-%m-%d").unwrap_or(to - Duration::days(13));
        let from = from.max(to - Duration::days(92));
        let n = (to - from).num_days().max(0);
        let keys: Vec<NaiveDate> = (0..=n).map(|i| from + Duration::days(i)).collect();
        let labels = keys.iter().map(|d| d.format("%d.%m").to_string()).collect();
        (labels, keys, from, to + Duration::days(1), from.format("%Y-%m-%d").to_string(), to.format("%Y-%m-%d").to_string())
    } else {
        let parse = |s: &str| NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").ok();
        let to_first = parse(&q.to).unwrap_or(today.with_day(1).unwrap());
        let mut from_first = parse(&q.from).unwrap_or_else(|| {
            let mut d = to_first;
            for _ in 0..5 {
                d = (d - Duration::days(1)).with_day(1).unwrap();
            }
            d
        });
        if from_first > to_first {
            from_first = to_first;
        }
        let mut keys = Vec::new();
        let mut d = from_first;
        while d <= to_first && keys.len() < 36 {
            keys.push(d);
            d = (d + Duration::days(32)).with_day(1).unwrap();
        }
        let labels = keys.iter().map(|d| d.format("%m.%Y").to_string()).collect();
        let end = (to_first + Duration::days(32)).with_day(1).unwrap();
        (labels, keys, from_first, end, from_first.format("%Y-%m").to_string(), to_first.format("%Y-%m").to_string())
    };

    let to_utc = |d: NaiveDate| tz().from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).single().map(|x| x.with_timezone(&Utc)).unwrap_or_else(Utc::now);
    let funnel_id = match q.funnel {
        Some(f) => f,
        None => funnel::default_funnel(&s.db).await?,
    };
    let statuses: Vec<(i64, String, String, String)> =
        sqlx::query_as("SELECT id, name, grp, color FROM statuses WHERE funnel_id = $1 ORDER BY sort, id").bind(funnel_id).fetch_all(&s.db).await?;

    let trunc = if by_day { "day" } else { "month" };
    let sql = format!(
        "SELECT l.to_status_id, date_trunc('{trunc}', (l.at AT TIME ZONE 'UTC') + make_interval(secs => $5))::date AS bucket, count(*) \
         FROM status_log l JOIN statuses s ON s.id = l.to_status_id \
         WHERE l.at >= $1 AND l.at < $2 AND s.funnel_id = $6 AND ($3::bigint IS NULL OR l.vacancy_id = $3) \
         AND ($4::bigint IS NULL OR l.user_id = $4) GROUP BY 1, 2"
    );
    let data: Vec<(i64, NaiveDate, i64)> = sqlx::query_as(&sql)
        .bind(to_utc(from_date))
        .bind(to_utc(to_date))
        .bind(q.vacancy)
        .bind(q.user)
        .bind(tz().local_minus_utc() as f64)
        .bind(funnel_id)
        .fetch_all(&s.db)
        .await?;
    let mut map: HashMap<(i64, NaiveDate), i64> = HashMap::new();
    for (sid, b, n) in data {
        map.insert((sid, b), n);
    }
    let rows: Vec<Row> = statuses
        .into_iter()
        .map(|(id, name, grp, color)| {
            let cells: Vec<i64> = keys.iter().map(|k| map.get(&(id, *k)).copied().unwrap_or(0)).collect();
            let total = cells.iter().sum();
            Row { name, grp, color, cells, total }
        })
        .collect();

    if q.export == "1" {
        let mut w = csv::WriterBuilder::new().delimiter(b';').from_writer(Vec::new());
        let mut head = vec!["Статус".to_string()];
        head.extend(labels.iter().cloned());
        head.push("Итого".into());
        w.write_record(&head)?;
        for r in &rows {
            let mut rec = vec![r.name.clone()];
            rec.extend(r.cells.iter().map(|c| c.to_string()));
            rec.push(r.total.to_string());
            w.write_record(&rec)?;
        }
        let mut body = vec![0xEF, 0xBB, 0xBF];
        body.extend(w.into_inner().map_err(|e| anyhow::anyhow!("csv: {e}"))?);
        return Ok((
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8")),
                (header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"status-movement.csv\"")),
            ],
            body,
        )
            .into_response());
    }

    let vacancies: Vec<VacOpt> = sqlx::query_as("SELECT id, title FROM vacancies ORDER BY created_at DESC").fetch_all(&s.db).await?;
    let users = load_users(&s.db).await?;
    let funnels = load_funnels(&s.db).await?;
    let grand: i64 = rows.iter().map(|r| r.total).sum();
    let mode = if by_day { "day" } else { "month" };
    Ok(render(
        &s,
        "reports.html",
        context! {
            user, nav => "analytics", mode, labels, rows, from_val, to_val, vacancies, users, funnels, grand,
            f_vacancy => q.vacancy, f_user => q.user, f_funnel => funnel_id,
        },
    )?
    .into_response())
}
