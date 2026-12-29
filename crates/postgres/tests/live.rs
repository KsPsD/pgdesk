//! 실제 서버 시험. `./check-postgres.sh` 가 임시 서버를 만들고 실행한다.

use pgdesk_core::*;
use pgdesk_postgres::{Connection, PgSource};
use std::time::{Duration, Instant};

const LIMITS: Limits = Limits { max_rows: 1_000, max_bytes: 8 * 1024 * 1024 };
const TIMEOUT: Duration = Duration::from_secs(10);

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} 이 필요하다"))
}

fn connection(user: &str, password: &str) -> Connection {
    let text = format!(
        r#"{{"t":{{"host":"localhost","port":{},"dbname":"postgres","user":"{user}",
            "ca_file":"{}","password_command":["printf","%s","{password}"]}}}}"#,
        var("PGDESK_TEST_PORT"),
        var("PGDESK_TEST_CA"),
    );
    Connection::parse(&text, "t").unwrap()
}

fn client_for(connection: Connection) -> Client {
    Client::new(move || PgSource::new(connection.clone()))
}

fn client() -> Client {
    client_for(connection("reader", "reader-pw"))
}

/// 시험용 `ssh` 는 `check-postgres.sh` 가 PATH 에 둔다.
fn over_ssh(password: &str) -> Connection {
    let mut connection = connection("reader", password);
    connection.host = "127.0.0.1".into();
    connection.ssh = Some("box".into());
    connection.tls_name = Some("localhost".into());
    connection
}

fn table(name: &str) -> TableRef {
    TableRef { schema: "app".into(), name: name.into() }
}

async fn tables(client: &Client) -> Vec<TableInfo> {
    match client.call(Command::Tables, TIMEOUT).await {
        Ok(Output::Tables(tables)) => tables,
        other => panic!("{other:?}"),
    }
}

async fn browse(client: &Client, request: BrowseRequest) -> Page {
    match client.call(Command::Browse(request), TIMEOUT).await {
        Ok(Output::Page(page)) => page,
        other => panic!("{other:?}"),
    }
}

async fn sql_with(client: &Client, text: &str, limits: Limits) -> Result<SqlOutcome, DbError> {
    match client.call(Command::Sql { text: text.into(), limits }, TIMEOUT).await? {
        Output::Sql(outcome) => Ok(outcome),
        other => panic!("{other:?}"),
    }
}

async fn sql(client: &Client, text: &str) -> Result<SqlOutcome, DbError> {
    sql_with(client, text, LIMITS).await
}

