//! 실제 TCP 로 서버를 시험한다.

use pgdesk_core::fake::FakeSource;
use pgdesk_core::{Client, DbError};
use pgdesk_ui::{Database, Sources};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

const TOKEN: &str = "test-token";

async fn start() -> u16 {
    start_with(|_| ()).await
}

async fn start_with(chosen: impl Fn(&str) + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sources = Sources {
        names: Box::new(|| vec![("other".into(), false), ("live".into(), true)]),
        open: Box::new(|name| match name {
            "demo" | "other" | "live" => Ok(Database {
                browse: Client::new(FakeSource::default),
                sql: Client::new(FakeSource::default),
                production: name == "live",
            }),
            _ => Err(DbError::InvalidRequest("그 이름의 연결 설정이 없습니다".into())),
        }),
        hint: Box::new(|name| Some(format!("{name} 터널을 켜세요"))),
        chosen: Box::new(chosen),
        folder: None,
    };
    let app = pgdesk_ui::app(sources, "demo".into(), port, TOKEN.into()).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

async fn open(port: u16, head: &str, headers: &[String], body: &str) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "{head} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n{}\r\n\r\n{body}",
        body.len(),
        headers.join("\r\n")
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

async fn finish(mut stream: TcpStream) -> (u16, String) {
    let mut text = String::new();
    timeout(Duration::from_secs(5), stream.read_to_string(&mut text)).await.unwrap().unwrap();
    (text[9..12].parse().unwrap(), text)
}

fn signed_in(port: u16) -> Vec<String> {
    vec![
        format!("Host: 127.0.0.1:{port}"),
        format!("Origin: http://127.0.0.1:{port}"),
        format!("Cookie: other=1; pgdesk_{port}={TOKEN}"),
    ]
}

async fn get(port: u16, path: &str) -> (u16, String) {
    finish(open(port, &format!("GET {path}"), &signed_in(port), "").await).await
}

async fn post(port: u16, path: &str, body: &str) -> (u16, String) {
    finish(open(port, &format!("POST {path}"), &signed_in(port), body).await).await
}

/// 필터를 걸고 받은 주소를 연다.
async fn view(port: u16, path: &str, query: &str) -> (u16, String) {
    let query = query.replace('%', "%25").replace('=', "%3D").replace('&', "%26");
    let (code, text) = post(port, "/view", &format!("path={path}&query={query}")).await;
    assert_eq!(code, 200);
    get(port, text.split("\r\n\r\n").nth(1).unwrap()).await
}

fn run_body(sql: &str, op: &str) -> String {
    format!("source=demo&sql={sql}&op={op}&max_rows=100&timeout_s=60")
}

#[tokio::test]
async fn token_becomes_a_cookie_and_everything_else_is_refused() {
    let port = start().await;
    let host = format!("Host: 127.0.0.1:{port}");
    let ask = |head: String, headers: Vec<String>| async move {
        finish(open(port, &head, &headers, "").await).await
    };
    let (code, text) = ask(format!("GET /?token={TOKEN}"), vec![host.clone()]).await;
    assert_eq!(code, 303);
    assert!(text.contains("HttpOnly; SameSite=Strict"));
    assert_eq!(ask("GET /?token=wrong".into(), vec![host.clone()]).await.0, 401);
    assert_eq!(ask("GET /app.js".into(), vec![host.clone()]).await.0, 401);

    let cookie = signed_in(port)[2].clone();
    let rebound = vec![format!("Host: evil.example:{port}"), cookie.clone()];
    assert_eq!(ask("GET /".into(), rebound).await.0, 403);
    let cross_site = vec![host.clone(), "Origin: http://evil.example".into(), cookie.clone()];
    assert_eq!(ask("POST /sql/run".into(), cross_site).await.0, 403);
    assert_eq!(ask("POST /sql/run".into(), vec![host, cookie]).await.0, 403);
}

#[tokio::test]
async fn pages_are_not_cached_and_have_a_strict_policy() {
    let (code, text) = get(start().await, "/").await;
    assert_eq!(code, 200);
    assert!(text.contains("cache-control: no-store"));
    assert!(text.contains("default-src 'none'"));
    assert!(text.contains("href=\"/t/demo/customers\""));
}

#[tokio::test]
async fn browsing_follows_next_link_and_keeps_filters() {
    let port = start().await;
    let (_, first) = view(port, "/t/demo/customers", "c=active&o=eq&v=true").await;
    assert!(first.contains("고객-0199") && !first.contains("고객-0002"));
    let link = first.split("rel=\"next\"").next().unwrap().rsplit("<a href=\"").next().unwrap();
    let link = link.split('"').next().unwrap().to_owned();
    assert_eq!(link, "/t/demo/customers?q=1", "주소에 필터 값이 없어야 한다");
    assert_eq!(get(port, "/t/demo/events_without_key?q=1").await.0, 400);
    assert_eq!(get(port, "/t/demo/customers?q=99").await.0, 400);
    assert_eq!(post(port, "/view", "path=//evil.example&query=a").await.0, 400);
    let (code, second) = get(port, &link).await;
    assert_eq!(code, 200);
    assert!(second.contains("고객-0201") && !second.contains("고객-0199"));
}

#[tokio::test]
async fn hostile_filter_is_escaped_and_kept_with_the_error() {
    let port = start().await;
    let evil = "%22%3E%3Cscript%3Ealert(1)%3C/script%3E";
    let (code, text) = view(port, "/t/demo/customers", &format!("c=id&o=eq&v={evil}")).await;
    assert_eq!(code, 400);
    assert!(text.contains("정수를 입력하세요"));
    assert!(text.contains("alert(1)") && !text.contains("<script>alert"));
    assert_eq!(get(port, "/t/demo/nope").await.0, 404);
}

#[tokio::test]
async fn table_without_key_explains_why_there_is_no_next_page() {
    let (_, text) = get(start().await, "/t/demo/events_without_key").await;
    assert!(text.contains("30행") && !text.contains("rel=\"next\""));
}

#[tokio::test]
async fn sql_results_and_errors_are_shown() {
    let port = start().await;
    let (_, big) = post(port, "/sql/run", &run_body("demo+big", "a")).await;
    // 모의 원본은 EXPLAIN 을 모른다. 앞에 붙었으면 원래 결과가 나오지 않는다.
    let (_, plan) = post(port, "/sql/run", &(run_body("demo+big", "p") + "&explain=true")).await;
    assert!(!plan.contains("100행"));
    assert!(big.contains("100행") && big.contains("행 한도까지만"));
    let (code, denied) = post(port, "/sql/run", &run_body("demo+write", "b")).await;
    assert_eq!(code, 200);
    assert!(denied.contains("25006"));
    // 연결을 잃은 뒤 새로 실행하면 새 연결을 쓴다.
    assert_eq!(post(port, "/sql/run", &run_body("demo+lost", "c")).await.0, 502);
    assert_eq!(post(port, "/sql/run", &run_body("select+1", "d")).await.0, 200);
}

#[tokio::test]
async fn cancel_button_stops_sql_while_browsing_still_works() {
    let port = start().await;
    let slow = open(port, "POST /sql/run", &signed_in(port), &run_body("demo+slow", "x")).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(get(port, "/t/demo/customers").await.0, 200);
    assert_eq!(post(port, "/sql/cancel", "op=x").await.0, 202);
    assert!(finish(slow).await.1.contains("취소했습니다"));
    assert_eq!(post(port, "/sql/cancel", "op=x").await.0, 404);
}

#[tokio::test]
async fn closing_the_browser_cancels_sql() {
    let port = start().await;
    let slow = open(port, "POST /sql/run", &signed_in(port), &run_body("demo+slow", "x")).await;
    sleep(Duration::from_millis(100)).await;
    drop(slow);
    let started = Instant::now();
    assert_eq!(post(port, "/sql/run", &run_body("select+1", "y")).await.0, 200);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn choosing_a_source_applies_to_new_requests_and_stops_stale_tabs() {
    let port = start().await;
    let (_, before) = get(port, "/sql").await;
    assert!(before.contains("<option value=\"demo\" selected>모의 데이터"));
    assert!(before.contains("<option value=\"other\">other"));
    assert_eq!(post(port, "/source", "source=nope").await.0, 400);
    assert!(get(port, "/").await.1.contains("value=\"demo\" selected"));

    assert_eq!(post(port, "/source", "source=other").await.0, 204);
    let (_, after) = get(port, "/sql").await;
    assert!(after.contains("<option value=\"other\" selected>"));
    assert!(after.contains("name=\"source\" value=\"other\""));
    // 바꾸기 전에 열어 둔 화면
    let (code, stale) = post(port, "/sql/run", &run_body("select+1", "a")).await;
    assert_eq!(code, 400);
    assert!(stale.contains("다른 탭에서 연결을 바꿨습니다"));
}

#[tokio::test]
async fn production_is_marked_and_history_belongs_to_each_source() {
    let port = start().await;
    assert_eq!(post(port, "/sql/run", &run_body("select+1", "a")).await.0, 200);
    let (_, demo) = get(port, "/sql").await;
    assert!(demo.contains("class=\"past\">select 1<") && !demo.contains("class=\"production\""));
    assert!(demo.contains("live (프로덕션)") && demo.contains("60초"));

    assert_eq!(post(port, "/source", "source=live").await.0, 204);
    let (_, live) = get(port, "/sql").await;
    assert!(live.contains("<body class=\"production\">") && live.contains("<strong>프로덕션"));
    assert!(!live.contains("class=\"past\"") && !live.contains("60초"));

    assert_eq!(post(port, "/source", "source=demo").await.0, 204);
    assert_eq!(post(port, "/sql/history/clear", "").await.0, 204);
    assert!(!get(port, "/sql").await.1.contains("class=\"past\""));
}

#[tokio::test]
async fn sorting_warns_on_test_and_asks_first_on_production() {
    let port = start().await;
    let by_name = "c=&s=name&d=desc";
    let (_, text) = view(port, "/t/demo/customers", by_name).await;
    assert!(text.contains("약 250만 행") && text.contains("인덱스가 없는 컬럼으로 정렬"));
    assert!(text.contains("고객-2500") && text.contains("aria-sort=\"descending\""));
    let link = text.split("rel=\"next\"").next().unwrap().rsplit("<a href=\"").next().unwrap();
    let (_, second) = get(port, link.split('"').next().unwrap()).await;
    assert!(second.contains("title=\"고객-2400\"") && !second.contains("title=\"고객-2401\""));
    // NULL 다음부터 이어 읽는다.
    let (_, nulls) = view(port, "/t/demo/customers", "s=city&d=desc&z=&a=2400").await;
    assert!(nulls.contains("고객-2396") && !nulls.contains("고객-2400"));

    assert_eq!(post(port, "/source", "source=live").await.0, 204);
    let (code, asked) = view(port, "/t/demo/customers", by_name).await;
    assert_eq!(code, 200);
    assert!(asked.contains("아직 실행하지 않았습니다") && !asked.contains("고객-2500"));
    let link = asked.split("\">그래도 조회").next().unwrap().rsplit('"').next().unwrap();
    let (_, first) = get(port, link).await;
    assert!(first.contains("고객-2500"));
    // 이어 읽을 위치에 든 가린 값이 SQL 설명으로 새지 않는다.
    let link = first.split("rel=\"next\"").next().unwrap().rsplit("<a href=\"").next().unwrap();
    let (_, second) = get(port, link.split('"').next().unwrap()).await;
    assert!(second.contains("data-value=\"고객-2400\"") && !second.contains("고객-2401"));
}

#[tokio::test]
async fn private_columns_are_covered_only_on_production() {
    let port = start().await;
    let (_, open) = get(port, "/t/demo/customers").await;
    assert!(open.contains("title=\"고객-0001\"") && !open.contains("•••"));
    assert_eq!(post(port, "/source", "source=live").await.0, 204);
    let (_, covered) = get(port, "/t/demo/customers").await;
    assert!(covered.contains("data-value=\"고객-0001\">•••"));
    assert!(!covered.contains("title=\"고객-0001\"") && !covered.contains(">고객-0001"));
    assert!(covered.contains("title=\"가상시\""));
}

#[tokio::test]
async fn hidden_columns_are_remembered_and_links_go_both_ways() {
    let port = start().await;
    let body = |source| format!("source={source}&path=/t/demo/customers&hidden=[\"city\"]");
    assert_eq!(post(port, "/columns", &body("other")).await.0, 400);
    assert_eq!(post(port, "/columns", &body("demo")).await.0, 204);
    let (_, text) = get(port, "/t/demo/customers").await;
    assert!(text.contains("title=\"가상시\" hidden") && text.contains("1개 숨김"));
    assert!(text.contains("order_items.order_id") && !text.contains("class=\"go\""));
    let (_, items) = get(port, "/t/demo/order_items").await;
    assert!(items.contains("customers.id") && items.contains("class=\"go\""));
    assert!(!items.contains("개 숨김"));
}

#[tokio::test]
async fn saved_queries_are_listed_escaped_and_belong_to_each_source() {
    let port = start().await;
    let save = |body: &'static str| post(port, "/sql/saved", body);
    let (code, list) = save("source=demo&name=%3Cb%3E&sql=select+0").await;
    assert_eq!(code, 200);
    assert!(list.contains("data-name=\"&lt;b&gt;\"") && !list.contains("<b>"));
    let (_, list) = save("source=demo&name=%3Cb%3E&sql=select+1").await;
    assert!(list.contains("<code>select 1</code>") && !list.contains("select 0"));
    assert_eq!(save("source=demo&name=+&sql=select+1").await.0, 400);
    assert_eq!(save("source=demo&name=a&sql=").await.0, 400);
    assert_eq!(save("source=other&name=a&sql=select+1").await.0, 400);
    assert_eq!(post(port, "/sql/saved/delete", "source=other&name=%3Cb%3E").await.0, 400);
    assert!(get(port, "/sql").await.1.contains("<code>select 1</code>"));

    assert_eq!(post(port, "/source", "source=other").await.0, 204);
    assert!(!get(port, "/sql").await.1.contains("<code>select 1</code></button>"));
    assert_eq!(post(port, "/source", "source=demo").await.0, 204);
    let (code, list) = post(port, "/sql/saved/delete", "source=demo&name=%3Cb%3E").await;
    assert!(code == 200 && !list.contains("data-name"));
}

fn live_body(sql: &str, rest: &str) -> String {
    format!("source=live&sql={sql}&op=a&max_rows=100&timeout_s=10{rest}")
}

#[tokio::test]
async fn costly_sql_on_production_is_asked_first_and_only_that_sql_is_let_through() {
    let port = start().await;
    assert!(post(port, "/sql/run", &run_body("demo+big", "a")).await.1.contains("100행"));
    assert_eq!(post(port, "/source", "source=live").await.0, 204);
    let run = async |body: String| post(port, "/sql/run", &body).await.1;

    assert!(run(live_body("select+1", "")).await.contains("1행"));
    let asked = run(live_body("demo+big", "")).await;
    assert!(asked.contains("아직 실행하지 않았습니다") && asked.contains("customers 테이블"));
    assert!(asked.contains("name=\"force\" value=\"100\ndemo big\"") && !asked.contains("100행"));
    assert!(run(live_body("demo+big", "&force=100%0Ademo+big")).await.contains("100행"));
    // 물은 뒤에 SQL 을 고쳤으면 다시 묻는다.
    assert!(run(live_body("demo+big", "&force=100%0Aselect+1")).await.contains("아직 실행하지"));
    // 100행으로 확인받고 더 읽으려 해도 다시 묻는다.
    let more = live_body("demo+big", "&force=100%0Ademo+big").replace("rows=100", "rows=500");
    assert!(run(more).await.contains("아직 실행하지"));
    // 계획을 잠깐 못 만든 것이면 실행하지 않고 오류를 알린다.
    let busy = run(live_body("demo+busy", "")).await;
    assert!(busy.contains("55P03") && !busy.contains("1행"));
    // 계획을 만들 수 없는 문장도 묻는다.
    assert!(run(live_body("demo+error", "")).await.contains("비용을 알 수 없는"));
}

#[tokio::test]
async fn cancelling_during_the_cost_check_never_starts_the_query() {
    let port = start().await;
    assert_eq!(post(port, "/source", "source=live").await.0, 204);
    let slow = open(port, "POST /sql/run", &signed_in(port), &live_body("demo+slow", "")).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(post(port, "/sql/cancel", "op=a").await.0, 202);
    let started = Instant::now();
    assert!(finish(slow).await.1.contains("취소했습니다"));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn only_connections_picked_on_screen_are_remembered() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&seen);
    let port = start_with(move |name| log.lock().unwrap().push(name.to_owned())).await;
    assert!(get(port, "/compare?with=other").await.1.contains("차이가 없습니다"));
    for name in ["live", "other"] {
        assert_eq!(post(port, "/source", &format!("source={name}")).await.0, 204);
    }
    assert_eq!(*seen.lock().unwrap(), ["other"]);
    // 다른 탭에서 바꾼 뒤에는 처음 보던 연결인 척 비교하지 않는다.
    let (_, stale) = view(port, "/row/demo/customers", "c=id&o=eq&v=1&f=demo&w=other").await;
    assert!(stale.contains("다른 탭에서 연결을 바꿨습니다") && !stale.contains("모든 값이"));
}

#[tokio::test]
async fn schemas_and_rows_are_compared_between_connections() {
    let port = start().await;
    let (_, page) = get(port, "/compare").await;
    assert!(page.contains("<option value=\"live\"") && !page.contains("차이가 없습니다"));
    assert!(get(port, "/compare?with=other").await.1.contains("차이가 없습니다"));
    assert!(get(port, "/compare?with=nope").await.1.contains("그 이름의 연결 설정이 없습니다"));

    let row = "/row/demo/customers";
    let (_, same) = view(port, row, "c=id&o=eq&v=1&f=demo&w=other").await;
    assert!(same.contains("모든 값이 같습니다") && same.contains("title=\"고객-0001\""));
    // 한쪽이라도 프로덕션이면 가린다.
    let (_, covered) = view(port, row, "c=id&o=eq&v=1&f=demo&w=live").await;
    assert!(covered.contains("data-value=\"고객-0001\">•••") && !covered.contains(">고객-0001"));
    let (_, missing) = view(port, row, "c=id&o=eq&v=9999&f=demo&w=other").await;
    assert!(missing.contains("두 연결 모두"));
    // 키가 아닌 조건으로는 읽지 않는다.
    let (_, wrong) = view(port, row, "c=name&o=eq&v=x&f=demo&w=other").await;
    assert!(wrong.contains("키가 다릅니다"));
    let (_, other) = view(port, row, "c=id&o=gt&v=1&f=demo&w=other").await;
    assert!(other.contains("키가 다릅니다"));
    assert!(get(port, "/row/demo/customers?q=99").await.1.contains("예전에 만든 주소"));
}

#[tokio::test]
async fn connection_errors_carry_the_hint_but_other_errors_do_not() {
    let port = start().await;
    let (_, lost) = post(port, "/sql/run", &run_body("demo+lost", "a")).await;
    assert!(lost.contains("demo 터널을 켜세요"));
    let (_, error) = post(port, "/sql/run", &run_body("demo+error", "b")).await;
    assert!(!error.contains("터널을 켜세요"));
    assert_eq!(get(port, "/agents").await.0, 200);
}

#[tokio::test]
async fn graph_shows_both_directions_and_walks_between_tables() {
    let port = start().await;
    assert!(get(port, "/t/demo/customers").await.1.contains("href=\"/graph/demo/customers\""));
    let (code, text) = get(port, "/graph/demo/customers").await;
    assert_eq!(code, 200);
    assert!(text.contains("왼쪽 1개가") && text.contains("order_id → id"));
    assert!(text.contains("<a href=\"/graph/demo/order_items\">") && !text.contains("모두 보기"));
    assert!(get(port, "/graph/demo/order_items").await.1.contains("오른쪽 1개를"));
    let (_, alone) = get(port, "/graph/demo/events_without_key").await;
    assert!(alone.contains("이어진 테이블을 찾지 못했습니다"));
    assert_eq!(get(port, "/graph/demo/nope").await.0, 404);
}
