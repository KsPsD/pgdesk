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
        let mut child = Command::new(env!("CARGO_BIN_EXE_pgdesk"))
            .arg("mcp")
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
    assert_eq!(tools.len(), 4);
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
