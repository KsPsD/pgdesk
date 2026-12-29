use pgdesk_core::fake::FakeSource;
use pgdesk_core::*;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const LIMITS: Limits = Limits { max_rows: 100, max_bytes: 1_000_000 };

fn start(source: impl DataSource) -> (Session, Receiver<Event>) {
    let (tx, rx) = channel();
    let session = Session::spawn(source, move |event| {
        let _ = tx.send(event);
    });
    (session, rx)
}

fn next(rx: &Receiver<Event>) -> Event {
    rx.recv_timeout(Duration::from_secs(5)).expect("결과가 와야 한다")
}

fn table(name: &str) -> TableRef {
    TableRef { schema: "demo".into(), name: name.into() }
}

fn browse(name: &str, limits: Limits) -> BrowseRequest {
    BrowseRequest { table: table(name), filters: vec![], sort: None, after: None, limits }
}

fn filter(column: &str, op: FilterOp, value: Option<Value>) -> Filter {
    Filter { column: column.into(), op, value }
}

fn read_page(session: &Session, rx: &Receiver<Event>, id: u64, request: BrowseRequest) -> Page {
    session.submit(id, Command::Browse(request), SECOND);
    match next(rx).result {
        Ok(Output::Page(page)) => page,
        other => panic!("페이지가 아니다: {other:?}"),
    }
}

/// 끝까지 넘기면 모든 행이 한 번씩, 순서대로 나온다.
fn walk(name: &str, limits: Limits) -> Vec<Vec<Value>> {
    let (session, rx) = start(FakeSource::default());
    let mut request = browse(name, limits);
    let mut all = Vec::new();
    for id in 0..10_000 {
        let page = read_page(&session, &rx, id, request.clone());
        request.after = page.next_cursor();
        all.extend(page.rows);
        if request.after.is_none() {
            return all;
        }
    }
    panic!("페이지가 끝나지 않는다");
}

#[test]
fn paging_returns_every_row_once() {
    let rows = walk("customers", Limits { max_rows: 999, ..LIMITS });
    let ids: Vec<_> = rows.iter().map(|r| r[0].clone()).collect();
    assert_eq!(ids, (1..=2_500).map(Value::Int).collect::<Vec<_>>());
}

#[test]
fn composite_key_pages_do_not_split_wrongly() {
    let rows = walk("order_items", Limits { max_rows: 7, ..LIMITS });
    assert_eq!(rows.len(), 120);
    assert!(rows.windows(2).all(|w| w[0][..2] < w[1][..2]));
}

#[test]
fn byte_limit_still_makes_progress() {
    assert_eq!(walk("order_items", Limits { max_rows: 1_000, max_bytes: 1 }).len(), 120);
}

#[test]
fn table_without_key_reports_more_but_no_cursor() {
    let (session, rx) = start(FakeSource::default());
    let limits = Limits { max_rows: 10, ..LIMITS };
    let page = read_page(&session, &rx, 1, browse("events_without_key", limits));
    assert_eq!((page.rows.len(), page.stop, page.next_cursor()), (10, Some(Stop::Rows), None));
}

#[test]
fn exact_page_is_not_reported_as_truncated() {
    let (session, rx) = start(FakeSource::default());
    let limits = Limits { max_rows: 120, ..LIMITS };
    assert_eq!(read_page(&session, &rx, 1, browse("order_items", limits)).stop, None);
}

#[test]
fn filters_follow_sql_null_rules() {
    let (session, rx) = start(FakeSource::default());
    let count = |id, op, value| {
        let mut request = browse("customers", Limits { max_rows: 1_000, ..LIMITS });
        request.filters =
            vec![filter("id", FilterOp::Lt, Some(Value::Int(101))), filter("city", op, value)];
        read_page(&session, &rx, id, request).rows.len()
    };
    let city = Some(Value::Text("가상시".into()));
    assert_eq!(count(1, FilterOp::Eq, city.clone()), 25);
    assert_eq!(count(2, FilterOp::Ne, city), 50); // NULL 25개는 빠진다
    assert_eq!(count(3, FilterOp::IsNull, None), 25);
}

