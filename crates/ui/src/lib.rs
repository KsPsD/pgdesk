//! 로컬 웹 화면. HTML 은 모두 서버에서 만들고 값은 askama 가 이스케이프한다.

mod columns;
mod graph;
mod history;
mod local;
mod questions;
mod saved;
mod security;
mod view;

use askama::Template;
use axum::extract::{Path, Query as Params, RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router, middleware};
use pgdesk_core::{
    BrowseRequest, CancelHandle, Client, Command, DbError, Filter, FilterOp, Limits, Output, Sort,
    TableInfo, TableRef, Value, browse_sql, compare, cost, lacks_details, parse_value, slow_reason,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use columns::HiddenColumns;
use graph::GraphPage;
use history::History;
pub use local::{Error, Server, bind};
use saved::Saved;
pub use security::new_token;
use view::{
    AgentsPage, ComparePage, Diff, FilterRow, Grid, HomePage, Nav, RowPage, SavedList, SqlPage,
    SqlResult, TablePage,
};

const BROWSE_LIMITS: Limits = Limits { max_rows: 100, max_bytes: 1024 * 1024 };
const BROWSE_TIMEOUT: Duration = Duration::from_secs(10);
/// 이보다 오래된 테이블 목록은 다시 읽는다. 첫 화면은 항상 다시 읽는다.
const CATALOG_AGE: Duration = Duration::from_secs(300);
const SQL_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 느린 SQL 이 탐색을 막지 않게 연결을 나눈다.
pub struct Database {
    pub browse: Client,
    pub sql: Client,
    pub production: bool,
}

type Open = dyn Fn(&str) -> Result<Database, DbError> + Send + Sync;
type Hint = dyn Fn(&str) -> Option<String> + Send + Sync;

/// 화면에서 고를 수 있는 원본. 모의 데이터의 이름은 `demo` 다.
pub struct Sources {
    /// 설정 파일을 고치면 다음 화면부터 보이도록 매번 부른다.
    /// 이름과 프로덕션 여부.
    pub names: Box<dyn Fn() -> Vec<(String, bool)> + Send + Sync>,
    pub open: Box<Open>,
    /// 연결하지 못했을 때 덧붙일 말.
    pub hint: Box<Hint>,
    /// 프로덕션이 아닌 연결을 화면에서 골랐을 때 부른다. 비교하려고 잠깐 연 것은 아니다.
    pub chosen: Box<dyn Fn(&str) + Send + Sync>,
    /// 기록과 화면 설정을 두는 폴더. 없으면 메모리에만 둔다.
    pub folder: Option<PathBuf>,
}

struct Current {
    name: String,
    db: Database,
    catalog: Mutex<Option<(Instant, Catalog)>>,
    /// 쓰기 권한이 있는 계정인지. 처음 목록을 읽을 때 한 번 확인한다.
    writable: OnceLock<bool>,
}

impl Current {
    fn new(name: String, db: Database) -> Self {
        Self { name, db, catalog: Mutex::default(), writable: OnceLock::new() }
    }
}

type Catalog = Arc<Vec<TableInfo>>;

/// 화면에서 실행한 것 하나. 프로덕션에서는 비용 확인과 실행의 두 단계다.
#[derive(Default)]
struct Running {
    cancelled: bool,
    step: Option<CancelHandle>,
}

pub(crate) struct App {
    sources: Sources,
    history: History,
    hidden: HiddenColumns,
    saved: Saved,
    current: Mutex<Arc<Current>>,
    running: Mutex<HashMap<String, Running>>,
    /// 경로와 조회 조건. 주소에는 번호만 넣어 필터 값이 브라우저 기록에 남지 않게 한다.
    views: Mutex<Vec<(String, String)>>,
    port: u16,
    token: String,
}

impl App {
    /// 요청 하나는 처음 받은 원본을 끝까지 쓴다.
    fn current(&self) -> Arc<Current> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// 화면에 보이던 원본. 다른 탭에서 바꿨으면 오류다.
    fn shown(&self, source: &str) -> Result<Arc<Current>, DbError> {
        let current = self.current();
        if source == current.name {
            Ok(current)
        } else {
            Err(DbError::InvalidRequest(
                "다른 탭에서 연결을 바꿨습니다. 새로고침한 뒤 실행하세요".into(),
            ))
        }
    }

    fn nav(&self, current: &Current, tables: &[TableInfo], table: Option<&TableRef>) -> Nav {
        let names = (self.sources.names)();
        let mut nav = Nav::new(&current.name, current.db.production, names, tables, table);
        nav.writable = current.writable.get().is_some_and(|w| *w);
        nav
    }

    /// 화면에 보일 오류. 연결 문제면 설정에 적어 둔 안내를 붙인다.
    fn explain(&self, source: &str, error: &DbError) -> String {
        let lost = matches!(error, DbError::Connect(_) | DbError::ConnectionLost);
        match (self.sources.hint)(source).filter(|_| lost) {
            Some(hint) => format!("{error}. {hint}"),
            None => error.to_string(),
        }
    }

    fn view_url(&self, path: &str, query: String) -> String {
        if query.is_empty() {
            return path.into();
        }
        let mut views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        let view = (path.to_owned(), query);
        let id = views.iter().position(|v| *v == view).unwrap_or_else(|| {
            views.push(view);
            views.len() - 1
        });
        format!("{path}?q={id}")
    }

    fn view_query(&self, path: &str, id: &str) -> Option<String> {
        let views = self.views.lock().unwrap_or_else(PoisonError::into_inner);
        let (owner, query) = views.get(id.parse::<usize>().ok()?)?;
        (owner == path).then(|| query.clone())
    }
}

type Shared = State<Arc<App>>;

pub fn app(sources: Sources, name: String, port: u16, token: String) -> Result<Router, DbError> {
    let db = (sources.open)(&name)?;
    let file = |name: &str| sources.folder.as_ref().map(|folder| folder.join(name));
    let history = History::open(file("sql-history.json"));
    let hidden = HiddenColumns::open(file("hidden-columns.json"));
    let saved = Saved::open(file("saved-queries.json"));
    let state = Arc::new(App {
        history,
        hidden,
        saved,
        sources,
        current: Mutex::new(Arc::new(Current::new(name, db))),
        running: Mutex::default(),
        views: Mutex::default(),
        port,
        token,
    });
    Ok(Router::new()
        .route("/", get(home))
        .route("/t/{schema}/{table}", get(table))
        .route("/row/{schema}/{table}", get(compare_row))
        .route("/graph/{schema}/{table}", get(graph))
        .route("/compare", get(compare_schemas))
        .route("/agents", get(agents))
        .route("/agents/clear", post(clear_agents))
        .route("/view", post(make_view))
        .route("/columns", post(hide_columns))
        .route("/source", post(choose))
        .route("/sql", get(sql_page))
        .route("/sql/run", post(run_sql))
        .route("/sql/cancel", post(cancel_sql))
        .route("/sql/history/clear", post(clear_history))
        .route("/sql/saved", post(save_query))
        .route("/sql/saved/delete", post(delete_query))
        .route("/tools.js", get(|| asset("text/javascript", include_str!("../assets/tools.js"))))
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
            if !db.production {
                (app.sources.chosen)(&form.source);
            }
            let next = Arc::new(Current::new(form.source, db));
            *app.current.lock().unwrap_or_else(PoisonError::into_inner) = next;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => (status(&e), e.to_string()).into_response(),
    }
}

/// 방금 만든 테이블일 수 있으니, 목록에 없으면 한 번 더 읽는다.
async fn catalog_with(current: &Current, wanted: &TableRef) -> Result<Catalog, DbError> {
    let tables = catalog(current, false).await?;
    if tables.iter().any(|t| t.table == *wanted) {
        return Ok(tables);
    }
    catalog(current, true).await
}

async fn catalog(current: &Current, fresh: bool) -> Result<Catalog, DbError> {
    let kept = || current.catalog.lock().unwrap_or_else(PoisonError::into_inner);
    if !fresh
        && let Some((at, tables)) = &*kept()
        && at.elapsed() < CATALOG_AGE
    {
        return Ok(Arc::clone(tables));
    }
    match current.db.browse.call(Command::Tables, BROWSE_TIMEOUT).await? {
        Output::Tables(tables) => {
            let tables = Arc::new(tables);
            *kept() = Some((Instant::now(), Arc::clone(&tables)));
            // 프로덕션은 쓰기 권한이 있으면 접속부터 거부한다. 확인하지 못해도 조회는 막지 않는다.
            if !current.db.production
                && current.writable.get().is_none()
                && let Ok(Output::CanWrite(can)) =
                    current.db.browse.call(Command::CanWrite, BROWSE_TIMEOUT).await
            {
                let _ = current.writable.set(can);
            }
            Ok(tables)
        }
        _ => Err(DbError::Internal),
    }
}

#[derive(Deserialize)]
struct ViewForm {
    path: String,
    query: String,
}

async fn make_view(State(app): Shared, Form(form): Form<ViewForm>) -> Response {
    if !(form.path.starts_with("/t/") || form.path.starts_with("/row/")) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    app.view_url(&form.path, form.query).into_response()
}

#[derive(Deserialize)]
struct ColumnsForm {
    source: String,
    path: String,
    /// JSON 배열.
    hidden: String,
}

async fn hide_columns(State(app): Shared, Form(form): Form<ColumnsForm>) -> StatusCode {
    let Ok(hidden) = serde_json::from_str(&form.hidden) else { return StatusCode::BAD_REQUEST };
    if form.source != app.current().name || !form.path.starts_with("/t/") {
        return StatusCode::BAD_REQUEST;
    }
    if app.hidden.set(form.source, form.path, hidden) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

async fn home(State(app): Shared) -> Response {
    let current = app.current();
    match catalog(&current, true).await {
        Ok(tables) => {
            page(StatusCode::OK, &HomePage { nav: app.nav(&current, &tables, None), error: None })
        }
        Err(e) => page(
            status(&e),
            &HomePage {
                nav: app.nav(&current, &[], None),
                error: Some(app.explain(&current.name, &e)),
            },
        ),
    }
}

async fn sql_page(State(app): Shared) -> Response {
    let current = app.current();
    let tables = catalog(&current, false).await.unwrap_or_default();
    let history = app.history.of(&current.name);
    let saved = app.saved.of(&current.name);
    page(StatusCode::OK, &SqlPage { nav: app.nav(&current, &tables, None), history, saved })
}

#[derive(Default)]
struct Query {
    filters: Vec<FilterRow>,
    sort: Option<Sort>,
    forced: bool,
    after: Vec<Option<String>>,
    /// 행을 견줄 연결 둘. 앞의 것은 고를 때 화면에 보이던 연결이다.
    from: String,
    with: String,
}

/// `c`, `o`, `v` 가 필터 한 줄, `s` 와 `d` 가 정렬, `x` 가 느려도 실행, `a` 와 `z`(NULL)가 이어 읽을 위치,
/// `f` 와 `w` 가 행을 견줄 두 연결이다.
fn read_query(query: &str) -> Query {
    let mut read = Query::default();
    let rows = &mut read.filters;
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
            "s" if !value.is_empty() => read.sort = Some(Sort { column: value, desc: false }),
            "d" => {
                if let Some(sort) = &mut read.sort {
                    sort.desc = value == "desc";
                }
            }
            "x" => read.forced = true,
            "a" => read.after.push(Some(value)),
            "z" => read.after.push(None),
            "f" => read.from = value,
            "w" => read.with = value,
            _ => {}
        }
    }
    rows.retain(|r| !r.column.is_empty());
    read
}

