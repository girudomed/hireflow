//! Окружение minijinja: шаблоны, фильтры, глобальные справочники.
use std::collections::BTreeMap;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use minijinja::{Environment, Value};

use crate::util::{phone_key, tz};

macro_rules! templates {
    ($env:ident, $($name:literal),* $(,)?) => {
        $( $env
            .add_template($name, include_str!(concat!("../templates/", $name)))
            .expect(concat!("шаблон ", $name)); )*
    };
}

pub const EXPERIENCES: &[(&str, &str)] = &[
    ("none", "Без опыта"),
    ("lt1", "до 1 года"),
    ("1-3", "1–3 года"),
    ("3-5", "3–5 лет"),
    ("5-10", "5–10 лет"),
    ("10plus", "более 10 лет"),
];

pub const INTERVIEW_STATUSES: &[(&str, &str)] = &[
    ("planned", "Запланировано"),
    ("confirmed", "Подтверждено"),
    ("done", "Проведено"),
    ("no_show", "Не пришёл"),
    ("rescheduled", "Перенос"),
    ("cancelled", "Отменено"),
];

pub const INTERVIEW_KINDS: &[(&str, &str)] =
    &[("office", "В офисе"), ("phone", "Телефонное"), ("video", "Видео")];

pub const OFFER_STATUSES: &[(&str, &str)] =
    &[("draft", "Черновик"), ("sent", "Отправлен"), ("accepted", "Принят"), ("declined", "Отклонён")];

pub const GROUPS: &[(&str, &str)] =
    &[("work", "В работе"), ("final", "Финальный"), ("reserve", "Резерв"), ("reject", "Отказ")];

pub const COLORS: &[&str] = &[
    "slate", "gray", "zinc", "red", "rose", "orange", "amber", "yellow", "lime", "green", "emerald", "teal",
    "cyan", "sky", "blue", "indigo", "violet", "purple", "fuchsia", "pink",
];

pub const KINDS: &[(&str, &str, &str)] = &[
    ("call", "Звонок", "phone"),
    ("chat", "Чат", "message-square"),
    ("email", "Письмо", "mail"),
    ("meeting", "Встреча", "handshake"),
    ("note", "Заметка", "file-text"),
    ("stage", "Статус", "arrow-right"),
    ("system", "Система", "settings"),
];

fn parse_dt(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&tz()))
}

fn label(list: &[(&str, &str)], key: &str) -> String {
    list.iter().find(|(k, _)| *k == key).map(|(_, l)| l.to_string()).unwrap_or_else(|| key.to_string())
}

fn pairs(list: &[(&'static str, &'static str)]) -> Value {
    let v: Vec<BTreeMap<&str, &str>> =
        list.iter().map(|(k, l)| BTreeMap::from([("key", *k), ("label", *l)])).collect();
    Value::from_serialize(&v)
}

fn plural_years(n: i64) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => "лет",
        (1, _) => "год",
        (2..=4, _) => "года",
        _ => "лет",
    }
}