fn customers() -> TableInfo {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, Command::Tables, SECOND);
    match next(&rx).result {
        Ok(Output::Tables(tables)) => tables.into_iter().next().unwrap(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn browse_sql_binds_values_and_uses_keyset() {
    let mut request = browse("customers", LIMITS);
    let hostile = Value::Text("'; DROP TABLE x; --%_".into());
    request.filters = vec![filter("name", FilterOp::Contains, Some(hostile.clone()))];
    request.after = Some(vec![Value::Int(7)]);
    let query = browse_sql(&customers(), &request).unwrap();
    assert_eq!(
        query.text,
        "SELECT t.\"id\", t.\"name\", t.\"city\", t.\"active\" FROM \"demo\".\"customers\" AS t \
         WHERE strpos(t.\"name\"::text, $1::text) > 0 AND (t.\"id\") > ($2::int8) \
         ORDER BY t.\"id\" LIMIT 101"
    );
    assert_eq!(query.params, vec![hostile, Value::Int(7)]);
}

#[test]
fn identifiers_are_quoted() {
    let mut info = customers();
    info.table.name = "a\"b; drop".into();
    let request = BrowseRequest { table: info.table.clone(), ..browse("customers", LIMITS) };
    assert!(browse_sql(&info, &request).unwrap().text.contains("\"a\"\"b; drop\""));
}

#[test]
fn invalid_requests_are_rejected() {
    let info = customers();
    let with = |change: &dyn Fn(&mut BrowseRequest)| {
        let mut request = browse("customers", LIMITS);
        change(&mut request);
        browse_sql(&info, &request).unwrap_err().code()
    };
    let cases: [&dyn Fn(&mut BrowseRequest); 7] = [
        &|r| r.limits.max_rows = 0,
        &|r| r.limits.max_rows = 1_001,
        &|r| r.filters = vec![filter("nope", FilterOp::IsNull, None)],
        &|r| r.filters = vec![filter("id", FilterOp::Eq, Some(Value::Text("1".into())))],
        &|r| r.filters = vec![filter("id", FilterOp::Eq, Some(Value::Null))],
        &|r| r.filters = vec![filter("id", FilterOp::Contains, Some(Value::Int(1)))],
        &|r| r.after = Some(vec![Value::Int(1), Value::Int(2)]),
    ];
    for case in cases {
        assert_eq!(with(case), "invalid_request");
    }
}

fn sql(text: &str) -> Command {
    Command::Sql { text: text.into(), limits: LIMITS }
}

#[test]
fn running_sql_can_be_cancelled_and_session_survives() {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, sql("demo slow"), Duration::from_secs(30));
    std::thread::sleep(Duration::from_millis(20));
    assert!(session.cancel(1));
    assert_eq!(next(&rx), Event { id: 1, result: Err(DbError::Cancelled) });
    assert!(!session.cancel(1), "끝난 요청은 취소할 수 없다");
    session.submit(2, sql("select 1"), SECOND);
    assert!(next(&rx).result.is_ok());
}

#[test]
fn queued_request_is_cancelled_without_running() {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, sql("demo slow"), Duration::from_secs(30));
    session.submit(2, sql("demo lost"), SECOND);
    session.cancel(2);
    session.cancel(1);
    assert_eq!(next(&rx).result, Err(DbError::Cancelled));
    assert_eq!(next(&rx).result, Err(DbError::Cancelled));
}

#[test]
fn slow_sql_times_out() {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, sql("demo slow"), Duration::from_millis(30));
    assert_eq!(next(&rx).result, Err(DbError::TimedOut));
}

#[test]
fn sql_result_is_bounded() {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, sql("demo big"), SECOND);
    let Ok(Output::Sql(outcome)) = next(&rx).result else { panic!() };
    assert_eq!((outcome.rows.len(), outcome.stop), (100, Some(Stop::Rows)));
}

#[test]
fn lost_connection_is_never_retried() {
    let (session, rx) = start(FakeSource::default());
    session.submit(1, sql("demo lost"), SECOND);
    session.submit(2, sql("select 1"), SECOND);
    assert_eq!(next(&rx).result, Err(DbError::ConnectionLost));
    assert_eq!(next(&rx).result, Err(DbError::ConnectionLost));
}

struct PanicSource;
impl DataSource for PanicSource {
    fn tables(&mut self, _: &OpContext) -> Result<Vec<TableInfo>, DbError> {
        panic!("시험용 패닉")
    }
    fn browse(&mut self, _: &BrowseRequest, _: &OpContext) -> Result<Page, DbError> {
        unreachable!()
    }
    fn run_read_only(&mut self, _: &str, _: Limits, _: &OpContext) -> Result<SqlOutcome, DbError> {
        unreachable!()
    }
    fn can_write(&mut self, _: &OpContext) -> Result<bool, DbError> {
        panic!("모의 패닉")
    }
}