fn browse_request(
    info: &TableInfo,
    rows: &[FilterRow],
    sort: Option<Sort>,
    after: &[Option<String>],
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
    let mut request = BrowseRequest {
        table: info.table.clone(),
        filters,
        sort,
        after: None,
        limits: BROWSE_LIMITS,
    };
    request.validate(info)?;
    if !after.is_empty() {
        let order = request.order(info);
        if after.len() != order.len() {
            return Err(invalid("이어 읽을 위치가 테이블 키와 맞지 않습니다"));
        }
        let values = order.iter().zip(after).map(|(name, text)| match text {
            Some(text) => parse_value(info.column(name).ok_or(DbError::Internal)?.ty, text),
            None => Ok(Value::Null),
        });
        request.after = Some(values.collect::<Result<Vec<_>, _>>()?);
    }
    Ok(request)
}

#[derive(Deserialize)]
struct GraphQuery {
    all: Option<String>,
}

/// 읽어 둔 목록만 쓴다. 테이블 안의 데이터는 읽지 않는다.
async fn graph(
    State(app): Shared,
    Path((schema, name)): Path<(String, String)>,
    Params(query): Params<GraphQuery>,
) -> Response {
    let current = app.current();
    let wanted = TableRef { schema, name };
    let (code, nav, error) = match catalog_with(&current, &wanted).await {
        Ok(tables) => {
            let nav = app.nav(&current, &tables, Some(&wanted));
            if let Some(info) = tables.iter().find(|t| t.table == wanted) {
                let view = GraphPage::new(nav, &tables, info, query.all.is_some());
                return page(StatusCode::OK, &view);
            }
            (StatusCode::NOT_FOUND, nav, "테이블을 찾을 수 없습니다".into())
        }
        Err(e) => (status(&e), app.nav(&current, &[], None), app.explain(&current.name, &e)),
    };
    page(code, &HomePage { nav, error: Some(error) })
}

