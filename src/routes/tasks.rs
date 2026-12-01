//! Напоминания: задачи с дедлайнами, сгруппированные по дням.
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{Html, Redirect};
use axum::Form;
use chrono::Utc;
use minijinja::context;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, QueryBuilder};

use crate::auth::User;
use crate::error::{AppError, Res};
use crate::routes::{back, render, TaskRow, TASK_SELECT};
use crate::util::*;
use crate::S;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TaskQuery {
    scope: String,
    state: String,
}

#[derive(Serialize)]
struct Group {
    title: &'static str,
    tone: &'static str,
    tasks: Vec<TaskRow>,
}

pub async fn list(State(s): State<S>, user: User, Query(q): Query<TaskQuery>) -> Res<Html<String>> {
    let scope = if q.scope == "all" { "all" } else { "mine" };
    let state = match q.state.as_str() {
        "done" | "overdue" => q.state.as_str(),
        _ => "open",
    };
    let mut qb = QueryBuilder::<Postgres>::new(TASK_SELECT);
    qb.push(" WHERE true");
    if scope == "mine" {
        qb.push(" AND t.assignee_id = ").push_bind(user.id);
    }
    match state {
        "done" => qb.push(" AND t.done ORDER BY t.done_at DESC NULLS LAST LIMIT 200"),
        "overdue" => qb.push(" AND NOT t.done AND t.due_at < now() ORDER BY t.due_at LIMIT 300"),
        _ => qb.push(" AND NOT t.done ORDER BY t.due_at NULLS LAST, t.id LIMIT 300"),
    };
    let tasks: Vec<TaskRow> = qb.build_query_as().fetch_all(&s.db).await?;

    let groups: Vec<Group> = if state == "open" {
        let today = Utc::now().with_timezone(&tz()).date_naive();
        let mut g = vec![
            Group { title: "Просрочено", tone: "rose", tasks: vec![] },
            Group { title: "Сегодня", tone: "indigo", tasks: vec![] },
            Group { title: "Завтра", tone: "sky", tasks: vec![] },
            Group { title: "Позже", tone: "slate", tasks: vec![] },
            Group { title: "Без срока", tone: "slate", tasks: vec![] },
        ];
        for t in tasks {
            let idx = match t.due_at {
                None => 4,
                Some(d) => {
                    let diff = (d.with_timezone(&tz()).date_naive() - today).num_days();
                    if diff < 0 { 0 } else if diff == 0 { 1 } else if diff == 1 { 2 } else { 3 }
                }
            };
            g[idx].tasks.push(t);
        }
        g.into_iter().filter(|x| !x.tasks.is_empty()).collect()
    } else {
        vec![Group { title: if state == "done" { "Выполнено" } else { "Просрочено" }, tone: "slate", tasks }]
    };
    let empty = groups.iter().all(|g| g.tasks.is_empty());
    render(&s, "tasks.html", context! { user, nav => "tasks", groups, empty, scope, state })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewTask {
    title: String,
    due: String,
    kind: String,
}

pub async fn create(State(s): State<S>, user: User, headers: HeaderMap, Form(f): Form<NewTask>) -> Res<Redirect> {
    if let Some(title) = nonempty(&f.title) {
        sqlx::query("INSERT INTO tasks (title, due_at, assignee_id, created_by, kind) VALUES ($1,$2,$3,$3,$4)")
            .bind(title)
            .bind(parse_local(&f.due))
            .bind(user.id)
            .bind(["call", "message", "visit"].into_iter().find(|k| *k == f.kind).unwrap_or("task"))
            .execute(&s.db)
            .await?;
    }
    Ok(back(&headers, "/tasks"))
}

pub async fn toggle(State(s): State<S>, _user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    sqlx::query("UPDATE tasks SET done = NOT done, done_at = CASE WHEN done THEN NULL ELSE now() END WHERE id = $1")
        .bind(id)
        .execute(&s.db)
        .await?;
    let sql = format!("{TASK_SELECT} WHERE t.id = $1");
    let t: TaskRow = sqlx::query_as(&sql).bind(id).fetch_optional(&s.db).await?.ok_or_else(AppError::not_found)?;
    if let (true, Some(run)) = (t.done, t.run_id) {
        crate::scenarios::maybe_finish(&s.db, run).await;
    }
    render(&s, "_task_row.html", context! { t })
}

pub async fn delete(State(s): State<S>, _user: User, Path(id): Path<i64>) -> Res<Html<String>> {
    sqlx::query("DELETE FROM tasks WHERE id = $1").bind(id).execute(&s.db).await?;
    Ok(Html(String::new()))
}
