use serde_json::{Value as Json, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Json>,
}

impl Server {
    fn start() -> Self {
        Self::with(&["mcp"])
    }

    fn with(args: &[&str]) -> Self {
        Self::configured(args, concat!(env!("CARGO_MANIFEST_DIR"), "/tests/connections.json"))
    }

    fn configured(args: &[&str], config: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pgdesk"))
            .args(args)
            .env("PGDESK_CONFIG", config)
            // 시험이 진짜 기록에 남지 않게 한다.
            .env("HOME", "/nonexistent")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, output) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let _ = tx.send(serde_json::from_str(&line.unwrap()).unwrap());
            }
        });
        Self { input: child.stdin.take(), child, output }
    }

    fn send(&mut self, message: &str) {
        writeln!(self.input.as_mut().unwrap(), "{message}").unwrap();
    }

    fn recv(&self) -> Json {
        self.output.recv_timeout(Duration::from_secs(5)).expect("응답이 와야 한다")
    }

    fn request(&mut self, id: u64, method: &str, params: Json) {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(&message.to_string());
    }

    fn call(&mut self, id: u64, name: &str, args: Json) {
        self.request(id, "tools/call", json!({ "name": name, "arguments": args }));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn body(response: &Json) -> Json {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn handshake_and_tool_list() {
    let mut server = Server::start();
    server.request(1, "initialize", json!({ "protocolVersion": "2025-06-18" }));
    assert_eq!(server.recv()["result"]["protocolVersion"], "2025-06-18");
    server.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    server.request(2, "initialize", json!({ "protocolVersion": "9999-01-01" }));
    assert_eq!(server.recv()["result"]["protocolVersion"], "2025-11-25");
    server.request(3, "tools/list", json!({}));
    let list = server.recv();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    assert!(tools.iter().all(|t| t["annotations"]["readOnlyHint"] == true));
}

#[test]
fn tools_return_the_same_envelope_as_the_cli() {
    let mut server = Server::start();
    let filters = json!([{ "column": "city", "op": "is_null" }]);
    let args = json!({ "schema": "demo", "table": "customers", "filters": filters, "max_rows": 1 });
    server.call(1, "browse_table", args);
    let response = server.recv();
    assert_eq!(response["result"]["isError"], false);
    assert_eq!(body(&response)["data"]["rows"], json!([[4, "고객-0004", null, false]]));

    server.call(2, "run_sql", json!({ "sql": "demo write" }));
    let response = server.recv();
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(body(&response)["error"]["sqlstate"], "25006");

    server.call(3, "run_sql", json!({ "sql": "select 1", "write": true }));
    assert_eq!(body(&server.recv())["error"]["code"], "invalid_request");
}

#[test]
fn cancelled_call_gets_no_response_and_frees_the_connection() {
    let mut server = Server::start();
    server.call(1, "run_sql", json!({ "sql": "demo slow", "timeout_ms": 60_000 }));
    server.call(2, "run_sql", json!({ "sql": "select 1" }));
    server.request(3, "ping", json!({}));
    assert_eq!(server.recv()["id"], 3, "실행 중에도 다른 메시지에 답한다");
    server.send(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#);
    assert_eq!(server.recv()["id"], 2, "취소한 1 에는 응답하지 않는다");
}

#[test]
fn protocol_errors_do_not_stop_the_server() {
    let mut server = Server::start();
    server.send("{ not json");
    assert_eq!(server.recv()["error"]["code"], -32700);
    server.send("[]");
    assert_eq!(server.recv()["error"]["code"], -32600);
    server.request(1, "server/discover", json!({}));
    assert_eq!(server.recv()["error"]["code"], -32601);
    server.request(4, "tools/call", json!(["x"]));
    assert_eq!(server.recv()["error"]["code"], -32602);
    server.call(2, "drop_table", json!({}));
    assert_eq!(server.recv()["error"]["code"], -32602);
}

#[test]
fn closing_input_stops_the_server_even_while_a_query_runs() {
    let mut server = Server::start();
    server.call(1, "run_sql", json!({ "sql": "demo slow", "timeout_ms": 60_000 }));
    server.request(2, "ping", json!({}));
    server.recv();
    drop(server.input.take());
    for _ in 0..100 {
        if server.child.try_wait().unwrap().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("서버가 끝나지 않았다");
}

#[test]
fn one_server_can_offer_every_connection_open_to_agents() {
    let mut server = Server::with(&["mcp", "--all"]);
    server.request(1, "tools/list", json!({}));
    let list = server.recv();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    assert!(tools[1..].iter().all(|t| t["inputSchema"]["required"][0] == "connection"));

    server.call(2, "list_connections", json!({}));
    let listed = body(&server.recv())["data"]["connections"].to_string();
    assert!(listed.contains("dev") && listed.contains("opened") && !listed.contains("closed"));

    server.call(3, "search_schema", json!({ "connection": "demo", "text": "ORDER" }));
    let found = body(&server.recv());
    assert_eq!(found["source"], "demo");
    assert_eq!(found["data"]["matches"][0]["table"], "order_items");
    assert_eq!(found["data"]["matches"][0]["matched_columns"], json!(["order_id"]));

    server.call(4, "list_tables", json!({}));
    assert_eq!(body(&server.recv())["error"]["code"], "invalid_request");
    server.call(5, "list_tables", json!({ "connection": "closed" }));
    assert!(body(&server.recv())["error"]["message"].as_str().unwrap().contains("프로덕션"));
    server.call(6, "compare_schemas", json!({ "connection": "demo", "other": "demo" }));
    assert_eq!(body(&server.recv())["data"]["total"], 0);
}

#[test]
fn sorted_pages_continue_through_nulls_and_relations_go_both_ways() {
    let mut server = Server::start();
    let mut after = Json::Null;
    let mut ids = Vec::new();
    loop {
        let sort = json!({ "column": "city", "desc": true });
        let mut args =
            json!({ "schema": "demo", "table": "customers", "sort": sort, "max_rows": 1000 });
        if !after.is_null() {
            args["after"] = after;
        }
        server.call(1, "browse_table", args);
        let page = body(&server.recv());
        ids.extend(page["data"]["rows"].as_array().unwrap().iter().map(|r| r[0].as_i64().unwrap()));
        after = page["data"]["next_after"].clone();
        if after.is_null() {
            break;
        }
    }
    ids.sort_unstable();
    assert_eq!(ids, (1..=2_500).collect::<Vec<_>>());

    server.call(2, "describe_table", json!({ "schema": "demo", "table": "customers" }));
    assert_eq!(body(&server.recv())["data"]["referenced_by"][0]["table"], "order_items");
}

#[test]
fn closing_a_connection_in_the_settings_applies_to_a_running_server() {
    let config = std::env::temp_dir().join(format!("pgdesk-hub-{}.json", std::process::id()));
    let write = |rest: &str| {
        let text = format!(
            r#"{{"x":{{"host":"127.0.0.1","port":1,"dbname":"d","user":"u","tls":"disable"{rest}}}}}"#
        );
        std::fs::write(&config, text).unwrap();
    };
    write("");
    let mut server = Server::configured(&["mcp", "--all"], config.to_str().unwrap());
    server.call(1, "list_tables", json!({ "connection": "x" }));
    assert_eq!(body(&server.recv())["error"]["code"], "connect_failed");
    write(r#","production":true"#);
    server.call(2, "list_tables", json!({ "connection": "x" }));
    let closed = body(&server.recv());
    std::fs::remove_file(&config).unwrap();
    assert_eq!(closed["error"]["code"], "invalid_request");
}