async fn table(
    State(app): Shared,
    Path((schema, name)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let current = app.current();
    let wanted = TableRef { schema, name };
    let tables = match catalog_with(&current, &wanted).await {
        Ok(tables) => tables,
        Err(e) => {
            let error = Some(app.explain(&current.name, &e));
            let view = HomePage { nav: app.nav(&current, &[], None), error };
            return page(status(&e), &view);
        }
    };
    let nav = app.nav(&current, &tables, Some(&wanted));
    let Some(info) = tables.iter().find(|t| t.table == wanted) else {
        let view = HomePage { nav, error: Some("테이블을 찾을 수 없습니다".into()) };
        return page(StatusCode::NOT_FOUND, &view);
    };
    let id = query.as_deref().and_then(|q| q.strip_prefix("q="));
    let known = id.map(|id| app.view_query(&view::path(&wanted), id));
    let asked = read_query(known.as_ref().and_then(|q| q.as_deref()).unwrap_or_default());
    let after = asked.after;
    let continued = !after.is_empty();
    let mut view = TablePage::new(nav, info, asked.filters);
    (view.sort, view.forced) = (asked.sort, asked.forced);
    view.hidden = app.hidden.of(&current.name, &view.path);
    view.hidden.retain(|h| info.column(h).is_some());
    if continued {
        view.first = Some(app.view_url(&view.path, view.query(&[])));
    }
    let result = async {
        if known == Some(None) {
            return Err(DbError::InvalidRequest(
                "예전에 만든 주소라 필터를 알 수 없습니다. 다시 거세요".into(),
            ));
        }
        let request = browse_request(info, &view.filters, view.sort.clone(), &after)?;
        let query = browse_sql(info, &request)?;
        view.sql = query.text;
        // 이어 읽을 위치에는 가린 컬럼의 값도 들어 있다.
        if !view.nav.production {
            view.params = query.params.iter().map(view::text).collect();
        }
        view.warning = slow_reason(info, &request);
        // 프로덕션에서는 느릴 조회를 바로 보내지 않고 한 번 더 묻는다.
        if view.warning.is_some() && view.nav.production && !view.forced {
            view.forced = true;
            let after = request.after.unwrap_or_default();
            view.anyway = Some(app.view_url(&view.path, view.query(&after)));
            return Ok(None);
        }
        match current.db.browse.call(Command::Browse(request), BROWSE_TIMEOUT).await? {
            Output::Page(page) => Ok(Some(page)),
            _ => Err(DbError::Internal),
        }
    }
    .await;
    match result {
        Ok(None) => page(StatusCode::OK, &view),
        Ok(Some(result)) => {
            view.set_page(&result, info, &tables);
            view.next =
                result.next_cursor().map(|after| app.view_url(&view.path, view.query(&after)));
            page(StatusCode::OK, &view)
        }
        Err(e) => {
            view.error = Some(app.explain(&current.name, &e));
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
    /// 실행하지 않고 실행 계획만 본다.
    #[serde(default)]
    explain: bool,
    /// 비싸다는 것을 알고 실행할 때, 그때 본 최대 행과 SQL. 그사이 고쳤으면 다시 묻는다.
    #[serde(default)]
    force: String,
}

enum Ran {
    Done(Grid),
    /// 실행하지 않고 물을 이유.
    Ask(String),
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

/// 한 단계를 끝까지 기다린다. 앞 단계에서 취소했으면 시작하지 않는다.
async fn step(
    app: &App,
    current: &Current,
    op: &str,
    command: Command,
    timeout: Duration,
) -> Result<Output, DbError> {
    let pending = {
        let mut running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
        let run = running.get_mut(op).filter(|r| !r.cancelled).ok_or(DbError::Cancelled)?;
        let pending = current.db.sql.start(command, timeout)?;
        run.step = Some(pending.cancel_handle());
        pending
    };
    pending.wait().await
}

/// 비용을 확인받은 것을 가리키는 글자. 줄바꿈은 브라우저가 바꿀 수 있다.
fn agreed(form: &RunForm) -> String {
    format!("{}\n{}", form.max_rows, form.sql).replace('\r', "")
}

async fn execute(app: &App, form: &RunForm) -> Result<Ran, DbError> {
    if form.op.is_empty() || form.op.len() > 64 {
        return Err(DbError::InvalidRequest("실행 이름이 올바르지 않습니다".into()));
    }
    let current = app.shown(&form.source)?;
    {
        let mut running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&form.op) {
            return Err(DbError::InvalidRequest("이미 실행 중인 요청입니다".into()));
        }
        running.insert(form.op.clone(), Running::default());
    }
    let _registered = Registered { app, op: form.op.clone() };
    app.history.add(&current.name, &form.sql);
    let production = current.db.production;
    if production
        && !form.explain
        && form.force.replace('\r', "") != agreed(form)
        && let Some(reason) = {
            let plan = step(app, &current, &form.op, cost::plan(&form.sql), cost::TIMEOUT).await;
            cost::judge(plan, &form.sql, form.max_rows)?
        }
    {
        return Ok(Ran::Ask(reason));
    }
    let limits = Limits { max_rows: form.max_rows, max_bytes: SQL_MAX_BYTES };
    let text =
        if form.explain { format!("EXPLAIN (COSTS) {}", form.sql) } else { form.sql.clone() };
    let command = Command::Sql { text, limits };
    let timeout = Duration::from_secs(form.timeout_s);
    let Output::Sql(out) = step(app, &current, &form.op, command, timeout).await? else {
        return Err(DbError::Internal);
    };
    let mut grid = Grid::new(&out.columns, &[], &out.rows, out.stop);
    if production {
        grid.mask(&form.sql);
    }
    Ok(Ran::Done(grid))
}

async fn run_sql(State(app): Shared, Form(form): Form<RunForm>) -> Response {
    let (code, grid, ask, error) = match execute(&app, &form).await {
        Ok(Ran::Done(grid)) => (StatusCode::OK, Some(grid), None, None),
        Ok(Ran::Ask(reason)) => (StatusCode::OK, None, Some((reason, agreed(&form))), None),
        Err(e) => (status(&e), None, None, Some(app.explain(&form.source, &e))),
    };
    page(code, &SqlResult { ask, grid, error })
}

async fn agents(State(app): Shared) -> Response {
    let current = app.current();
    let tables = catalog(&current, false).await.unwrap_or_default();
    let questions = questions::recent(app.sources.folder.as_deref());
    page(StatusCode::OK, &AgentsPage { nav: app.nav(&current, &tables, None), questions })
}

async fn clear_agents(State(app): Shared) -> StatusCode {
    if questions::clear(app.sources.folder.as_deref()) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    }
}

/// 비교할 다른 연결. 화면에 고른 연결은 그대로 둔다.
async fn other(app: &App, name: &str) -> Result<(Current, Catalog), String> {
    let db = (app.sources.open)(name).map_err(|e| e.to_string())?;
    let other = Current::new(name.into(), db);
    let tables = catalog(&other, true).await;
    tables.map(|t| (other, t)).map_err(|e| format!("{name}: {}", app.explain(name, &e)))
}

#[derive(Deserialize)]
struct CompareQuery {
    #[serde(default)]
    with: String,
}

async fn compare_schemas(State(app): Shared, Params(query): Params<CompareQuery>) -> Response {
    let current = app.current();
    let chosen = !query.with.is_empty();
    let (left, right) = tokio::join!(catalog(&current, chosen), async {
        if chosen { Some(other(&app, &query.with).await) } else { None }
    });
    let nav = app.nav(&current, left.as_ref().map_or(&[], |t| t), None);
    let mut view = ComparePage { nav, with: query.with, diff: None, partial: false, error: None };
    match (left, right) {
        (Err(e), _) => view.error = Some(app.explain(&current.name, &e)),
        (_, Some(Err(message))) => view.error = Some(message),
        (Ok(left), Some(Ok((_, right)))) => {
            view.partial = lacks_details(&left) || lacks_details(&right);
            view.diff = Some(Diff::new(compare(&left, &right)));
        }
        (Ok(_), None) => {}
    }
    page(StatusCode::OK, &view)
}

/// 키가 같은 행을 두 연결에서 읽어 나란히 보인다.
async fn compare_row(
    State(app): Shared,
    Path((schema, name)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let current = app.current();
    let wanted = TableRef { schema, name };
    let back = view::path(&wanted);
    let id = query.as_deref().and_then(|q| q.strip_prefix("q=")).unwrap_or_default();
    let known = app.view_query(&back.replacen("/t/", "/row/", 1), id);
    let tables = catalog(&current, false).await;
    let nav = app.nav(&current, tables.as_ref().map_or(&[], |t| t), Some(&wanted));
    let mut view = RowPage {
        nav,
        name: wanted.to_string(),
        back,
        with: String::new(),
        cells: Vec::new(),
        note: String::new(),
        error: None,
    };
    let asked = read_query(known.as_deref().unwrap_or_default());
    let result = async {
        if asked.with.is_empty() {
            return Err("예전에 만든 주소입니다. 테이블에서 다시 고르세요".to_owned());
        }
        if asked.from != current.name {
            return Err("다른 탭에서 연결을 바꿨습니다. 테이블에서 다시 고르세요".into());
        }
        view.with.clone_from(&asked.with);
        let tables = tables.map_err(|e| app.explain(&current.name, &e))?;
        let (other, others) = other(&app, &asked.with).await?;
        let request = |tables: &[TableInfo], source: &str| {
            let info = tables
                .iter()
                .find(|t| t.table == wanted)
                .ok_or_else(|| format!("{source} 에는 이 테이블이 없습니다"))?;
            // 키가 다르면 큰 테이블을 다 읽거나 엉뚱한 행을 견줄 수 있다.
            if info.key.is_empty()
                || asked.filters.len() != info.key.len()
                || asked.filters.iter().any(|f| f.op != "eq")
                || !info.key.iter().all(|k| asked.filters.iter().any(|f| f.column == *k))
            {
                return Err(format!("{source} 에서는 이 테이블의 키가 다릅니다"));
            }
            browse_request(info, &asked.filters, None, &[]).map_err(|e| format!("{source}: {e}"))
        };
        let left = request(&tables, &current.name)?;
        let right = request(&others, &other.name)?;
        let read = async |db: &Current, request| match db
            .db
            .browse
            .call(Command::Browse(request), BROWSE_TIMEOUT)
            .await
        {
            Ok(Output::Page(page)) => Ok(page),
            Ok(_) => Err(DbError::Internal.to_string()),
            Err(e) => Err(format!("{}: {}", db.name, app.explain(&db.name, &e))),
        };
        let (left, right) = tokio::try_join!(read(&current, left), read(&other, right))?;
        let cover = current.db.production || other.db.production;
        view.set_rows(&wanted.name, &left, &right, cover);
        Ok(())
    }
    .await;
    view.error = result.err();
    page(StatusCode::OK, &view)
}

#[derive(Deserialize)]
struct SaveForm {
    source: String,
    name: String,
    /// 지울 때는 없다.
    #[serde(default)]
    sql: String,
}

fn saved_list(app: &App, source: &str, result: Result<(), DbError>) -> Response {
    match result {
        Ok(()) => page(StatusCode::OK, &SavedList { saved: app.saved.of(source) }),
        Err(e) => (status(&e), e.to_string()).into_response(),
    }
}

async fn save_query(State(app): Shared, Form(form): Form<SaveForm>) -> Response {
    let saved =
        app.shown(&form.source).and_then(|c| app.saved.save(&c.name, &form.name, &form.sql));
    saved_list(&app, &form.source, saved)
}

async fn delete_query(State(app): Shared, Form(form): Form<SaveForm>) -> Response {
    let deleted = app.shown(&form.source).and_then(|c| app.saved.delete(&c.name, &form.name));
    saved_list(&app, &form.source, deleted)
}

async fn clear_history(State(app): Shared) -> StatusCode {
    app.history.clear(&app.current().name);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct CancelForm {
    op: String,
}

async fn cancel_sql(State(app): Shared, Form(form): Form<CancelForm>) -> StatusCode {
    let mut running = app.running.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(run) = running.get_mut(&form.op) {
        // 지금 단계가 취소보다 먼저 끝나도 다음 단계를 시작하지 않는다.
        run.cancelled = true;
        run.step.as_ref().map(CancelHandle::cancel);
        StatusCode::ACCEPTED
    } else {
        StatusCode::NOT_FOUND
    }
}
