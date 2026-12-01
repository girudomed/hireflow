//! Доменная логика воронки: смена статуса кандидата/отклика, добавление в вакансию,
//! связь статусов собеседований со статусами воронки.
use sqlx::PgPool;

pub async fn default_funnel(db: &PgPool) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT id FROM funnels WHERE is_default AND NOT archived ORDER BY id LIMIT 1")
        .fetch_one(db)
        .await?)
}

pub async fn first_work_status(db: &PgPool, funnel_id: i64) -> anyhow::Result<Option<i64>> {
    Ok(sqlx::query_scalar("SELECT id FROM statuses WHERE funnel_id = $1 AND grp = 'work' ORDER BY sort, id LIMIT 1")
        .bind(funnel_id)
        .fetch_optional(db)
        .await?)
}

pub async fn status_for_state(db: &PgPool, funnel_id: i64, state: &str) -> anyhow::Result<Option<i64>> {
    Ok(sqlx::query_scalar("SELECT id FROM statuses WHERE funnel_id = $1 AND interview_state = $2 ORDER BY sort LIMIT 1")
        .bind(funnel_id)
        .bind(state)
        .fetch_optional(db)
        .await?)
}

async fn status_info(db: &PgPool, id: Option<i64>) -> anyhow::Result<Option<(String, String)>> {
    let Some(id) = id else { return Ok(None) };
    Ok(sqlx::query_as("SELECT name, grp FROM statuses WHERE id = $1").bind(id).fetch_optional(db).await?)
}

pub async fn log_activity(
    db: &PgPool,
    cid: i64,
    app_id: Option<i64>,
    user_id: impl Into<Option<i64>>,
    kind: &str,
    body: &str,
) -> anyhow::Result<()> {
    let user_id: Option<i64> = user_id.into();
    sqlx::query("INSERT INTO activities (candidate_id, application_id, user_id, kind, body) VALUES ($1,$2,$3,$4,$5)")
        .bind(cid)
        .bind(app_id)
        .bind(user_id)
        .bind(kind)
        .bind(body)
        .execute(db)
        .await?;
    Ok(())
}

