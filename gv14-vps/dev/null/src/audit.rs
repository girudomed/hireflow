//! Журнал действий: кто, что, когда и откуда. Пишется приложением, из интерфейса не редактируется.
use sqlx::PgPool;

use crate::auth::User;

pub async fn log(db: &PgPool, uid: Option<i64>, uname: &str, ip: &str, action: &str, entity: &str, entity_id: Option<i64>, summary: &str) {
    let r = sqlx::query("INSERT INTO audit_log (user_id, user_name, action, entity, entity_id, summary, ip) VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(uid)
        .bind(uname.chars().take(120).collect::<String>())
        .bind(action)
        .bind(entity)
        .bind(entity_id)
        .bind(summary.chars().take(500).collect::<String>())
        .bind(ip.chars().take(64).collect::<String>())
        .execute(db)
        .await;
    if let Err(e) = r {
        tracing::warn!("audit: {e}");
    }
}

/// Действие вошедшего пользователя.
pub async fn by(db: &PgPool, u: &User, action: &str, entity: &str, entity_id: Option<i64>, summary: &str) {
    log(db, Some(u.id), &u.name, &u.ip, action, entity, entity_id, summary).await;
}

pub const ACTIONS: &[(&str, &str)] = &[
    ("login", "Вход"),
    ("login_failed", "Неудачный вход"),
    ("logout", "Выход"),
    ("2fa_on", "2FA включена"),
    ("2fa_off", "2FA отключена"),
    ("password", "Смена пароля"),
    ("candidate_create", "Создан соискатель"),
    ("candidate_delete", "Удалён соискатель"),
    ("candidate_merge", "Слияние дублей"),
    ("candidate_archive", "Архив соискателя"),
    ("export", "Экспорт данных"),
    ("import", "Импорт данных"),
    ("bulk", "Массовое действие"),
    ("file_download", "Скачан файл"),
    ("file_delete", "Удалён файл"),
    ("user", "Пользователи"),
    ("settings", "Настройки"),
    ("token", "API-токены"),
    ("webhook", "Вебхуки"),
    ("automation", "Автоматизации"),
    ("scorecard", "Оценки"),
    ("retention", "Очистка по сроку хранения"),
];

pub fn label(action: &str) -> &str {
    ACTIONS.iter().find(|(k, _)| *k == action).map(|(_, l)| *l).unwrap_or(action)
}
