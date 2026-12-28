//! 로컬 웹 화면. HTML 은 모두 서버에서 만들고 값은 askama 가 이스케이프한다.

mod security;
mod view;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router, middleware};
use pgdesk_core::{
    BrowseRequest, CancelHandle, Client, Command, DataSource, DbError, Filter, FilterOp, Limits,
    Output, TableInfo, TableRef, browse_sql, parse_value,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub use security::new_token;
use view::{FilterRow, Grid, HomePage, Nav, SqlPage, SqlResult, TablePage};

const BROWSE_LIMITS: Limits = Limits { max_rows: 100, max_bytes: 1024 * 1024 };
const BROWSE_TIMEOUT: Duration = Duration::from_secs(10);
const SQL_MAX_BYTES: usize = 4 * 1024 * 1024;

pub(crate) struct App {
    /// 느린 SQL 이 탐색을 막지 않게 연결을 나눈다.
    browse: Client,
    sql: Client,
    running: Mutex<HashMap<String, CancelHandle>>,
    source_name: String,
    port: u16,
    token: String,
}

type Shared = State<Arc<App>>;

pub fn app<S: DataSource>(
    source: impl Fn() -> S + Clone + Send + Sync + 'static,
    source_name: String,
    port: u16,
    token: String,
) -> Router {
    let state = Arc::new(App {
        browse: Client::new(source.clone()),
        sql: Client::new(source),
        running: Mutex::default(),
        source_name,
        port,
        token,
    });
    Router::new()
        .route("/", get(home))
        .route("/t/{schema}/{table}", get(table))
        .route("/sql", get(sql_page))
        .route("/sql/run", post(run_sql))
        .route("/sql/cancel", post(cancel_sql))
        .route("/style.css", get(|| asset("text/css", include_str!("../assets/style.css"))))
        .route("/app.js", get(|| asset("text/javascript", include_str!("../assets/app.js"))))
        .layer(middleware::from_fn_with_state(Arc::clone(&state), security::guard))
        .with_state(state)
}

async fn asset(kind: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, format!("{kind}; charset=utf-8"))], body)
}

fn page(status: StatusCode, template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn status(error: &DbError) -> StatusCode {
    match error {
        DbError::InvalidRequest(_) => StatusCode::BAD_REQUEST,
        DbError::TimedOut => StatusCode::GATEWAY_TIMEOUT,
        DbError::ConnectionLost | DbError::Connect(_) => StatusCode::BAD_GATEWAY,
        DbError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        // 서버가 SQL 을 거절했거나 사용자가 취소한 것은 정상적인 결과다.
        DbError::Server { .. } | DbError::Cancelled => StatusCode::OK,
    }
}

async fn catalog(app: &App) -> Result<Vec<TableInfo>, DbError> {
    match app.browse.call(Command::Tables, BROWSE_TIMEOUT).await? {
        Output::Tables(tables) => Ok(tables),
        _ => Err(DbError::Internal),
    }
}

async fn home(State(app): Shared) -> Response {
    match catalog(&app).await {
        Ok(tables) => page(
            StatusCode::OK,
            &HomePage { nav: Nav::new(&app.source_name, &tables, None), error: None },
        ),
        Err(e) => page(
            status(&e),
            &HomePage { nav: Nav::new(&app.source_name, &[], None), error: Some(e.to_string()) },
        ),
    }
}

async fn sql_page(State(app): Shared) -> Response {
    let tables = catalog(&app).await.unwrap_or_default();
    page(StatusCode::OK, &SqlPage { nav: Nav::new(&app.source_name, &tables, None) })
}

/// `c`, `o`, `v` 가 필터 한 줄, `a` 가 이어 읽을 키 하나다. 모두 되풀이될 수 있다.
fn read_query(query: &str) -> (Vec<FilterRow>, Vec<String>) {
    let (mut rows, mut after) = (Vec::<FilterRow>::new(), Vec::new());
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let value = value.into_owned();
        match &*name {
            "c" => rows.push(FilterRow { column: value, ..FilterRow::default() }),
            "o" => {
                if let Some(row) = rows.last_mut() {
                    row.op = value;
                }
            }
            "v" => {
                if let Some(row) = rows.last_mut() {
                    row.value = value;
                }
            }
            "a" => after.push(value),
            _ => {}
        }
    }
    rows.retain(|r| !r.column.is_empty());
    (rows, after)
}

