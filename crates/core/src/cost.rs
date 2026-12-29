//! 프로덕션에서 직접 쓴 SQL 을 실행하기 전에 서버의 실행 계획으로 비용을 어림한다.

use crate::{Command, DbError, Limits, Output, SqlOutcome, Value};
use serde_json::Value as Json;
use std::time::Duration;

/// 실행 계획만 만드는 시간. 본 실행의 제한 시간과 따로 센다.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// 서버의 비용 단위. 디스크에서 8KB 를 차례로 읽는 것이 1 이므로 10만이면 800MB 쯤이다.
const HIGH: f64 = 100_000.0;

/// 실행하지 않고 비용만 묻는 요청. 괄호로 묶은 옵션 뒤에는 ANALYZE 를 붙여도 실행되지 않는다.
pub fn plan(sql: &str) -> Command {
    let limits = Limits { max_rows: 1, max_bytes: Limits::HARD_MAX_BYTES };
    Command::Sql { text: format!("EXPLAIN (FORMAT JSON) {sql}"), limits }
}

/// [`plan`] 의 결과로 바로 실행해도 되는지 정한다. 안 되면 그 이유를 돌려준다.
pub fn judge(
    plan: Result<Output, DbError>,
    sql: &str,
    rows: usize,
) -> Result<Option<String>, DbError> {
    match plan {
        Ok(Output::Sql(SqlOutcome { rows: plan, .. })) => {
            let text = match plan.first().and_then(|row| row.first()) {
                Some(Value::Text(text)) => text.as_str(),
                _ => "",
            };
            Ok(reason(text, rows))
        }
        Ok(_) => Err(DbError::Internal),
        // 문장이 잘못됐다. 잠금 대기처럼 잠깐 실패한 것은 실행하지 않고 그대로 알린다.
        Err(DbError::Server { sqlstate, .. }) if sqlstate.starts_with("42") => Ok(unknown(sql)),
        Err(DbError::TimedOut) => Ok(Some("서버가 제때 비용을 어림하지 못했습니다.".into())),
        Err(error) => Err(error),
    }
}

/// 물어볼 이유. 비싸지 않으면 `None`. `rows` 행을 받으면 멈추므로 그만큼의 비용만 센다.
fn reason(plan: &str, rows: usize) -> Option<String> {
    const UNREADABLE: &str = "실행 계획을 읽지 못해 비용을 알 수 없습니다.";
    let Ok(plan) = serde_json::from_str::<Json>(plan) else { return Some(UNREADABLE.into()) };
    let plan = &plan[0]["Plan"];
    let number = |name: &str| plan[name].as_f64();
    let (Some(start), Some(total), Some(expected)) =
        (number("Startup Cost"), number("Total Cost"), number("Plan Rows"))
    else {
        return Some(UNREADABLE.into());
    };
    let part = ((rows + 1) as f64 / expected.max(1.0)).min(1.0);
    let cost = start + (total - start) * part;
    if cost < HIGH {
        return None;
    }
    let scan = widest_scan(plan)
        .map(|table| format!(" {table} 테이블을 인덱스 없이 훑습니다."))
        .unwrap_or_default();
    Some(format!("서버가 어림한 비용이 {:.0}만으로 높습니다(기준 10만).{scan}", cost / 10_000.0))
}

/// 서버가 계획을 만들지 못한 문장. 조회라면 그대로 실행해 원래 오류를 보여 준다.
fn unknown(sql: &str) -> Option<String> {
    let word: String = sql.trim_start().chars().take_while(char::is_ascii_alphabetic).collect();
    let harmless = ["select", "with", "values", "table", "show"];
    (!harmless.contains(&word.to_lowercase().as_str()))
        .then(|| "실행 전에 비용을 알 수 없는 문장입니다.".into())
}

/// 가장 비싼 전체 읽기의 테이블.
fn widest_scan(plan: &Json) -> Option<&str> {
    let mut left = vec![plan];
    let mut widest: Option<(f64, &str)> = None;
    while let Some(node) = left.pop() {
        left.extend(node["Plans"].as_array().into_iter().flatten());
        if node["Node Type"] == "Seq Scan"
            && let (Some(cost), Some(table)) =
                (node["Total Cost"].as_f64(), node["Relation Name"].as_str())
            && widest.is_none_or(|(most, _)| cost > most)
        {
            widest = Some((cost, table));
        }
    }
    widest.map(|(_, table)| table)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(start: f64, total: f64, rows: u64) -> String {
        json!([{ "Plan": {
            "Node Type": "Sort", "Startup Cost": start, "Total Cost": total, "Plan Rows": rows,
            "Plans": [
                { "Node Type": "Seq Scan", "Relation Name": "small", "Total Cost": 5.0 },
                { "Node Type": "Hash", "Plans": [
                    { "Node Type": "Seq Scan", "Relation Name": "orders", "Total Cost": 9e5 }
                ] },
            ],
        } }])
        .to_string()
    }

    #[test]
    fn only_the_cost_of_the_rows_we_read_counts() {
        // 정렬하지 않은 전체 조회는 앞부분만 읽고 멈춘다.
        assert_eq!(reason(&plan(0.0, 9e6, 100_000_000), 500), None);
        // 정렬이나 집계는 첫 행을 내기 전에 다 읽는다.
        let asked = reason(&plan(9e5, 9e5, 100_000_000), 500).unwrap();
        assert!(asked.contains("90만") && asked.contains("orders"));
        assert!(reason(&plan(0.0, 2e5, 1), 500).is_some());
        assert!(reason("[]", 500).is_some());
    }

    #[test]
    fn a_slow_plan_asks_but_other_failures_stop() {
        assert!(judge(Err(DbError::TimedOut), "select 1", 1).unwrap().is_some());
        assert_eq!(judge(Err(DbError::Cancelled), "select 1", 1), Err(DbError::Cancelled));
    }

    #[test]
    fn statements_without_a_plan_ask_unless_they_only_read() {
        assert_eq!(unknown(" SELECT nope from"), None);
        assert_eq!(unknown("show timezone"), None);
        assert!(unknown("explain analyze select 1").is_some());
        assert!(unknown("/* x */ do $$ begin end $$").is_some());
    }
}
