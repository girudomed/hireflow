use axum::http::HeaderMap;
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Deserializer};
use std::sync::OnceLock;

static TZ: OnceLock<FixedOffset> = OnceLock::new();

/// Часовой пояс отображения (TZ_OFFSET_HOURS, по умолчанию +3).
pub fn tz() -> FixedOffset {
    *TZ.get_or_init(|| {
        let h: i32 = std::env::var("TZ_OFFSET_HOURS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(3);
        FixedOffset::east_opt(h * 3600).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap())
    })
}

/// Пустая строка из формы → None, число → Some.
pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let s = Option::<String>::deserialize(d)?;
    Ok(s.and_then(|s| s.trim().parse().ok()))
}

pub fn opt_i32<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    let s = Option::<String>::deserialize(d)?;
    Ok(s.and_then(|s| {
        let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        cleaned.parse().ok()
    }))
}

pub fn nonempty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// Значение `<input type=datetime-local>` (в локальном поясе) → UTC.
pub fn parse_local(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let n = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .ok()?;
    tz().from_local_datetime(&n).single().map(|d| d.with_timezone(&Utc))
}

pub fn digits(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Ключ для поиска дублей по телефону: 8XXXXXXXXXX → 7XXXXXXXXXX, 10 цифр → +7.
pub fn phone_key(phone: &str) -> Option<String> {
    let mut d = digits(phone);
    if d.len() == 11 && d.starts_with('8') {
        d.replace_range(0..1, "7");
    } else if d.len() == 10 {
        d.insert(0, '7');
    }
    if d.len() >= 7 {
        Some(d)
    } else {
        None
    }
}

pub fn normalize_tags(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in s.split([',', ';', '\n']) {
        let t = t.trim().trim_start_matches('#').to_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Запрос пришёл от HTMX (и это не восстановление страницы из истории).
pub fn is_htmx(h: &HeaderMap) -> bool {
    h.contains_key("hx-request") && !h.contains_key("hx-history-restore-request")
}

/// Экранирование для LIKE.
pub fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// Защита от «CSV/Excel-инъекции»: ячейка, начинающаяся с = + - @ или табуляции, выполняется как формула.
pub fn csv_safe(s: &str) -> String {
    match s.chars().next() {
        Some('=') | Some('+') | Some('-') | Some('@') | Some('\t') | Some('\r') => format!("'{s}"),
        _ => s.to_string(),
    }
}
