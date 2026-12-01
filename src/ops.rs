//! Общие операции, которыми пользуются и экраны, и API: так логика и события вебхуков не расходятся.

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;

use crate::funnel;
use crate::util::tz;

pub async fn add_activity(
    db: &PgPool,
    cid: i64,
    user: Option<i64>,
    kind: &str,
    body: &str,
    at: Option<DateTime<Utc>>,
    source: Option<&str>,
    external_id: Option<&str>,
) -> anyhow::Result<Option<i64>> {
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO activities (candidate_id, user_id, kind, body, occurred_at, source, external_id) \
         VALUES ($1,$2,$3,$4,COALESCE($5, now()),$6,$7) \
         ON CONFLICT (source, external_id) WHERE external_id IS NOT NULL DO NOTHING RETURNING id",
    )
    .bind(cid)
    .bind(user)
    .bind(kind)
    .bind(body)
    .bind(at)
    .bind(source)
    .bind(external_id)
    .fetch_optional(db)
    .await?;
    if let Some(id) = id {
        sqlx::query("UPDATE candidates SET updated_at = now() WHERE id = $1").bind(cid).execute(db).await?;
        crate::events::activity_created(db, id);
    }
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
pub async fn create_interview(
    db: &PgPool,
    user: Option<i64>,
    cid: i64,
    vid: Option<i64>,
    at: DateTime<Utc>,
    duration: i32,
    kind: &str,
    location: Option<String>,
    interviewer: Option<i64>,
    comment: Option<String>,
) -> anyhow::Result<i64> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO interviews (candidate_id, vacancy_id, scheduled_at, duration_min, kind, location, interviewer_id, comment, created_by) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(cid)
    .bind(vid)
    .bind(at)
    .bind(duration.clamp(5, 480))
    .bind(kind)
    .bind(&location)
    .bind(interviewer.or(user))
    .bind(comment)
    .bind(user)
    .fetch_one(db)
    .await?;
    let when = at.with_timezone(&tz()).format("%d.%m.%Y %H:%M");
    let place = location.filter(|l| !l.trim().is_empty()).map(|l| format!(" · {l}")).unwrap_or_default();
    funnel::log_activity(db, cid, None, user, "meeting", &format!("Назначено собеседование на {when}{place}")).await?;
    funnel::sync_interview_status(db, user, cid, vid, "planned").await?;
    crate::events::interview_created(db, id);
    Ok(id)
}

/// Меняет статус собеседования и двигает соискателя по воронке. None — собеседования нет.
pub async fn set_interview_status(db: &PgPool, user: Option<i64>, id: i64, status: &str) -> anyhow::Result<Option<i64>> {
    let label = crate::view::INTERVIEW_STATUSES.iter().find(|(k, _)| *k == status).map(|(_, l)| *l).unwrap_or(status);
    let row: Option<(i64, Option<i64>)> = sqlx::query_as("UPDATE interviews SET status = $2 WHERE id = $1 RETURNING candidate_id, vacancy_id")
        .bind(id)
        .bind(status)
        .fetch_optional(db)
        .await?;
    let Some((cid, vid)) = row else { return Ok(None) };
    funnel::log_activity(db, cid, None, user, "meeting", &format!("Собеседование: {}", label.to_lowercase())).await?;
    funnel::sync_interview_status(db, user, cid, vid, status).await?;
    crate::events::interview_status_changed(db, id);
    Ok(Some(cid))
}

pub fn offer_status(s: &str) -> &'static str {
    match s {
        "sent" => "sent",
        "accepted" => "accepted",
        "declined" => "declined",
        _ => "draft",
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn create_offer(
    db: &PgPool,
    user: Option<i64>,
    cid: i64,
    vid: Option<i64>,
    position: &str,
    salary: Option<i32>,
    start: Option<NaiveDate>,
    status: &str,
    comment: Option<String>,
) -> anyhow::Result<i64> {
    let status = offer_status(status);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO offers (candidate_id, vacancy_id, position, salary, start_date, status, comment, created_by) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id",
    )
    .bind(cid)
    .bind(vid)
    .bind(position)
    .bind(salary)
    .bind(start)
    .bind(status)
    .bind(comment)
    .bind(user)
    .fetch_one(db)
    .await?;
    funnel::log_activity(db, cid, None, user, "system", &format!("Оффер на «{position}» создан")).await?;
    crate::events::offer_created(db, id);
    if status == "accepted" {
        after_accept(db, user, id).await?;
    }
    Ok(id)
}

pub async fn set_offer_status(db: &PgPool, user: Option<i64>, id: i64, status: &str) -> anyhow::Result<Option<i64>> {
    let status = offer_status(status);
    let row: Option<(i64, String)> = sqlx::query_as("UPDATE offers SET status = $2 WHERE id = $1 RETURNING candidate_id, position")
        .bind(id)
        .bind(status)
        .fetch_optional(db)
        .await?;
    let Some((cid, position)) = row else { return Ok(None) };
    let label = crate::view::OFFER_STATUSES.iter().find(|(k, _)| *k == status).map(|(_, l)| *l).unwrap_or(status);
    funnel::log_activity(db, cid, None, user, "system", &format!("Оффер на «{position}»: {}", label.to_lowercase())).await?;
    crate::events::offer_status_changed(db, id);
    if status == "accepted" {
        after_accept(db, user, id).await?;
    }
    Ok(Some(cid))
}

/// Принятый оффер переводит соискателя в статус с флагом «нанят».
async fn after_accept(db: &PgPool, user: Option<i64>, offer_id: i64) -> anyhow::Result<()> {
    let (cid, vid): (i64, Option<i64>) = sqlx::query_as("SELECT candidate_id, vacancy_id FROM offers WHERE id = $1").bind(offer_id).fetch_one(db).await?;
    let funnel_id: i64 = match vid {
        Some(v) => sqlx::query_scalar("SELECT funnel_id FROM vacancies WHERE id = $1").bind(v).fetch_one(db).await?,
        None => funnel::default_funnel(db).await?,
    };
    let hired: Option<i64> = sqlx::query_scalar("SELECT id FROM statuses WHERE funnel_id = $1 AND is_hired ORDER BY sort LIMIT 1").bind(funnel_id).fetch_optional(db).await?;
    if let Some(h) = hired {
        let app: Option<i64> = match vid {
            Some(v) => sqlx::query_scalar("SELECT id FROM applications WHERE candidate_id = $1 AND vacancy_id = $2").bind(cid).bind(v).fetch_optional(db).await?,
            None => None,
        };
        funnel::apply_status(db, user, cid, app, Some(h), None, None).await?;
    }
    Ok(())
}

/// Сохраняет файл соискателя на диск и в БД.
pub async fn store_file(db: &PgPool, cid: i64, user: Option<i64>, name: &str, mime: Option<String>, data: &[u8]) -> anyhow::Result<i64> {
    let dir = crate::routes::extras::upload_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let stored = crate::auth::new_token()[..32].to_string();
    tokio::fs::write(dir.join(&stored), data).await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO files (candidate_id, name, mime, size, stored, uploaded_by) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id")
        .bind(cid)
        .bind(name)
        .bind(mime)
        .bind(data.len() as i64)
        .bind(stored)
        .bind(user)
        .fetch_one(db)
        .await?;
    funnel::log_activity(db, cid, None, user, "system", &format!("Загружен файл «{name}»")).await?;
    Ok(id)
}