/// Меняет статус. Если указан `app_id` — статус этого отклика; иначе последнего отклика кандидата;
/// если откликов нет — только статус самого кандидата. Статус кандидата всегда зеркалит последнее изменение.
pub async fn apply_status(
    db: &PgPool,
    user_id: impl Into<Option<i64>>,
    cid: i64,
    app_id: Option<i64>,
    status_id: Option<i64>,
    reason: Option<i64>,
    comment: Option<String>,
) -> anyhow::Result<()> {
    let user_id: Option<i64> = user_id.into();
    let app: Option<(i64, Option<i64>, String)> = match app_id {
        Some(a) => sqlx::query_as(
            "SELECT ap.id, ap.status_id, v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id \
             WHERE ap.id = $1 AND ap.candidate_id = $2",
        )
        .bind(a)
        .bind(cid)
        .fetch_optional(db)
        .await?,
        None => sqlx::query_as(
            "SELECT ap.id, ap.status_id, v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id \
             WHERE ap.candidate_id = $1 ORDER BY ap.moved_at DESC LIMIT 1",
        )
        .bind(cid)
        .fetch_optional(db)
        .await?,
    };
    let old: Option<i64> = match &app {
        Some(a) => a.1,
        None => sqlx::query_scalar("SELECT status_id FROM candidates WHERE id = $1").bind(cid).fetch_one(db).await?,
    };
    if old == status_id {
        return Ok(());
    }
    let new_info = status_info(db, status_id).await?;
    let old_info = status_info(db, old).await?;
    let is_reject = new_info.as_ref().map(|(_, g)| g == "reject").unwrap_or(false);

    let reason_name: Option<String> = match (is_reject, reason) {
        (true, Some(r)) => sqlx::query_scalar("SELECT name FROM reject_reasons WHERE id = $1").bind(r).fetch_optional(db).await?,
        _ => None,
    };

    if let Some((aid, _, _)) = &app {
        sqlx::query(
            "UPDATE applications SET status_id = $2, moved_at = now(), reject_reason_id = $3, reject_comment = $4 WHERE id = $1",
        )
        .bind(aid)
        .bind(status_id)
        .bind(if is_reject { reason } else { None })
        .bind(if is_reject { comment.clone() } else { None })
        .execute(db)
        .await?;
    }
    sqlx::query("UPDATE candidates SET status_id = $2, updated_at = now() WHERE id = $1")
        .bind(cid)
        .bind(status_id)
        .execute(db)
        .await?;
    let vacancy_id: Option<i64> = match &app {
        Some((aid, _, _)) => sqlx::query_scalar("SELECT vacancy_id FROM applications WHERE id = $1").bind(aid).fetch_optional(db).await?,
        None => None,
    };
    sqlx::query(
        "INSERT INTO status_log (candidate_id, application_id, vacancy_id, user_id, from_status_id, to_status_id) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(cid)
    .bind(app.as_ref().map(|a| a.0))
    .bind(vacancy_id)
    .bind(user_id)
    .bind(old)
    .bind(status_id)
    .execute(db)
    .await?;

    let scope = app.as_ref().map(|a| a.2.as_str()).unwrap_or("Статус");
    let mut text = format!(
        "{scope}: {} → {}",
        old_info.map(|s| s.0).unwrap_or_else(|| "Новый".into()),
        new_info.map(|s| s.0).unwrap_or_else(|| "Новый".into()),
    );
    if let Some(r) = reason_name {
        text.push_str(&format!(" (причина: {r})"));
    }
    if let Some(c) = comment.filter(|c| is_reject && !c.trim().is_empty()) {
        text.push_str(&format!(". {}", c.trim()));
    }
    log_activity(db, cid, app.as_ref().map(|a| a.0), user_id, "stage", &text).await?;
    crate::events::status_changed(db, cid, app.as_ref().map(|a| a.0), vacancy_id, old, status_id);
    if let Some(sid) = status_id {
        crate::automations::run(db, cid, sid, user_id).await;
        if let Ok(Some((grp, hired))) = sqlx::query_as::<_, (String, bool)>("SELECT grp, is_hired FROM statuses WHERE id = $1").bind(sid).fetch_optional(db).await {
            crate::scenarios::on_status(db, cid, &grp, hired).await;
        }
    }
    Ok(())
}

/// Добавляет кандидата в вакансию. `status`: None — первый статус «В работе» воронки вакансии,
/// Some(None) — новый отклик без статуса. false — уже был в этой вакансии.
pub async fn add_to_vacancy(
    db: &PgPool,
    user_id: impl Into<Option<i64>>,
    cid: i64,
    vid: i64,
    status: Option<Option<i64>>,
) -> anyhow::Result<bool> {
    let user_id: Option<i64> = user_id.into();
    let (funnel_id, title): (i64, String) =
        sqlx::query_as("SELECT funnel_id, title FROM vacancies WHERE id = $1").bind(vid).fetch_one(db).await?;
    let app_id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO applications (candidate_id, vacancy_id, sort) \
         VALUES ($1, $2, (SELECT COALESCE(max(sort), -1) + 1 FROM applications WHERE vacancy_id = $2)) \
         ON CONFLICT (candidate_id, vacancy_id) DO NOTHING RETURNING id",
    )
    .bind(cid)
    .bind(vid)
    .fetch_optional(db)
    .await?;
    let Some(app_id) = app_id else { return Ok(false) };
    log_activity(db, cid, Some(app_id), user_id, "system", &format!("Добавлен в вакансию «{title}»")).await?;
    crate::events::application_created(db, cid, app_id, vid);
    let target = match status {
        Some(s) => s,
        None => first_work_status(db, funnel_id).await?,
    };
    if target.is_some() {
        apply_status(db, user_id, cid, Some(app_id), target, None, None).await?;
    }
    Ok(true)
}

/// Статус собеседования → статус воронки (если в воронке настроено соответствие).
pub async fn sync_interview_status(
    db: &PgPool,
    user_id: impl Into<Option<i64>>,
    cid: i64,
    vacancy_id: Option<i64>,
    state: &str,
) -> anyhow::Result<()> {
    let user_id: Option<i64> = user_id.into();
    let app: Option<(i64, i64)> = match vacancy_id {
        Some(v) => sqlx::query_as(
            "SELECT ap.id, vc.funnel_id FROM applications ap JOIN vacancies vc ON vc.id = ap.vacancy_id \
             WHERE ap.candidate_id = $1 AND ap.vacancy_id = $2",
        )
        .bind(cid)
        .bind(v)
        .fetch_optional(db)
        .await?,
        None => None,
    };
    let (app_id, funnel_id) = match app {
        Some((a, f)) => (Some(a), f),
        None => (None, default_funnel(db).await?),
    };
    if let Some(status) = status_for_state(db, funnel_id, state).await? {
        apply_status(db, user_id, cid, app_id, Some(status), None, None).await?;
    }
    Ok(())
}
