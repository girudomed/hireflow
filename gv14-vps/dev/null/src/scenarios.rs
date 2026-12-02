//! Сценарии обработки: набор шагов (звонок / сообщение / задача) со сдвигом по дням.
//! Запуск создаёт задачи на все шаги сразу — весь план виден в календаре и в очереди звонков.
//! Остановка: кандидат ответил или дозвонились (если включено в сценарии), этап ушёл в отказ/нанят, ручная остановка, вакансия закрыта.
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::funnel;
use crate::util::tz;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Step {
    #[serde(default)]
    pub day: i32,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
}

/// Строки вида «день | время | тип | заголовок | текст сообщения» → шаги. Ошибка — понятный текст.
pub fn parse_steps(text: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p: Vec<&str> = line.split('|').map(|x| x.trim()).collect();
        if p.len() < 4 {
            return Err(format!("Строка {}: нужно «день | время | тип | заголовок»", n + 1));
        }
        let day: i32 = p[0].parse().map_err(|_| format!("Строка {}: день — число (0 — сразу)", n + 1))?;
        if !(0..=365).contains(&day) {
            return Err(format!("Строка {}: день от 0 до 365", n + 1));
        }
        if NaiveTime::parse_from_str(p[1], "%H:%M").is_err() {
            return Err(format!("Строка {}: время в формате 11:00", n + 1));
        }
        let kind = match p[2] {
            "call" | "звонок" => "call",
            "message" | "сообщение" => "message",
            "task" | "задача" => "task",
            _ => return Err(format!("Строка {}: тип — call, message или task", n + 1)),
        };
        if p[3].is_empty() {
            return Err(format!("Строка {}: заголовок пустой", n + 1));
        }
        out.push(Step { day, time: p[1].to_string(), kind: kind.into(), title: p[3].to_string(), body: p.get(4).map(|x| x.to_string()).unwrap_or_default() });
    }
    if out.is_empty() {
        return Err("Добавьте хотя бы один шаг".into());
    }
    out.sort_by(|a, b| (a.day, &a.time).cmp(&(b.day, &b.time)));
    Ok(out)
}

pub fn steps_to_text(steps: &[Step]) -> String {
    steps.iter().map(|s| format!("{} | {} | {} | {}{}", s.day, s.time, s.kind, s.title, if s.body.is_empty() { String::new() } else { format!(" | {}", s.body) })).collect::<Vec<_>>().join("\n")
}

fn add_business_days(mut d: NaiveDate, n: i32) -> NaiveDate {
    let mut left = n;
    while left > 0 {
        d += Duration::days(1);
        if !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            left -= 1;
        }
    }
    // старт в выходной переносим на понедельник
    while matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
        d += Duration::days(1);
    }
    d
}

fn due_at(start: DateTime<Utc>, step: &Step, skip_weekends: bool) -> DateTime<Utc> {
    let start_local = start.with_timezone(&tz());
    let date = if skip_weekends { add_business_days(start_local.date_naive(), step.day) } else { start_local.date_naive() + Duration::days(step.day as i64) };
    let t = NaiveTime::parse_from_str(&step.time, "%H:%M").unwrap_or_else(|_| NaiveTime::from_hms_opt(11, 0, 0).unwrap());
    let due = tz().from_local_datetime(&date.and_time(t)).single().map(|x| x.with_timezone(&Utc)).unwrap_or(start);
    // шаг «сегодня», время которого уже прошло, ставим на ближайшие минуты
    if step.day == 0 && due < start {
        start + Duration::minutes(15)
    } else {
        due
    }
}

#[derive(sqlx::FromRow)]
struct Scn {
    name: String,
    steps: serde_json::Value,
    skip_weekends: bool,
}

