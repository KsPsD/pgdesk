use serde_json::{Value as Json, json};
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn spawn(args: &[&str], stdin: &str) -> std::process::Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pgdesk"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child
}

fn parse(output: Output) -> (i32, Json) {
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "표준 출력은 JSON 한 줄이어야 한다: {text}");
    assert!(output.stderr.is_empty());
    (output.status.code().unwrap(), serde_json::from_str(&text).unwrap())
}

fn run(args: &[&str], stdin: &str) -> (i32, Json) {
    parse(spawn(args, stdin).wait_with_output().unwrap())
}

#[test]
fn explores_from_catalog_to_filtered_rows() {
    let (code, tables) = run(&["tables"], "");
    assert_eq!(code, 0);
    assert_eq!(tables["source"], "demo");
    assert_eq!(tables["data"]["tables"][0]["table"], "customers");

    let (_, info) = run(&["describe", "demo", "customers"], "");
    assert_eq!(info["data"]["columns"][2]["type"], "text");

    let filter = r#"{"column":"city","op":"eq","value":"가상시"}"#;
    let args = ["browse", "demo", "customers", "--filter", filter, "--max-rows", "2"];
    let (_, first) = run(&args, "");
    assert_eq!(first["data"]["rows"][1], json!([5, "고객-0005", "가상시", true]));
    assert_eq!(first["data"]["truncated_by"], "rows");

    let after = first["data"]["next_after"].to_string();
    let (_, second) = run(&[&args[..], &["--after", &after]].concat(), "");
    assert_eq!(second["data"]["rows"][0][0], 9);
}

#[test]
fn dry_run_shows_sql_without_running_it() {
    let filter = r#"{"column":"id","op":"gt","value":-1}"#;
    let (_, out) = run(&["browse", "demo", "customers", "--filter", filter, "--dry-run"], "");
    assert_eq!(out["data"]["executed"], false);
    assert!(out["data"]["sql"].as_str().unwrap().contains("\"id\" > $1::int8"));
    assert_eq!(out["data"]["params"], json!([-1]));
}

#[test]
fn failures_have_codes_and_exit_status() {
    for (sql, exit, code) in [
        ("demo error", 3, "server_error"),
        ("demo write", 3, "server_error"),
        ("demo lost", 6, "connection_lost"),
        ("", 2, "invalid_request"),
    ] {
        let (status, out) = run(&["sql"], sql);
        assert_eq!((status, out["error"]["code"].as_str()), (exit, Some(code)));
    }
    let (status, out) = run(&["sql", "--timeout-ms", "30"], "demo slow");
    assert_eq!((status, out["error"]["code"].as_str()), (4, Some("timeout")));
    assert_eq!(run(&["sql", "--max-rows", "1001"], "select 1").0, 2);
    assert_eq!(run(&["sql", "--timeout-ms", "60001"], "select 1").0, 2);
}

#[test]
fn errors_never_echo_the_input() {
    let secret = "s3cret-value";
    let bad_filter = format!(r#"{{"column":"id","op":"eq","value":"{secret}"}}"#);
    for (args, stdin) in [
        (vec!["sql", secret], ""),
        (vec!["sql"], secret),
        (vec!["browse", "demo", "customers", "--filter", secret], ""),
        (vec!["browse", "demo", "customers", "--filter", &bad_filter], ""),
        (vec!["browse", "demo", secret], ""),
    ] {
        let (status, out) = run(&args, stdin);
        assert_eq!(status, 2);
        assert!(!out.to_string().contains(secret), "{out}");
    }
}

#[test]
fn ctrl_c_cancels_the_running_query() {
    let interrupt = |wait| {
        let child = spawn(&["sql", "--timeout-ms", "60000"], "demo slow");
        std::thread::sleep(Duration::from_millis(wait));
        let started = Instant::now();
        let pid = child.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        let output = child.wait_with_output().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        output
    };
    // 컴퓨터가 바빠 신호를 받을 준비가 안 됐으면 그냥 죽는다. 그때만 더 기다려 다시 한다.
    let mut output = interrupt(500);
    if output.status.code().is_none() {
        output = interrupt(5000);
    }
    let (status, out) = parse(output);
    assert_eq!((status, out["error"]["code"].as_str()), (5, Some("cancelled")));
}

#[test]
fn one_connection_and_all_connections_cannot_be_asked_together() {
    for args in [["--connection", "x", "mcp", "--all"], ["mcp", "--all", "--connection", "x"]] {
        let (code, refused) = run(&args, "");
        assert_eq!((code, &refused["error"]["code"]), (2, &json!("invalid_request")), "{args:?}");
    }
}
