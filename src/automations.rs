//! Автоматизации: «когда соискатель попал в статус X — создать задачу / записать комментарий / назначить ответственного».
use sqlx::PgPool;

#[derive(sqlx::FromRow)]
struct Rule {
    id: i64,
    name: String,
    action: String,
    title: String,
    due_hours: i32,
}

/// Вызывается из `funnel::apply_status` после смены статуса. Ошибки не прерывают смену статуса.
pub async fn run(db: &PgPool, cid: i64, status_id: i64, user_id: Option<i64>) {
    if let Err(e) = run_inner(db, cid, status_id, user_id).await {
        tracing::warn!("автоматизации: {e:#}");
    }
}

async fn run_inner(db: &PgPool, cid: i64, status_id: i64, user_id: Option<i64>) -> anyhow::Result<()> {
    let rules: Vec<Rule> = sqlx::query_as("SELECT id, name, action, title, due_hours FROM automations WHERE active AND status_id = $1 ORDER BY id")
        .bind(status_id)
        .fetch_all(db)
        .await?;
    if rules.is_empty() {
        return Ok(());
    }
    let (name, owner): (String, Option<i64>) = sqlx::query_as("SELECT full_name, owner_id FROM candidates WHERE id = $1").bind(cid).fetch_one(db).await?;
    let status: String = sqlx::query_scalar("SELECT name FROM statuses WHERE id = $1").bind(status_id).fetch_one(db).await?;
    for r in rules {
        let text = r.title.replace("{имя}", &name).replace("{статус}", &status);
        match r.action.as_str() {
            "task" => {
                let assignee = owner.or(user_id);
                sqlx::query(
                    "INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by) VALUES ($1, now() + make_interval(hours => $2), $3, $4, $5)",
                )
                .bind(if text.trim().is_empty() { format!("Следующий шаг: {name}") } else { text })
                .bind(r.due_hours.max(0))
                .bind(assignee)
                .bind(cid)
                .bind(user_id)
                .execute(db)
                .await?;
            }
            "note" => {
                crate::funnel::log_activity(db, cid, None, None::<i64>, "system", &format!("Автоматизация «{}»: {}", r.name, text)).await?;
            }
            "assign_me" => {
                if let Some(u) = user_id {
                    sqlx::query("UPDATE candidates SET owner_id = $2 WHERE id = $1 AND owner_id IS NULL").bind(cid).bind(u).execute(db).await?;
                }
            }
            _ => {}
        }
        sqlx::query("UPDATE automations SET runs = runs + 1 WHERE id = $1").bind(r.id).execute(db).await?;
    }
    Ok(())
}