/// Запуск сценария для кандидата. Ok(None) — такой сценарий у него уже идёт.
pub async fn enroll(db: &PgPool, user: Option<i64>, scenario_id: i64, cid: i64) -> anyhow::Result<Option<i64>> {
    let Some(scn): Option<Scn> = sqlx::query_as("SELECT name, steps, skip_weekends FROM scenarios WHERE id = $1 AND active").bind(scenario_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let steps: Vec<Step> = serde_json::from_value(scn.steps).unwrap_or_default();
    if steps.is_empty() {
        return Ok(None);
    }
    let Some((name, owner, vacancy)): Option<(String, Option<i64>, Option<String>)> = sqlx::query_as(
        "SELECT c.full_name, c.owner_id, (SELECT v.title FROM applications ap JOIN vacancies v ON v.id = ap.vacancy_id WHERE ap.candidate_id = c.id ORDER BY ap.moved_at DESC LIMIT 1) FROM candidates c WHERE c.id = $1",
    )
    .bind(cid)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let run: Option<i64> = sqlx::query_scalar("INSERT INTO scenario_runs (scenario_id, candidate_id, started_by) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id")
        .bind(scenario_id)
        .bind(cid)
        .bind(user)
        .fetch_optional(db)
        .await?;
    let Some(run) = run else { return Ok(None) };
    let assignee = owner.or(user);
    let now = Utc::now();
    let first_name = name.split_whitespace().nth(1).unwrap_or(&name).to_string();
    for (i, st) in steps.iter().enumerate() {
        let fill = |t: &str| t.replace("{имя}", &first_name).replace("{фио}", &name).replace("{вакансия}", vacancy.as_deref().unwrap_or("вакансия"));
        sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, candidate_id, created_by, kind, run_id, step, body, duration_min) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(fill(&st.title))
            .bind(due_at(now, st, scn.skip_weekends))
            .bind(assignee)
            .bind(cid)
            .bind(user)
            .bind(&st.kind)
            .bind(run)
            .bind(i as i32)
            .bind(if st.body.is_empty() { None } else { Some(fill(&st.body)) })
            .bind(if st.kind == "call" { 10 } else { 5 })
            .execute(db)
            .await?;
    }
    funnel::log_activity(db, cid, None, user, "system", &format!("Запущен сценарий «{}» ({} шагов)", scn.name, steps.len())).await?;
    Ok(Some(run))
}

/// Останавливает активные сценарии кандидата и убирает их невыполненные задачи.
/// `force = false` — только сценарии с флагом «останавливать при ответе»; true — любые (этап/ручная остановка).
pub async fn stop_for(db: &PgPool, cid: i64, reason: &str, force: bool) {
    if let Err(e) = stop_inner(db, cid, reason, force).await {
        tracing::warn!("остановка сценария: {e:#}");
    }
}

async fn stop_inner(db: &PgPool, cid: i64, reason: &str, force: bool) -> anyhow::Result<()> {
    let runs: Vec<(i64, String)> = sqlx::query_as(
        "UPDATE scenario_runs r SET status = 'stopped', stop_reason = $2, finished_at = now() FROM scenarios s \
         WHERE r.scenario_id = s.id AND r.candidate_id = $1 AND r.status = 'active' AND ($3 OR s.stop_on_reply) RETURNING r.id, s.name",
    )
    .bind(cid)
    .bind(reason)
    .bind(force)
    .fetch_all(db)
    .await?;
    for (id, name) in runs {
        sqlx::query("DELETE FROM tasks WHERE run_id = $1 AND NOT done").bind(id).execute(db).await?;
        funnel::log_activity(db, cid, None, None::<i64>, "system", &format!("Сценарий «{name}» остановлен: {reason}")).await?;
    }
    Ok(())
}

/// Вызывается из funnel::apply_status: отказ и «нанят» закрывают сценарии кандидата.
pub async fn on_status(db: &PgPool, cid: i64, grp: &str, hired: bool) {
    if grp == "reject" || hired {
        stop_for(db, cid, if hired { "кандидат принят" } else { "кандидату отказано" }, true).await;
    }
}

/// Если у запуска не осталось невыполненных задач — он завершён.
pub async fn maybe_finish(db: &PgPool, run_id: i64) {
    let _ = sqlx::query(
        "UPDATE scenario_runs SET status = 'done', finished_at = now() WHERE id = $1 AND status = 'active' AND NOT EXISTS (SELECT 1 FROM tasks WHERE run_id = $1 AND NOT done)",
    )
    .bind(run_id)
    .execute(db)
    .await;
}
