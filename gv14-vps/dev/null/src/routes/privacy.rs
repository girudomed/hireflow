//! Персональные данные (152-ФЗ): «право на забвение» и очистка по сроку хранения.
use axum::extract::{Path, State};
use axum::response::{Html, Redirect};
use axum::Form;
use minijinja::context;
use serde::Deserialize;
use sqlx::PgPool;

use crate::audit;
use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::extras::upload_dir;
use crate::routes::render;
use crate::util::opt_i32;
use crate::S;

/// Необратимо обезличивает соискателя: контакты, резюме, заметки и файлы удаляются,
/// остаётся «пустая» запись для статистики (источник, даты, статусы воронки).
pub async fn anonymize(db: &PgPool, id: i64) -> anyhow::Result<()> {
    let stored: Vec<String> = sqlx::query_scalar("SELECT stored FROM files WHERE candidate_id = $1").bind(id).fetch_all(db).await?;
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM files WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM activities WHERE candidate_id = $1 AND kind NOT IN ('stage', 'system')").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE activities SET body = '' WHERE candidate_id = $1 AND kind = 'system'").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM tasks WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM scorecards WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    // переписка, звонки и разборы из Retynex — персональные данные: удаляются вместе с карточкой
    for t in ["rx_messages", "rx_chats", "rx_calls", "rx_dialogs", "scenario_runs"] {
        sqlx::query(&format!("DELETE FROM {t} WHERE candidate_id = $1")).bind(id).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM external_refs WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE interviews SET comment = NULL, location = NULL WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE offers SET comment = NULL WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query("UPDATE applications SET reject_comment = NULL WHERE candidate_id = $1").bind(id).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE candidates SET full_name = 'Обезличен #' || id, birth_date = NULL, email = NULL, phone = NULL, telegram = NULL, city = NULL, \
         company = NULL, job_title = NULL, link = NULL, summary = NULL, salary_expectation = NULL, tags = '{}', custom = '{}', \
         email_norm = NULL, phone_norm = NULL, search = '', archived = TRUE, consent = 'none', consent_at = NULL, rating = 0, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for name in stored {
        let _ = tokio::fs::remove_file(upload_dir().join(name)).await;
    }
    Ok(())
}

pub async fn anonymize_one(State(s): State<S>, user: User, Path(id): Path<i64>) -> Res<Redirect> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    anonymize(&s.db, id).await?;
    audit::by(&s.db, &user, "retention", "candidate", Some(id), "Соискатель обезличен (по требованию субъекта ПДн)").await;
    Ok(Redirect::to(&format!("/candidates/{id}")))
}

/// Кого можно обезличить: архивные и отказные, без движения дольше `months` месяцев.
const DUE_SQL: &str = "FROM candidates c LEFT JOIN statuses s ON s.id = c.status_id \
    WHERE c.full_name NOT LIKE 'Обезличен #%' AND (c.archived OR s.grp = 'reject') AND c.updated_at < now() - make_interval(months => $1)";

pub async fn due_count(db: &PgPool, months: i32) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(&format!("SELECT count(*) {DUE_SQL}")).bind(months).fetch_one(db).await?)
}

pub async fn run_retention(db: &PgPool, months: i32) -> anyhow::Result<usize> {
    let ids: Vec<i64> = sqlx::query_scalar(&format!("SELECT c.id {DUE_SQL} LIMIT 5000")).bind(months).fetch_all(db).await?;
    for id in &ids {
        anonymize(db, *id).await?;
    }
    Ok(ids.len())
}

pub fn policy_months() -> Option<i32> {
    std::env::var("RETENTION_MONTHS").ok().and_then(|v| v.trim().parse().ok()).filter(|m| *m >= 1)
}

/// Фоновая очистка раз в сутки, если задан RETENTION_MONTHS.
pub fn spawn_job(db: PgPool) {
    let Some(months) = policy_months() else { return };
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            match run_retention(&db, months).await {
                Ok(n) if n > 0 => {
                    tracing::info!("срок хранения ПДн: обезличено {n}");
                    audit::log(&db, None, "система", "", "retention", "candidates", None, &format!("Автоматическая очистка по сроку хранения ({months} мес.): обезличено {n}")).await;
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("очистка ПДн: {e:#}"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(86_400 - 600)).await;
        }
    });
}

async fn show(s: &S, user: User, months: i32, ran: Option<usize>) -> Res<Html<String>> {
    let due = due_count(&s.db, months).await?;
    let consent: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE consent = 'given'), count(*) FILTER (WHERE consent = 'requested'), count(*) FILTER (WHERE consent = 'none') FROM candidates WHERE full_name NOT LIKE 'Обезличен #%'",
    )
    .fetch_one(&s.db)
    .await?;
    render(s, "settings_privacy.html", context! { user, nav => "settings", tab => "privacy", months, due, ran, policy => policy_months(), consent })
}

pub async fn page(State(s): State<S>, user: User) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    show(&s, user, policy_months().unwrap_or(36), None).await
}

/// «Пересчитать»: показывает число подходящих при другом сроке, ничего не меняя.
pub async fn page_post(State(s): State<S>, user: User, Form(f): Form<RunForm>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    show(&s, user, f.months.unwrap_or(36).clamp(1, 240), None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RunForm {
    #[serde(deserialize_with = "opt_i32")]
    months: Option<i32>,
    confirm: String,
}

pub async fn run(State(s): State<S>, user: User, Form(f): Form<RunForm>) -> Res<Html<String>> {
    if !user.is_admin() {
        return Err(AppError::forbidden());
    }
    let months = f.months.unwrap_or(36).clamp(1, 240);
    if f.confirm != "yes" {
        return show(&s, user, months, None).await;
    }
    let n = run_retention(&s.db, months).await?;
    audit::by(&s.db, &user, "retention", "candidates", None, &format!("Очистка по сроку хранения ({months} мес.): обезличено {n}")).await;
    show(&s, user, months, Some(n)).await
}
