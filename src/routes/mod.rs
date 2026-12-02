use axum::extract::DefaultBodyLimit;
use axum::http::HeaderMap;
use axum::response::{Html, Redirect};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;

use crate::error::Res;
use crate::S;

pub mod analytics;
pub mod audit_page;
pub mod calendar;
pub mod automation;
pub mod candidates;
pub mod dashboard;
pub mod eval;
pub mod extras;
pub mod import;
pub mod inbox;
pub mod interviews;
pub mod outreach;
pub mod scenarios;
pub mod login;
pub mod privacy;
pub mod profile;
pub mod reports;
pub mod settings;
pub mod tasks;
pub mod team;
pub mod tools;
pub mod ui;
pub mod vacancies;

pub fn render(s: &S, name: &str, ctx: minijinja::Value) -> Res<Html<String>> {
    let t = s.tpl.get_template(name)?;
    Ok(Html(t.render(ctx)?))
}

/// Редирект на страницу, с которой пришёл запрос (только путь, без хоста).
pub fn back(headers: &HeaderMap, default: &str) -> Redirect {
    let target = headers
        .get("referer")
        .and_then(|v| v.to_str().ok())
        .and_then(|r| {
            let rest = r.split_once("://")?.1;
            let idx = rest.find('/')?;
            Some(rest[idx..].to_string())
        })
        .filter(|p| p.starts_with('/') && !p.starts_with("//"))
        .unwrap_or_else(|| default.to_string());
    Redirect::to(&target)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Status {
    pub id: i64,
    pub funnel_id: i64,
    pub name: String,
    pub grp: String,
    pub sort: i32,
    pub color: String,
    pub is_hired: bool,
    pub interview_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Funnel {
    pub id: i64,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Reason {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct UserLite {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TaskRow {
    pub id: i64,
    pub title: String,
    pub due_at: Option<DateTime<Utc>>,
    pub done: bool,
    pub candidate_id: Option<i64>,
    pub candidate_name: Option<String>,
    pub assignee_name: Option<String>,
    pub kind: String,
    pub body: Option<String>,
    pub candidate_phone: Option<String>,
    pub run_id: Option<i64>,
    pub outcome: Option<String>,
}

pub const TASK_SELECT: &str = "SELECT t.id, t.title, t.due_at, t.done, t.candidate_id, \
    c.full_name AS candidate_name, u.name AS assignee_name, t.kind, t.body, c.phone AS candidate_phone, t.run_id, t.outcome \
    FROM tasks t LEFT JOIN candidates c ON c.id = t.candidate_id \
    LEFT JOIN users u ON u.id = t.assignee_id";

pub async fn load_statuses(db: &PgPool) -> anyhow::Result<Vec<Status>> {
    Ok(sqlx::query_as(
        "SELECT s.id, s.funnel_id, s.name, s.grp, s.sort, s.color, s.is_hired, s.interview_state FROM statuses s \
         JOIN funnels f ON f.id = s.funnel_id WHERE NOT f.archived ORDER BY f.is_default DESC, s.funnel_id, s.sort, s.id",
    )
    .fetch_all(db)
    .await?)
}

pub async fn load_funnels(db: &PgPool) -> anyhow::Result<Vec<Funnel>> {
    Ok(sqlx::query_as("SELECT id, name, is_default FROM funnels WHERE NOT archived ORDER BY is_default DESC, id")
        .fetch_all(db)
        .await?)
}

pub async fn load_reasons(db: &PgPool) -> anyhow::Result<Vec<Reason>> {
    Ok(sqlx::query_as("SELECT id, name FROM reject_reasons WHERE active AND kind = 'reject' ORDER BY sort, id").fetch_all(db).await?)
}

pub async fn load_users(db: &PgPool) -> anyhow::Result<Vec<UserLite>> {
    Ok(sqlx::query_as("SELECT id, name FROM users WHERE active ORDER BY name").fetch_all(db).await?)
}

async fn healthz(axum::extract::State(s): axum::extract::State<S>) -> (axum::http::StatusCode, &'static str) {
    match sqlx::query("SELECT 1").execute(&s.db).await {
        Ok(_) => (axum::http::StatusCode::OK, "ok"),
        Err(_) => (axum::http::StatusCode::SERVICE_UNAVAILABLE, "db down"),
    }
}

pub fn router(state: S) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/sw.js", get(ui::service_worker))
        .route("/ui/counters", get(ui::counters))
        .route("/ui/bell", get(ui::bell))
        .route("/ui/search", get(ui::search))
        .route("/ui/transition", get(crate::transition::form))
        .route("/candidates/:id/transition", post(crate::transition::submit))
        .route("/login", get(login::page).post(login::submit))
        .route("/login/2fa", post(login::submit_2fa))
        .route("/logout", post(login::logout))
        .route("/profile", get(profile::page))
        .route("/profile/password", post(profile::password))
        .route("/profile/2fa/start", post(profile::twofa_start))
        .route("/profile/2fa/enable", post(profile::twofa_enable))
        .route("/profile/2fa/disable", post(profile::twofa_disable))
        .route("/profile/sessions/revoke", post(profile::sessions_revoke))
        .route("/audit", get(audit_page::page))
        .route("/audit.csv", get(audit_page::csv))
        .route("/analytics", get(analytics::index))
        .route("/candidates/:id/rating", post(eval::set_rating))
        .route("/candidates/:id/scorecards", post(eval::create))
        .route("/scorecards/:id/delete", post(eval::delete))
        .route("/settings/privacy", get(privacy::page).post(privacy::page_post))
        .route("/settings/privacy/run", post(privacy::run))
        .route("/candidates/:id/anonymize", post(privacy::anonymize_one))
        .route("/settings/automations", get(automation::page).post(automation::create))
        .route("/settings/automations/:id/toggle", post(automation::toggle))
        .route("/settings/automations/:id/delete", post(automation::delete))
        .route("/", get(dashboard::index))
        // кандидаты
        .route("/candidates", get(candidates::list).post(candidates::create))
        .route("/candidates/new", get(candidates::new_form))
        .route("/candidates/export.csv", get(candidates::export))
        .route("/candidates/export.xlsx", get(tools::export_xlsx))
        .route("/candidates/duplicates", get(tools::duplicates))
        .route("/candidates/merge", post(tools::merge))
        .route("/candidates/:id/message", get(tools::message_route))
        .route("/candidates/bulk", post(candidates::bulk))
        .route("/calendar.ics", get(calendar::ics))
        .route("/profile/ics", post(calendar::regenerate))
        .route("/settings/channels", get(crate::sender::page).post(crate::sender::add))
        .route("/settings/channels/:id/check", post(crate::sender::check))
        .route("/settings/channels/:id/toggle", post(crate::sender::toggle))
        .route("/settings/channels/:id/delete", post(crate::sender::delete))
        .route("/inbox/send", post(crate::sender::send))
        .route("/inbox/check-wa/:cid", post(crate::sender::check_wa))
        .route("/inbox", get(inbox::index))
        .route("/inbox/list", get(inbox::list_partial))
        .route("/inbox/c/:cid", get(inbox::thread_partial))
        .route("/calls", get(inbox::calls))
        .route("/calls/queue", get(scenarios::queue))
        .route("/calls/:id/transcript", get(inbox::transcript))
        .route("/integrations/retynex/sync", post(inbox::sync_now))
        .route("/outreach", get(outreach::index))
        .route("/outreach/operators", post(outreach::map_operator))
        .route("/settings/scenarios", get(scenarios::settings_page).post(scenarios::save))
        .route("/settings/scenarios/:id", post(scenarios::save))
        .route("/settings/scenarios/:id/toggle", post(scenarios::toggle))
        .route("/settings/scenarios/:id/delete", post(scenarios::delete))
        .route("/scenarios/enroll", post(scenarios::enroll))
        .route("/scenario-runs/:id/stop", post(scenarios::stop_run))
        .route("/tasks/:id/outcome", post(scenarios::outcome))
        .route("/candidates/views", post(candidates::create_view))
        .route("/candidates/:id/med", post(candidates::save_med))
        .route("/candidates/views/:id/delete", post(candidates::delete_view))
        .route(
            "/candidates/import",
            get(import::page).post(import::upload).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/candidates/:id", get(candidates::show).post(candidates::update))
        .route("/candidates/:id/edit", get(candidates::edit_form))
        .route("/candidates/:id/archive", post(candidates::toggle_archive))
        .route("/candidates/:id/delete", post(extras::delete_candidate))
        .route("/candidates/:id/status", post(candidates::set_status))
        .route("/candidates/:id/activities", post(candidates::add_activity))
        .route("/candidates/:id/tasks", post(candidates::add_task))
        .route("/candidates/:id/applications", post(candidates::add_application))
        .route("/candidates/:id/consent", post(extras::consent))
        .route("/candidates/:id/custom", post(extras::save_custom))
        .route("/candidates/:id/offers", post(extras::create_offer))
        .route(
            "/candidates/:id/files",
            post(extras::upload).layer(DefaultBodyLimit::max(30 * 1024 * 1024)),
        )
        .route("/activities/:id/delete", post(candidates::delete_activity))
        .route("/files/:id", get(extras::download))
        .route("/files/:id/delete", post(extras::delete_file))
        .route("/offers/:id/status", post(extras::offer_set_status))
        .route("/offers/:id/delete", post(extras::delete_offer))
        // собеседования
        .route("/interviews", get(interviews::index).post(interviews::create))
        .route("/interviews/search", get(interviews::search))
        .route("/interviews/:id/status", post(interviews::set_status))
        .route("/interviews/:id/delete", post(interviews::delete))
        // вакансии и воронка
        .route("/vacancies", get(vacancies::list).post(vacancies::create))
        .route("/vacancies/new", get(vacancies::new_form))
        .route("/vacancies/:id", get(vacancies::board).post(vacancies::update))
        .route("/vacancies/:id/edit", get(vacancies::edit_form))
        .route("/vacancies/:id/status", post(vacancies::change_status))
        .route("/vacancies/:id/search", get(vacancies::search))
        .route("/vacancies/:id/add", post(vacancies::add))
        .route("/applications/move", post(vacancies::move_cards))
        .route("/applications/:id/delete", post(vacancies::remove))
        // напоминания
        .route("/tasks", get(tasks::list).post(tasks::create))
        .route("/tasks/:id/toggle", post(tasks::toggle))
        .route("/tasks/:id/delete", post(tasks::delete))
        // отчёты и настройки
        .route("/reports", get(reports::index))
        .route("/settings", get(settings::index))
        .route("/settings/funnels", post(settings::create_funnel))
        .route("/settings/funnels/:id/rename", post(settings::rename_funnel))
        .route("/settings/funnels/:id/archive", post(settings::archive_funnel))
        .route("/settings/statuses", post(settings::create_status))
        .route("/settings/statuses/:id", post(settings::update_status))
        .route("/settings/statuses/:id/move", post(settings::move_status))
        .route("/settings/statuses/:id/delete", post(settings::delete_status))
        .route("/settings/reasons", post(settings::create_reason))
        .route("/settings/reasons/:id/delete", post(settings::delete_reason))
        .route("/settings/fields", post(settings::create_field))
        .route("/settings/fields/:id/delete", post(settings::delete_field))
        .route("/settings/templates", get(tools::templates_page).post(tools::template_create))
        .route("/settings/templates/:id", post(tools::template_update))
        .route("/settings/templates/:id/delete", post(tools::template_delete))
        .route("/settings/integrations", get(tools::integrations_page))
        .route("/api/docs", get(tools::api_docs))
        .route("/settings/tokens", post(tools::token_create))
        .route("/settings/tokens/:id/revoke", post(tools::token_revoke))
        .route("/settings/webhooks", post(tools::hook_create))
        .route("/settings/webhooks/:id/delete", post(tools::hook_delete))
        .route("/settings/webhooks/:id/toggle", post(tools::hook_toggle))
        .route("/settings/webhooks/:id/test", post(tools::hook_test))
        .route("/vacancies/:id/apply-link", post(tools::apply_link))
        // публичная форма отклика (без входа)
        .route("/careers", get(tools::careers))
        .route("/apply/:token", get(tools::apply_page).post(tools::apply_submit))
        // команда
        .route("/team", get(team::page).post(team::create))
        .route("/team/:id/toggle", post(team::toggle))
        .route("/team/:id/reset2fa", post(team::reset_2fa))
        .route("/team/:id/password", post(team::reset_password))
        .route("/me/password", post(team::my_password))
        .merge(crate::api::router())
        .with_state(state)
}
