use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

pub struct AppError {
    pub status: StatusCode,
    pub err: anyhow::Error,
}

pub type Res<T = Response> = Result<T, AppError>;

impl AppError {
    pub fn not_found() -> Self {
        Self { status: StatusCode::NOT_FOUND, err: anyhow::anyhow!("not found") }
    }
    pub fn forbidden() -> Self {
        Self { status: StatusCode::FORBIDDEN, err: anyhow::anyhow!("forbidden") }
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        Self { status: StatusCode::INTERNAL_SERVER_ERROR, err: e.into() }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::error!("{:#}", self.err);
        }
        let (title, text) = match self.status {
            StatusCode::NOT_FOUND => ("404", "Страница не найдена"),
            StatusCode::FORBIDDEN => ("403", "Недостаточно прав"),
            _ => ("500", "Что-то пошло не так. Подробности в логе сервера."),
        };
        let body = format!(
            r#"<!doctype html><html lang="ru"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title} · HireFlow</title>
<style>:root{{color-scheme:light dark}}body{{font-family:system-ui,-apple-system,"Segoe UI",sans-serif;display:grid;place-items:center;min-height:100vh;margin:0;background:Canvas;color:CanvasText}}
.b{{text-align:center;padding:24px}}.c{{font-size:72px;font-weight:700;letter-spacing:-.04em;background:linear-gradient(135deg,#6366f1,#a78bfa);-webkit-background-clip:text;background-clip:text;color:transparent}}
p{{opacity:.7;margin:8px 0 20px}}a{{display:inline-block;background:#4f46e5;color:#fff;text-decoration:none;padding:10px 18px;border-radius:10px;font-weight:600;font-size:14px}}</style>
<body><div class="b"><div class="c">{title}</div><p>{text}</p><a href="/">На главную</a></div></body></html>"#
        );
        (self.status, Html(body)).into_response()
    }
}
