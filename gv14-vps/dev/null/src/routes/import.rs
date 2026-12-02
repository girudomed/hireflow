use axum::extract::{Multipart, State};
use axum::response::Html;
use minijinja::context;
use serde::Serialize;

use crate::auth::User;
use crate::error::Res;
use crate::funnel::add_to_vacancy;
use crate::routes::candidates::{find_duplicate, insert, NewCand};
use crate::routes::render;
use crate::util::*;
use crate::S;

#[derive(Serialize, sqlx::FromRow)]
struct Vac {
    id: i64,
    title: String,
}

async fn vacancies(s: &S) -> anyhow::Result<Vec<Vac>> {
    Ok(sqlx::query_as("SELECT id, title FROM vacancies WHERE status <> 'archived' ORDER BY created_at DESC")
        .fetch_all(&s.db)
        .await?)
}

pub async fn page(State(s): State<S>, user: User) -> Res<Html<String>> {
    let vacancies = vacancies(&s).await?;
    render(&s, "candidates/import.html", context! { user, nav => "candidates", vacancies, result => false })
}

/// Excel в русской локали часто сохраняет CSV в cp1251.
fn decode(bytes: Vec<u8>) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).map(|b| b.to_vec()).unwrap_or(bytes);
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e
            .into_bytes()
            .into_iter()
            .map(|b| match b {
                0x00..=0x7F => b as char,
                0xA8 => 'Ё',
                0xB8 => 'ё',
                0xC0..=0xFF => char::from_u32(0x0410 + (b as u32 - 0xC0)).unwrap_or('?'),
                0xB9 => '№',
                _ => '?',
            })
            .collect(),
    }
}

fn parse_birth(v: &str) -> Option<chrono::NaiveDate> {
    let v = v.trim();
    ["%d.%m.%Y", "%Y-%m-%d", "%d/%m/%Y", "%d.%m.%y"]
        .iter()
        .find_map(|f| chrono::NaiveDate::parse_from_str(v, f).ok())
}

/// "5 лет", "более 10 лет", "без опыта" → ключ стажа.
fn exp_key(v: &str) -> Option<String> {
    let l = v.to_lowercase();
    if l.contains("без") || l.trim() == "0" {
        return Some("none".into());
    }
    let n: f64 = l.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).find(|p| !p.is_empty())?.replace(',', ".").parse().ok()?;
    Some(
        match n {
            x if x < 1.0 => "lt1",
            x if x < 3.0 => "1-3",
            x if x < 5.0 => "3-5",
            x if x < 10.0 => "5-10",
            _ => "10plus",
        }
        .into(),
    )
}

fn field_of(h: &str) -> Option<&'static str> {
    let k = h.trim().trim_start_matches('\u{feff}').to_lowercase();
    Some(match k.as_str() {
        "фио" | "ф.и.о." | "имя и фамилия" | "фамилия имя" | "кандидат" | "full_name" | "fullname" | "name" | "fio" => "full_name",
        "имя" | "first_name" | "firstname" | "first name" => "first",
        "фамилия" | "last_name" | "lastname" | "last name" | "surname" => "last",
        "email" | "e-mail" | "почта" | "эл. почта" | "электронная почта" | "mail" => "email",
        "телефон" | "phone" | "тел." | "тел" | "мобильный" | "номер телефона" => "phone",
        "telegram" | "телеграм" | "тг" | "tg" => "telegram",
        "город" | "city" | "локация" => "city",
        "должность" | "позиция" | "position" | "job_title" | "title" | "профессия" | "желаемая должность" => "job_title",
        "компания" | "company" | "текущая компания" | "место работы" | "прошлое место" | "прошлое место работы" => "company",
        "дата рождения" | "birth" | "birthdate" | "birth_date" | "др" => "birth",
        "стаж" | "опыт" | "общий стаж" | "experience" => "experience",
        "зарплата" | "salary" | "ожидания" | "зарплатные ожидания" | "зп" | "ожидаемая зарплата" => "salary",
        "источник" | "source" => "source",
        "ссылка" | "link" | "url" | "резюме" | "resume" | "профиль" => "link",
        "теги" | "tags" | "метки" => "tags",
        "комментарий" | "примечание" | "примечания" | "комментарии" | "заметки" | "notes" | "summary" | "о кандидате" | "описание" => "summary",
        _ => return None,
    })
}

#[derive(Serialize, Default)]
struct ImportResult {
    total: usize,
    imported: usize,
    duplicates: usize,
    skipped: usize,
    added_to_vacancy: usize,
    duplicate_names: Vec<String>,
}