fn browse_request(
    info: &TableInfo,
    rows: &[FilterRow],
    after: &[String],
) -> Result<BrowseRequest, DbError> {
    let invalid = |m: &str| DbError::InvalidRequest(m.into());
    let filters = rows
        .iter()
        .map(|row| {
            let column =
                info.column(&row.column).ok_or_else(|| invalid("필터에 없는 컬럼이 있습니다"))?;
            let op = FilterOp::parse(&row.op).ok_or_else(|| invalid("모르는 필터 연산입니다"))?;
            let value = match op {
                FilterOp::IsNull | FilterOp::NotNull => None,
                _ => Some(parse_value(column.ty, &row.value)?),
            };
            Ok(Filter { column: row.column.clone(), op, value })
        })
        .collect::<Result<_, DbError>>()?;
    let after = if after.is_empty() {
        None
    } else if after.len() != info.key.len() {
        return Err(invalid("이어 읽을 위치가 테이블 키와 맞지 않습니다"));
    } else {
        let values =
            info.key.iter().zip(after).map(|(key, text)| {
                parse_value(info.column(key).ok_or(DbError::Internal)?.ty, text)
            });
        Some(values.collect::<Result<Vec<_>, _>>()?)
    };
    Ok(BrowseRequest { table: info.table.clone(), filters, after, limits: BROWSE_LIMITS })
}

async fn table(
    State(app): Shared,
    Path((schema, name)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let tables = match catalog(&app).await {
        Ok(tables) => tables,
        Err(e) => {
            let view =
                HomePage { nav: Nav::new(&app.source_name, &[], None), error: Some(e.to_string()) };
            return page(status(&e), &view);
        }
    };
    let wanted = TableRef { schema, name };
    let nav = Nav::new(&app.source_name, &tables, Some(&wanted));
    let Some(info) = tables.iter().find(|t| t.table == wanted) else {
        let view = HomePage { nav, error: Some("테이블을 찾을 수 없습니다".into()) };
        return page(StatusCode::NOT_FOUND, &view);
    };
    let (rows, after) = read_query(query.as_deref().unwrap_or_default());
    let mut view = TablePage::new(nav, info, rows, !after.is_empty());
    let result = async {
        let request = browse_request(info, &view.filters, &after)?;
        let query = browse_sql(info, &request)?;
        view.sql = query.text;
        view.params = query.params.iter().map(view::text).collect();
        match app.browse.call(Command::Browse(request), BROWSE_TIMEOUT).await? {
            Output::Page(page) => Ok(page),
            _ => Err(DbError::Internal),
        }
    }
    .await;
    match result {
        Ok(result) => {
            view.set_page(&result);
            page(StatusCode::OK, &view)
        }
        Err(e) => {
            view.error = Some(e.to_string());
            page(status(&e), &view)
        }
    }
}

#[derive(Deserialize)]
struct RunForm {
    sql: String,
    /// 브라우저가 만든 임의의 이름. 취소할 때 쓴다.
    op: String,
    max_rows: usize,
    timeout_s: u64,
}

/// 응답을 보내거나 브라우저가 연결을 끊으면 취소 목록에서 지운다.
struct Registered<'a> {
    app: &'a App,
    op: String,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.app.running.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.op);
    }
}

async fn execute(app: &App, form: RunForm) -> Result<Grid, DbError> {
    if form.op.is_empty() || form.op.len() > 64 {
        return Err(DbError::InvalidRequest("실행 이름이 올바르지 않습니다".into()));
    }
    let limits = Limits { max_rows: form.max_rows, max_bytes: SQL_MAX_BYTES };
    let (pending, _registered) = {
        let mut running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&form.op) {
            return Err(DbError::InvalidRequest("이미 실행 중인 요청입니다".into()));
        }
        let command = Command::Sql { text: form.sql, limits };
        let pending = app.sql.start(command, Duration::from_secs(form.timeout_s))?;
        running.insert(form.op.clone(), pending.cancel_handle());
        (pending, Registered { app, op: form.op })
    };
    match pending.wait().await? {
        Output::Sql(out) => Ok(Grid::new(&out.columns, &[], &out.rows, out.stop)),
        _ => Err(DbError::Internal),
    }
}

async fn run_sql(State(app): Shared, Form(form): Form<RunForm>) -> Response {
    match execute(&app, form).await {
        Ok(grid) => page(StatusCode::OK, &SqlResult { grid: Some(grid), error: None }),
        Err(e) => page(status(&e), &SqlResult { grid: None, error: Some(e.to_string()) }),
    }
}

#[derive(Deserialize)]
struct CancelForm {
    op: String,
}

async fn cancel_sql(State(app): Shared, Form(form): Form<CancelForm>) -> StatusCode {
    let running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
    if running.get(&form.op).is_some_and(CancelHandle::cancel) {
        StatusCode::ACCEPTED
    } else {
        StatusCode::NOT_FOUND
    }
}