pub fn build_env() -> Environment<'static> {
    let mut env = Environment::new();
    templates!(
        env,
        "base.html",
        "_macros.html",
        "login.html",
        "login_2fa.html",
        "_bell.html",
        "_transition.html",
        "interviews/_card.html",
        "candidates/_board.html",
        "candidates/_chips.html",
        "inbox/index.html",
        "inbox/_list.html",
        "inbox/_thread.html",
        "inbox/_status.html",
        "inbox/_transcript.html",
        "inbox/calls.html",
        "outreach.html",
        "calls_queue.html",
        "settings_scenarios.html",
        "settings_channels.html",
        "analytics.html",
        "profile.html",
        "audit.html",
        "settings_automations.html",
        "settings_privacy.html",
        "careers.html",
        "dashboard.html",
        "candidates/list.html",
        "candidates/_table.html",
        "candidates/form.html",
        "candidates/show.html",
        "candidates/_timeline.html",
        "candidates/_tasks.html",
        "candidates/import.html",
        "interviews/index.html",
        "interviews/_form.html",
        "interviews/_search.html",
        "vacancies/list.html",
        "vacancies/form.html",
        "vacancies/board.html",
        "vacancies/_search.html",
        "tasks.html",
        "_task_row.html",
        "settings.html",
        "reports.html",
        "team.html",
        "_settings_tabs.html",
        "settings_templates.html",
        "settings_integrations.html",
        "api_docs.html",
        "apply.html",
        "apply_done.html",
        "candidates/duplicates.html",
    );

    env.add_filter("dt", |v: Option<String>, fmt: Option<String>| -> String {
        v.as_deref()
            .and_then(parse_dt)
            .map(|d| d.format(fmt.as_deref().unwrap_or("%d.%m.%Y %H:%M")).to_string())
            .unwrap_or_default()
    });
    env.add_filter("dtinput", |v: Option<String>| -> String {
        v.as_deref().and_then(parse_dt).map(|d| d.format("%Y-%m-%dT%H:%M").to_string()).unwrap_or_default()
    });
    // дата без времени: "2002-02-27" → "27.02.2002"
    env.add_filter("dd", |v: Option<String>| -> String {
        v.as_deref()
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .map(|d| d.format("%d.%m.%Y").to_string())
            .unwrap_or_default()
    });
    env.add_filter("age", |v: Option<String>| -> String {
        let Some(b) = v.as_deref().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()) else {
            return String::new();
        };
        let today = Utc::now().with_timezone(&tz()).date_naive();
        let mut years = (today.format("%Y").to_string().parse::<i64>().unwrap_or(0))
            - (b.format("%Y").to_string().parse::<i64>().unwrap_or(0));
        if (today.format("%m%d").to_string()) < (b.format("%m%d").to_string()) {
            years -= 1;
        }
        format!("{years} {}", plural_years(years))
    });
    env.add_filter("ago", |v: Option<String>| -> String {
        let Some(d) = v.as_deref().and_then(parse_dt) else { return String::new() };
        let today = Utc::now().with_timezone(&tz()).date_naive();
        let days = (today - d.date_naive()).num_days();
        match days {
            0 => "сегодня".into(),
            1 => "вчера".into(),
            2..=60 => format!("{days} дн. назад"),
            61..=700 => format!("{} мес. назад", days / 30),
            d if d > 700 => format!("{} г. назад", d / 365),
            -1 => "завтра".into(),
            _ => format!("через {} дн.", -days),
        }
    });
    // список чатов: сегодня — время, вчера — «вчера», в этом году — «16 сен», иначе дата
    env.add_filter("when_short", |v: Option<String>| -> String {
        let Some(d) = v.as_deref().and_then(parse_dt) else { return String::new() };
        let today = Utc::now().with_timezone(&tz()).date_naive();
        let days = (today - d.date_naive()).num_days();
        const M: [&str; 12] = ["янв", "фев", "мар", "апр", "мая", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];
        use chrono::Datelike;
        match days {
            0 => d.format("%H:%M").to_string(),
            1 => "вчера".into(),
            _ if d.year() == today.year() => format!("{} {}", d.day(), M[d.month0() as usize]),
            _ => d.format("%d.%m.%Y").to_string(),
        }
    });
    // разделитель дней в переписке: «Сегодня», «Вчера», «16 сентября», для прошлых лет — с годом
    env.add_filter("day_label", |v: Option<String>| -> String {
        let Some(d) = v.as_deref().and_then(parse_dt) else { return String::new() };
        let today = Utc::now().with_timezone(&tz()).date_naive();
        let days = (today - d.date_naive()).num_days();
        const M: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
        use chrono::Datelike;
        match days {
            0 => "Сегодня".into(),
            1 => "Вчера".into(),
            _ if d.year() == today.year() => format!("{} {}", d.day(), M[d.month0() as usize]),
            _ => format!("{} {} {}", d.day(), M[d.month0() as usize], d.year()),
        }
    });
    // tel:-ссылка без пробелов и дефисов
    env.add_filter("tel", |v: Option<String>| -> String {
        let d: String = v.unwrap_or_default().chars().filter(|c| c.is_ascii_digit()).collect();
        let d = if d.len() == 11 && d.starts_with('8') { format!("7{}", &d[1..]) } else if d.len() == 10 { format!("7{d}") } else { d };
        if d.is_empty() { String::new() } else { format!("+{d}") }
    });
    env.add_filter("overdue", |v: Option<String>| -> bool {
        v.as_deref().and_then(parse_dt).map(|d| d < Utc::now()).unwrap_or(false)
    });
    env.add_filter("days_ago", |v: Option<String>| -> i64 {
        v.and_then(|s| parse_dt(&s)).map(|d| (Utc::now().with_timezone(&tz()) - d).num_days().max(0)).unwrap_or(0)
    });
    env.add_filter("first_word", |v: Option<String>| -> String { v.unwrap_or_default().split_whitespace().next().unwrap_or("").to_string() });
    env.add_filter("initials", |v: Option<String>| -> String {
        v.unwrap_or_default()
            .split_whitespace()
            .take(2)
            .filter_map(|w| w.chars().next())
            .flat_map(|c| c.to_uppercase())
            .collect()
    });
    env.add_filter("money", |v: Option<i64>| -> String {
        let Some(n) = v else { return String::new() };
        let s = n.abs().to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push('\u{a0}');
            }
            out.push(ch);
        }
        if n < 0 { format!("-{out}") } else { out }
    });
    env.add_filter("size", |v: Option<i64>| -> String {
        let n = v.unwrap_or(0) as f64;
        if n < 1024.0 {
            format!("{n:.0} Б")
        } else if n < 1024.0 * 1024.0 {
            format!("{:.0} КБ", n / 1024.0)
        } else {
            format!("{:.1} МБ", n / 1024.0 / 1024.0)
        }
    });
    env.add_filter("trunc", |v: Option<String>, n: Option<usize>| -> String {
        let n = n.unwrap_or(80);
        let s = v.unwrap_or_default();
        if s.chars().count() <= n {
            s
        } else {
            let mut t: String = s.chars().take(n).collect();
            t.push('…');
            t
        }
    });
    // цифры телефона в международном виде для ссылок мессенджеров
    env.add_filter("phone_digits", |v: Option<String>| -> String {
        v.as_deref().and_then(phone_key).unwrap_or_default()
    });

    env.add_filter("exp_ru", |v: Option<String>| label(EXPERIENCES, v.as_deref().unwrap_or("")));
    env.add_filter("iv_ru", |v: Option<String>| label(INTERVIEW_STATUSES, v.as_deref().unwrap_or("")));
    env.add_filter("iv_kind_ru", |v: Option<String>| label(INTERVIEW_KINDS, v.as_deref().unwrap_or("")));
    env.add_filter("offer_ru", |v: Option<String>| label(OFFER_STATUSES, v.as_deref().unwrap_or("")));
    env.add_filter("grp_ru", |v: Option<String>| label(GROUPS, v.as_deref().unwrap_or("")));
    env.add_filter("consent_ru", |v: Option<String>| match v.as_deref() {
        Some("given") => "Согласие получено".to_string(),
        Some("requested") => "Согласие запрошено".to_string(),
        _ => "Согласия нет".to_string(),
    });
    env.add_filter("vac_status_ru", |v: Option<String>| match v.as_deref() {
        Some("active") => "Активная".to_string(),
        Some("paused") => "На паузе".to_string(),
        Some("archived") => "В архиве".to_string(),
        other => other.unwrap_or_default().to_string(),
    });
    // цвета бейджей (интервью, офферы, вакансии, согласие)
    env.add_filter("badge_cls", |v: Option<String>| -> &'static str {
        match v.as_deref() {
            Some("planned") | Some("sent") => "bg-indigo-50 text-indigo-700 ring-indigo-600/20",
            Some("confirmed") => "bg-green-100 text-green-800 ring-green-600/30",
            Some("done") => "bg-emerald-600 text-white ring-emerald-700/40",
            Some("accepted") | Some("active") | Some("given") => "bg-emerald-50 text-emerald-700 ring-emerald-600/20",
            Some("no_show") => "bg-orange-100 text-orange-800 ring-orange-600/30",
            Some("declined") => "bg-rose-50 text-rose-700 ring-rose-600/20",
            Some("cancelled") => "bg-slate-100 text-slate-500 ring-slate-400/30 line-through",
            Some("rescheduled") | Some("paused") | Some("requested") => "bg-amber-50 text-amber-700 ring-amber-600/20",
            _ => "bg-slate-100 text-slate-600 ring-slate-500/20",
        }
    });
    env.add_filter("kind_icon", |v: Option<String>| -> String {
        let v = v.unwrap_or_default();
        KINDS.iter().find(|(k, _, _)| *k == v).map(|(_, _, i)| i.to_string()).unwrap_or_default()
    });
    env.add_filter("kind_ru", |v: Option<String>| -> String {
        let v = v.unwrap_or_default();
        KINDS.iter().find(|(k, _, _)| *k == v).map(|(_, l, _)| l.to_string()).unwrap_or(v)
    });

    env.add_global("experiences", pairs(EXPERIENCES));
    env.add_global("interview_statuses", pairs(INTERVIEW_STATUSES));
    env.add_global("interview_kinds", pairs(INTERVIEW_KINDS));
    env.add_global("offer_statuses", pairs(OFFER_STATUSES));
    env.add_global("groups", pairs(GROUPS));
    env.add_global("criteria", pairs(crate::routes::eval::CRITERIA));
    env.add_global("recommendations", pairs(crate::routes::eval::RECOMMENDATIONS));
    env.add_global("colors", Value::from_serialize(COLORS));
    let kinds: Vec<BTreeMap<&str, String>> = KINDS
        .iter()
        .filter(|(k, _, _)| !matches!(*k, "stage" | "system"))
        .map(|(k, l, i)| {
            BTreeMap::from([("key", k.to_string()), ("label", l.to_string()), ("icon", i.to_string())])
        })
        .collect();
    env.add_global("kinds", Value::from_serialize(&kinds));
    env
}