pub async fn upload(State(s): State<S>, user: User, mut mp: Multipart) -> Res<Html<String>> {
    let mut file: Vec<u8> = Vec::new();
    let mut fname = String::new();
    let mut default_source = String::new();
    let mut vacancy_id: Option<i64> = None;
    while let Some(field) = mp.next_field().await.map_err(|e| anyhow::anyhow!("multipart: {e}"))? {
        match field.name().unwrap_or("") {
            "file" => {
                fname = field.file_name().unwrap_or("").to_lowercase();
                file = field.bytes().await.map_err(|e| anyhow::anyhow!("multipart: {e}"))?.to_vec();
            }
            "source" => default_source = field.text().await.unwrap_or_default(),
            "vacancy_id" => vacancy_id = field.text().await.ok().and_then(|t| t.trim().parse().ok()),
            _ => {}
        }
    }

    let vacancies_list = vacancies(&s).await?;
    if file.is_empty() {
        return render(
            &s,
            "candidates/import.html",
            context! { user, nav => "candidates", vacancies => vacancies_list, result => false, error => "Выберите файл CSV или Excel" },
        );
    }

    let parsed = if fname.ends_with(".xlsx") || fname.ends_with(".xlsm") || fname.ends_with(".xls") || fname.ends_with(".ods") {
        read_sheet(file)
    } else {
        read_csv(file)
    };
    let (headers, rows) = match parsed {
        Ok(x) => x,
        Err(e) => {
            return render(
                &s,
                "candidates/import.html",
                context! { user, nav => "candidates", vacancies => vacancies_list, result => false, error => format!("Не удалось прочитать файл: {e}") },
            );
        }
    };
    let map: Vec<Option<&'static str>> = headers.iter().map(|h| field_of(h)).collect();

    let mut res = ImportResult::default();
    for rec in rows.iter() {
        if rec.iter().all(|v| v.trim().is_empty()) {
            continue;
        }
        res.total += 1;
        let (mut first, mut last) = (String::new(), String::new());
        let mut c = NewCand { owner_id: Some(user.id), ..Default::default() };
        let mut extra: Vec<String> = Vec::new();
        let mut tags = String::new();
        for (i, val) in rec.iter().enumerate() {
            let val: &str = val;
            let val = val.trim();
            if val.is_empty() {
                continue;
            }
            match map.get(i).copied().flatten() {
                Some("full_name") => c.full_name = val.to_string(),
                Some("first") => first = val.to_string(),
                Some("last") => last = val.to_string(),
                Some("email") => c.email = nonempty(val),
                Some("phone") => c.phone = nonempty(val),
                Some("telegram") => c.telegram = nonempty(val),
                Some("city") => c.city = nonempty(val),
                Some("job_title") => c.job_title = nonempty(val),
                Some("company") => c.company = nonempty(val),
                Some("birth") => c.birth_date = parse_birth(val),
                Some("experience") => c.experience = exp_key(val),
                Some("salary") => c.salary = digits(val).parse().ok(),
                Some("source") => c.source = nonempty(val),
                Some("link") => c.link = nonempty(val),
                Some("tags") => tags = val.to_string(),
                Some("summary") => extra.insert(0, val.to_string()),
                _ => {
                    if let Some(h) = headers.get(i) {
                        extra.push(format!("{h}: {val}"));
                    }
                }
            }
        }
        if c.full_name.is_empty() {
            c.full_name = format!("{last} {first}").trim().to_string();
        }
        if c.full_name.is_empty() {
            res.skipped += 1;
            continue;
        }
        if c.source.is_none() {
            c.source = nonempty(&default_source);
        }
        c.tags = normalize_tags(&tags);
        c.summary = if extra.is_empty() { None } else { Some(extra.join("\n")) };

        if find_duplicate(&s.db, &c, None).await?.is_some() {
            res.duplicates += 1;
            if res.duplicate_names.len() < 20 {
                res.duplicate_names.push(c.full_name.clone());
            }
            continue;
        }
        let id = insert(&s.db, &c).await?;
        res.imported += 1;
        if let Some(v) = vacancy_id {
            if add_to_vacancy(&s.db, user.id, id, v, None).await? {
                res.added_to_vacancy += 1;
            }
        }
    }
    crate::audit::by(&s.db, &user, "import", "candidates", None, &format!("Импорт файла «{fname}»: {}", serde_json::to_string(&res).unwrap_or_default())).await;
    render(
        &s,
        "candidates/import.html",
        context! { user, nav => "candidates", vacancies => vacancies_list, result => res, headers, mapped => map.iter().filter(|m| m.is_some()).count() },
    )
}

type Table = (Vec<String>, Vec<Vec<String>>);

fn read_csv(file: Vec<u8>) -> anyhow::Result<Table> {
    let text = decode(file);
    let first_line = text.lines().next().unwrap_or("");
    let delim = if first_line.matches(';').count() >= first_line.matches(',').count() && first_line.contains(';') {
        b';'
    } else if first_line.contains('\t') && !first_line.contains(',') {
        b'\t'
    } else {
        b','
    };
    let mut rdr = csv::ReaderBuilder::new().delimiter(delim).flexible(true).from_reader(text.as_bytes());
    let headers: Vec<String> = rdr.headers()?.iter().map(|x| x.trim().to_string()).collect();
    let rows = rdr.records().filter_map(|r| r.ok()).map(|r| r.iter().map(|v| v.to_string()).collect()).collect();
    Ok((headers, rows))
}

/// Excel / LibreOffice: берём первый лист, первая строка — заголовки.
fn read_sheet(file: Vec<u8>) -> anyhow::Result<Table> {
    use calamine::{open_workbook_auto_from_rs, Data, Reader};
    let mut wb = open_workbook_auto_from_rs(std::io::Cursor::new(file))?;
    let name = wb.sheet_names().first().cloned().ok_or_else(|| anyhow::anyhow!("в файле нет листов"))?;
    let range = wb.worksheet_range(&name)?;
    let cell = |d: &Data| -> String {
        match d {
            Data::Empty | Data::Error(_) => String::new(),
            Data::String(s) => s.trim().to_string(),
            Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
            Data::Float(f) => f.to_string(),
            Data::Int(i) => i.to_string(),
            Data::Bool(b) => b.to_string(),
            // Excel хранит дату как число дней от 1899-12-30
            Data::DateTime(dt) => chrono::NaiveDate::from_ymd_opt(1899, 12, 30)
                .and_then(|base| base.checked_add_signed(chrono::Duration::days(dt.as_f64().floor() as i64)))
                .map(|d| d.format("%d.%m.%Y").to_string())
                .unwrap_or_default(),
            Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        }
    };
    let mut it = range.rows();
    let headers: Vec<String> = it.next().map(|r| r.iter().map(&cell).collect()).unwrap_or_default();
    let rows = it.map(|r| r.iter().map(&cell).collect()).collect();
    Ok((headers, rows))
}
