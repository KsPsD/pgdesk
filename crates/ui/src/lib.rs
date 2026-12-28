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
    BrowseRequest, CancelHandle, Client, Command, DbError, Filter, FilterOp, Limits, Output,
    TableInfo, TableRef, browse_sql, parse_value,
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

/// 느린 SQL 이 탐색을 막지 않게 연결을 나눈다.
pub struct Database {
    pub browse: Client,
    pub sql: Client,
}

type Open = dyn Fn(&str) -> Result<Database, DbError> + Send + Sync;

/// 화면에서 고를 수 있는 원본. 모의 데이터의 이름은 `demo` 다.
pub struct Sources {
    /// 설정 파일을 고치면 다음 화면부터 보이도록 매번 부른다.
    pub names: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    pub open: Box<Open>,
}

struct Current {
    name: String,
    db: Database,
}

pub(crate) struct App {
    sources: Sources,
    current: Mutex<Arc<Current>>,
    running: Mutex<HashMap<String, CancelHandle>>,
    port: u16,
    token: String,
}

impl App {
    /// 요청 하나는 처음 받은 원본을 끝까지 쓴다.
    fn current(&self) -> Arc<Current> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn nav(&self, current: &Current, tables: &[TableInfo], table: Option<&TableRef>) -> Nav {
        Nav::new(&current.name, (self.sources.names)(), tables, table)
    }
}

type Shared = State<Arc<App>>;

pub fn app(sources: Sources, name: String, port: u16, token: String) -> Result<Router, DbError> {
    let db = (sources.open)(&name)?;
    let state = Arc::new(App {
        sources,
        current: Mutex::new(Arc::new(Current { name, db })),
        running: Mutex::default(),
        port,
        token,
    });
    Ok(Router::new()
        .route("/", get(home))
        .route("/t/{schema}/{table}", get(table))
        .route("/source", post(choose))
        .route("/sql", get(sql_page))
        .route("/sql/run", post(run_sql))
        .route("/sql/cancel", post(cancel_sql))
        .route("/style.css", get(|| asset("text/css", include_str!("../assets/style.css"))))
        .route("/app.js", get(|| asset("text/javascript", include_str!("../assets/app.js"))))
        .layer(middleware::from_fn_with_state(Arc::clone(&state), security::guard))
        .with_state(state))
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

#[derive(Deserialize)]
struct ChooseForm {
    source: String,
}

/// 실행 중이던 SQL 은 원래 원본에서 끝나고, 새 요청부터 고른 원본을 쓴다.
async fn choose(State(app): Shared, Form(form): Form<ChooseForm>) -> Response {
    match (app.sources.open)(&form.source) {
        Ok(db) => {
            let next = Arc::new(Current { name: form.source, db });
            *app.current.lock().unwrap_or_else(PoisonError::into_inner) = next;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => (status(&e), e.to_string()).into_response(),
    }
}

async fn catalog(current: &Current) -> Result<Vec<TableInfo>, DbError> {
    match current.db.browse.call(Command::Tables, BROWSE_TIMEOUT).await? {
        Output::Tables(tables) => Ok(tables),
        _ => Err(DbError::Internal),
    }
}

async fn home(State(app): Shared) -> Response {
    let current = app.current();
    match catalog(&current).await {
        Ok(tables) => {
            page(StatusCode::OK, &HomePage { nav: app.nav(&current, &tables, None), error: None })
        }
        Err(e) => page(
            status(&e),
            &HomePage { nav: app.nav(&current, &[], None), error: Some(e.to_string()) },
        ),
    }
}

async fn sql_page(State(app): Shared) -> Response {
    let current = app.current();
    let tables = catalog(&current).await.unwrap_or_default();
    page(StatusCode::OK, &SqlPage { nav: app.nav(&current, &tables, None) })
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
    let current = app.current();
    let tables = match catalog(&current).await {
        Ok(tables) => tables,
        Err(e) => {
            let view = HomePage { nav: app.nav(&current, &[], None), error: Some(e.to_string()) };
            return page(status(&e), &view);
        }
    };
    let wanted = TableRef { schema, name };
    let nav = app.nav(&current, &tables, Some(&wanted));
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
        match current.db.browse.call(Command::Browse(request), BROWSE_TIMEOUT).await? {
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
    /// 화면에 보이던 원본. 다른 탭에서 바꿨으면 실행하지 않는다.
    source: String,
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
    let current = app.current();
    if form.source != current.name {
        return Err(DbError::InvalidRequest(
            "다른 탭에서 연결을 바꿨습니다. 새로고침한 뒤 실행하세요".into(),
        ));
    }
    let limits = Limits { max_rows: form.max_rows, max_bytes: SQL_MAX_BYTES };
    let (pending, _registered) = {
        let mut running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&form.op) {
            return Err(DbError::InvalidRequest("이미 실행 중인 요청입니다".into()));
        }
        let command = Command::Sql { text: form.sql, limits };
        let pending = current.db.sql.start(command, Duration::from_secs(form.timeout_s))?;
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