fn txt(s: &str) -> Value {
    Value::Text(s.into())
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn catalog_lists_only_readable_tables_with_usable_keys() {
    let all = tables(&client()).await;
    let key = |name: &str| {
        all.iter().find(|t| t.table == table(name)).unwrap_or_else(|| panic!("{name}")).key.clone()
    };
    assert_eq!(key("people"), ["id"]);
    assert_eq!(key("by_time"), ["at", "n"]);
    assert_eq!(key("unique_not_null"), ["a"]);
    for name in ["nullable_unique", "partial_unique", "active_people"] {
        assert!(key(name).is_empty(), "{name}");
    }
    assert!(all.iter().all(|t| t.table.schema == "app" && t.table.name != "secret"));
    let people = all.iter().find(|t| t.table == table("people")).unwrap();
    let types: Vec<_> = people.columns.iter().map(|c| c.type_name.as_str()).collect();
    assert_eq!(
        types[..5],
        ["integer", "character varying", "app.mood", "numeric", "timestamp with time zone"]
    );
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn every_key_type_pages_through_all_rows_in_server_order() {
    let client = client();
    for (name, order) in [
        ("people", "id"),
        ("by_time", "at, n"),
        ("by_numeric", "n"),
        ("by_text", "code"),
        ("we\"ird; table", "\"sel ect\""),
    ] {
        let limits = Limits { max_rows: 7, ..LIMITS };
        let mut request =
            BrowseRequest { table: table(name), filters: vec![], sort: None, after: None, limits };
        let mut rows = Vec::new();
        loop {
            let page = browse(&client, request.clone()).await;
            request.after = page.next_cursor();
            rows.extend(page.rows);
            if request.after.is_none() {
                break;
            }
        }
        let quoted = name.replace('"', "\"\"");
        let all = sql(&client, &format!("SELECT * FROM app.\"{quoted}\" ORDER BY {order}")).await;
        assert_eq!(rows, all.unwrap().rows, "{name}");
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn filters_compare_with_the_column_type() {
    let client = client();
    for (column, op, value, expected) in [
        ("id", FilterOp::Lt, Some(Value::Int(11)), 10),
        ("name", FilterOp::Eq, Some(txt("user-7")), 1),
        ("name", FilterOp::Contains, Some(txt("%")), 0),
        ("mood", FilterOp::Eq, Some(txt("happy")), 125),
        ("mood", FilterOp::IsNull, None, 125),
        ("balance", FilterOp::Gt, Some(txt("600")), 20),
        ("born", FilterOp::Lt, Some(txt("2020-01-11T00:00:00Z")), 9),
        ("ref", FilterOp::Eq, Some(txt("00000000-0000-0000-0000-000000000042")), 1),
        ("extra", FilterOp::Contains, Some(txt("\"n\": 499")), 1),
        ("active", FilterOp::Eq, Some(Value::Bool(true)), 250),
    ] {
        let filters = vec![Filter { column: column.into(), op, value }];
        let request = BrowseRequest {
            table: table("people"),
            filters,
            sort: None,
            after: None,
            limits: LIMITS,
        };
        assert_eq!(browse(&client, request).await.rows.len(), expected, "{column} {op:?}");
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn sql_reads_any_type_and_statement_kind() {
    let client = client();
    let row = sql(
        &client,
        "SELECT 1::int2, true, 1.50::numeric, NULL::jsonb, '{\"a\": 1}'::jsonb, ARRAY[1,2], \
         'x'::text AS \"dup\", 'y'::text AS \"dup\", '\\x00ff'::bytea; -- 끝",
    )
    .await
    .unwrap();
    let want = vec![
        Value::Int(1),
        Value::Bool(true),
        txt("1.50"),
        Value::Null,
        txt("{\"a\": 1}"),
        txt("{1,2}"),
        txt("x"),
        txt("y"),
        txt("\\x00ff"),
    ];
    assert_eq!(row.rows, [want]);
    assert!(!sql(&client, "EXPLAIN SELECT * FROM app.people").await.unwrap().rows.is_empty());
    assert_eq!(sql(&client, "SHOW transaction_read_only").await.unwrap().rows, [[txt("on")]]);
    assert_eq!(sql(&client, "VALUES ('happy'::app.mood)").await.unwrap().rows, [[txt("happy")]]);
}

/// reader 에게는 일부러 쓰기 권한을 줬다. 권한이 아니라 이 도구가 막아야 한다.
#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn writes_never_happen_even_with_write_privileges() {
    let client = client();
    for (text, expected) in [
        ("INSERT INTO app.writable VALUES (1)", "25006"),
        ("WITH x AS (INSERT INTO app.writable VALUES (2) RETURNING id) SELECT * FROM x", "25006"),
        ("CREATE TABLE app.made (id int)", "25006"),
        ("SELECT nextval('app.counter')", "25006"),
        ("DO $$ BEGIN COMMIT; INSERT INTO app.writable VALUES (3); END $$", ""),
        ("DO $$ BEGIN INSERT INTO app.writable VALUES (4); END $$", "25006"),
        ("SELECT app.sneaky()", "25001"),
        ("COMMIT; INSERT INTO app.writable VALUES (5)", "42601"),
        ("SELECT 1.5; INSERT INTO app.writable VALUES (6)", "42601"),
    ] {
        match sql(&client, text).await {
            Err(DbError::Server { sqlstate, .. }) => {
                assert!(expected.is_empty() || sqlstate == expected, "{text}: {sqlstate}");
            }
            other => panic!("{text}: {other:?}"),
        }
    }
    // 스스로는 성공하는 문장도 다음 요청의 읽기 전용을 풀지 못한다.
    for text in [
        "COMMIT",
        "ROLLBACK",
        "SET TRANSACTION READ WRITE",
        "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
        "SET default_transaction_read_only = off",
        "COMMIT AND CHAIN",
    ] {
        let _ = sql(&client, text).await;
        let denied = sql(&client, "INSERT INTO app.writable VALUES (7)").await.unwrap_err();
        assert!(
            matches!(&denied, DbError::Server { sqlstate, .. } if sqlstate == "25006"),
            "{text}: {denied:?}"
        );
    }
    assert!(sql(&client, "COPY app.people TO STDOUT").await.is_err());
    assert!(sql(&client, "/* x */ COPY app.people TO STDOUT").await.is_err());
    let count = sql(&client, "SELECT count(*) FROM app.writable").await.unwrap();
    assert_eq!(count.rows, [[Value::Int(0)]]);
}

/// 서버에서 아직 자고 있는 쿼리 수. `pg_sleep` 은 이 시험만 쓴다.
async fn sleepers(client: &Client) -> Value {
    let text = "SELECT count(*) FROM pg_stat_activity WHERE wait_event = 'PgSleep'";
    sql(client, text).await.unwrap().rows[0][0].clone()
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn cancel_and_timeout_stop_the_query_on_the_server() {
    let watcher = client();
    let (direct, ssh) = (client(), client_for(over_ssh("reader-pw")));
    // 앞은 커서로, 뒤는 포털로 읽는다.
    let texts = ["SELECT pg_sleep(30)", "SELECT pg_sleep(30)::text"];
    for (client, text) in [&direct, &ssh].into_iter().flat_map(|c| texts.map(|t| (c, t))) {
        let slow = || Command::Sql { text: text.into(), limits: LIMITS };
        let pending = client.start(slow(), TIMEOUT).unwrap();
        let started = Instant::now();
        while sleepers(&watcher).await != Value::Int(1) {
            assert!(started.elapsed() < Duration::from_secs(5), "쿼리가 시작되지 않는다");
        }
        let started = Instant::now();
        pending.cancel_handle().cancel();
        assert_eq!(pending.wait().await, Err(DbError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(sleepers(&watcher).await, Value::Int(0));

        let timed = client.call(slow(), Duration::from_millis(500)).await;
        assert_eq!(timed, Err(DbError::TimedOut));
        assert_eq!(sleepers(&watcher).await, Value::Int(0));
        assert!(sql(client, "SELECT 1").await.is_ok());
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn huge_results_stop_at_the_limits() {
    let client = client();
    let started = Instant::now();
    let few = Limits { max_rows: 100, ..LIMITS };
    for text in
        ["SELECT generate_series(1, 2000000000)", "SELECT generate_series(1, 2000000000)::numeric"]
    {
        let out = sql_with(&client, text, few).await.unwrap();
        assert_eq!((out.rows.len(), out.stop), (100, Some(Stop::Rows)));
    }
    let small = Limits { max_rows: 1_000, max_bytes: 1_000_000 };
    let out = sql_with(&client, "SELECT * FROM app.wide", small).await.unwrap();
    assert_eq!((out.rows.len(), out.stop), (9, Some(Stop::Bytes)));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn unsafe_or_broken_connections_are_refused_without_leaking() {
    let mut untrusted = connection("reader", "reader-pw");
    untrusted.ca_file = None;
    let mut wrong_name = connection("reader", "reader-pw");
    wrong_name.host = "127.0.0.1".into();
    let mut closed = connection("reader", "reader-pw");
    closed.port = 1;
    let mut ssh_name = over_ssh("reader-pw");
    ssh_name.tls_name = None;
    let mut ssh_down = over_ssh("reader-pw");
    ssh_down.ssh = Some("down".into());
    for (case, connection) in [
        ("superuser", connection("boss", "boss-pw")),
        ("password", connection("reader", "wrong-pw")),
        ("unknown CA", untrusted),
        ("certificate name", wrong_name),
        ("closed port", closed),
        ("password over ssh", over_ssh("wrong-pw")),
        ("certificate name over ssh", ssh_name),
        ("ssh down", ssh_down),
    ] {
        let error = client_for(connection).call(Command::Tables, TIMEOUT).await.unwrap_err();
        assert_eq!(error.code(), "connect_failed", "{case}: {error:?}");
        let text = error.to_string();
        assert_eq!(text.contains("SSH"), case == "ssh down", "{case}: {text}");
        assert!(!text.contains("reader") && !text.contains("-pw"), "{case}: {text}");
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn waits_for_a_tunnel_that_is_coming_back() {
    let mut waking = over_ssh("reader-pw");
    waking.ssh = Some("waking".into());
    let started = Instant::now();
    assert!(sql(&client_for(waking), "SELECT 1").await.is_ok());
    assert!(started.elapsed() > TIMEOUT, "제한 시간보다 오래 기다렸어야 한다");
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn connection_lost_while_idle_is_replaced_before_the_next_request() {
    for client in [client(), client_for(over_ssh("reader-pw"))] {
        let pid = sql(&client, "SELECT pg_backend_pid()").await.unwrap().rows[0][0].clone();
        let Value::Int(pid) = pid else { panic!("{pid:?}") };
        let other = self::client();
        sql(&other, &format!("SELECT pg_terminate_backend({pid})")).await.unwrap();
        assert!(sql(&client, "SELECT 1").await.is_ok());
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn dropped_connection_is_reported_once_then_replaced() {
    let client = client();
    let killed = sql(&client, "SELECT pg_terminate_backend(pg_backend_pid())").await;
    assert_eq!(killed, Err(DbError::ConnectionLost));
    assert!(sql(&client, "SELECT 1").await.is_ok());
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn production_takes_only_accounts_that_cannot_write_and_smaller_limits() {
    let production = |user, password| {
        let mut connection = connection(user, password);
        connection.production = true;
        client_for(connection)
    };
    let writer = production("reader", "reader-pw").call(Command::Tables, TIMEOUT).await;
    assert!(matches!(&writer, Err(DbError::Connect(m)) if m.contains("쓰기")), "{writer:?}");

    let viewer = production("viewer", "viewer-pw");
    assert!(!tables(&viewer).await.is_empty());
    let small = Limits { max_rows: 500, ..LIMITS };
    assert!(sql_with(&viewer, "SELECT 1", small).await.is_ok());
    assert!(matches!(sql(&viewer, "SELECT 1").await, Err(DbError::InvalidRequest(_))));
    let slow = Command::Sql { text: "SELECT 1".into(), limits: small };
    let slow = viewer.call(slow, Duration::from_secs(60)).await;
    assert!(matches!(slow, Err(DbError::InvalidRequest(_))));
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn sorted_pages_match_the_server_order() {
    let client = client();
    for column in ["mood", "balance", "born", "name", "id"] {
        for desc in [false, true] {
            let mut request = BrowseRequest {
                table: table("people"),
                filters: vec![],
                sort: Some(Sort { column: column.into(), desc }),
                after: None,
                limits: Limits { max_rows: 37, ..LIMITS },
            };
            let mut rows = Vec::new();
            loop {
                let page = browse(&client, request.clone()).await;
                request.after = page.next_cursor();
                rows.extend(page.rows);
                if request.after.is_none() {
                    break;
                }
            }
            let way = if desc { "DESC" } else { "ASC" };
            let text = format!("SELECT * FROM app.people ORDER BY {column} {way}, id {way}");
            assert_eq!(rows, sql(&client, &text).await.unwrap().rows, "{column} {way}");
        }
    }
    let request = BrowseRequest {
        table: table("nullable_unique"),
        filters: vec![],
        sort: Some(Sort { column: "a".into(), desc: true }),
        after: None,
        limits: LIMITS,
    };
    assert!(browse(&client, request).await.order.is_empty());
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn catalog_knows_sizes_indexes_and_foreign_keys() {
    let all = tables(&client()).await;
    let info = |name: &str| all.iter().find(|t| t.table == table(name)).unwrap();
    assert_eq!(info("people").rows, Some(500));
    assert_eq!(info("parts").rows, Some(100));
    assert_eq!((info("active_people").rows, info("by_text").rows), (None, None));
    assert!(info("parts_1").partition && !info("parts").partition);
    let mut indexed = info("orders").indexed.clone();
    indexed.sort();
    assert_eq!(indexed, ["id", "person_id"]);
    let link = |columns: &[&str], to: &str, to_columns: &[&str]| Link {
        columns: columns.iter().map(ToString::to_string).collect(),
        to: table(to),
        to_columns: to_columns.iter().map(ToString::to_string).collect(),
    };
    let links = &info("orders").links;
    assert_eq!(links.len(), 2);
    assert!(links.contains(&link(&["person_id"], "people", &["id"])));
    assert!(links.contains(&link(&["n", "at"], "by_time", &["n", "at"])));
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn agents_get_only_accounts_that_cannot_write_and_the_screen_can_warn() {
    let agent = |user, password| client_for(connection(user, password).for_agents().unwrap());
    let refused = agent("reader", "reader-pw").call(Command::Tables, TIMEOUT).await;
    assert!(matches!(refused, Err(DbError::Connect(m)) if m.contains("CLI")));
    assert!(!tables(&agent("viewer", "viewer-pw")).await.is_empty());
    let mut opened = connection("reader", "reader-pw");
    opened.agents = true;
    assert!(!tables(&client_for(opened.for_agents().unwrap())).await.is_empty());

    for (user, password, can) in [("reader", "reader-pw", true), ("viewer", "viewer-pw", false)] {
        let client = client_for(connection(user, password));
        assert_eq!(client.call(Command::CanWrite, TIMEOUT).await, Ok(Output::CanWrite(can)));
    }
}

#[tokio::test]
#[ignore = "실제 서버가 필요하다"]
async fn plans_can_be_read_as_json_without_running_the_query() {
    let limits = Limits { max_rows: 1, ..LIMITS };
    let client = client();
    let plan =
        sql_with(&client, "EXPLAIN (FORMAT JSON) SELECT pg_sleep(100) FROM app.people", limits);
    let Value::Text(plan) = &plan.await.unwrap().rows[0][0] else {
        panic!("글자가 필요하다")
    };
    assert!(plan.contains("\"Total Cost\"") && plan.contains("\"Plan Rows\""));
    let parallel = sql(&client, "SHOW max_parallel_workers_per_gather").await.unwrap();
    assert_eq!(parallel.rows, [[txt("0")]], "계획과 실제 실행이 같아야 한다");
    // 괄호가 있으면 ANALYZE 를 덧붙여 실행시킬 수 없다.
    let analyze = sql_with(&client, "EXPLAIN (FORMAT JSON) ANALYZE SELECT 1", limits).await;
    assert!(matches!(analyze, Err(DbError::Server { sqlstate, .. }) if sqlstate == "42601"));
}