#[test]
fn panicking_source_still_answers_every_request() {
    let (session, rx) = start(PanicSource);
    session.submit(1, Command::Tables, SECOND);
    session.submit(2, Command::Tables, SECOND);
    assert_eq!(next(&rx).result, Err(DbError::Internal));
    assert_eq!(next(&rx).result, Err(DbError::ConnectionLost));
}

#[test]
fn other_types_are_shown_as_text_but_compared_as_themselves() {
    let mut info = customers();
    info.columns[0].ty = ColumnType::Other;
    info.columns[0].type_name = "numeric".into();
    let mut request = browse("customers", LIMITS);
    request.filters = vec![filter("id", FilterOp::Gt, Some(Value::Text("9.5".into())))];
    let text = browse_sql(&info, &request).unwrap().text;
    assert!(text.starts_with("SELECT t.\"id\"::text,"), "{text}");
    assert!(text.contains("t.\"id\" > $1::text::numeric"), "{text}");
    assert!(text.contains("ORDER BY t.\"id\" LIMIT"), "{text}");
}

/// 정렬해도 끝까지 넘기면 모든 행이 한 번씩 나온다. `city` 에는 NULL 이 있다.
#[test]
fn sorted_pages_return_every_row_once_with_nulls() {
    for (column, desc) in [("city", false), ("city", true), ("id", true), ("active", false)] {
        let (session, rx) = start(FakeSource::default());
        let mut request = browse("customers", Limits { max_rows: 400, ..LIMITS });
        request.sort = Some(Sort { column: column.into(), desc });
        let mut rows = Vec::new();
        for id in 0..20 {
            let page = read_page(&session, &rx, id, request.clone());
            request.after = page.next_cursor();
            rows.extend(page.rows);
            if request.after.is_none() {
                break;
            }
        }
        let mut ids: Vec<_> = rows.iter().map(|r| r[0].clone()).collect();
        ids.sort();
        assert_eq!(ids, (1..=2_500).map(Value::Int).collect::<Vec<_>>(), "{column} {desc}");
        if column == "city" {
            assert_eq!(rows[0][2] == Value::Null, desc);
        }
    }
}

#[test]
fn sorted_sql_continues_after_nulls() {
    let info = customers();
    let sql = |desc, after| {
        let mut request = browse("customers", LIMITS);
        request.sort = Some(Sort { column: "city".into(), desc });
        request.after = Some(vec![after, Value::Int(7)]);
        let text = browse_sql(&info, &request).unwrap().text;
        text.split(" WHERE ").nth(1).unwrap().to_owned()
    };
    let city = || Value::Text("x".into());
    assert_eq!(
        sql(false, city()),
        "((t.\"city\", t.\"id\") > ($1::text, $2::int8) OR t.\"city\" IS NULL) \
         ORDER BY t.\"city\", t.\"id\" LIMIT 101"
    );
    assert_eq!(
        sql(true, city()),
        "(t.\"city\", t.\"id\") < ($1::text, $2::int8) \
         ORDER BY t.\"city\" DESC, t.\"id\" DESC LIMIT 101"
    );
    assert!(sql(false, Value::Null).starts_with("t.\"city\" IS NULL AND (t.\"id\") > ($1::int8)"));
    assert!(
        sql(true, Value::Null).starts_with("(t.\"city\" IS NOT NULL OR (t.\"id\") < ($1::int8))")
    );
}

#[test]
fn slow_queries_on_big_tables_are_noticed() {
    let mut info = customers();
    let slow = |info: &TableInfo, sort: Option<&str>, filters: Vec<Filter>| {
        let mut request = browse("customers", LIMITS);
        request.sort = sort.map(|column| Sort { column: column.into(), desc: false });
        request.filters = filters;
        slow_reason(info, &request).is_some()
    };
    let id = |op| filter("id", op, Some(Value::Int(1)));
    let name = || filter("name", FilterOp::Eq, Some(Value::Text("a".into())));
    assert!(!slow(&info, None, vec![]) && !slow(&info, Some("id"), vec![]));
    assert!(slow(&info, Some("name"), vec![]) && slow(&info, None, vec![name()]));
    assert!(!slow(&info, None, vec![name(), id(FilterOp::Gt)]));
    assert!(slow(&info, Some("name"), vec![id(FilterOp::Gt)]));
    assert!(!slow(&info, Some("name"), vec![id(FilterOp::Eq)]));
    info.rows = Some(1_000);
    assert!(!slow(&info, Some("name"), vec![name()]));
}
